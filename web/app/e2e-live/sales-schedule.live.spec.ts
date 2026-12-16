import { test, expect } from "@playwright/test";
import { startLiveBomcadServer } from "./helpers/liveServer";
import { dayAfter } from "../src/areas/issues/visitDates";
import { formatShortDate } from "../src/lib/format";
import type { WorkOrderRecord } from "../src/types/domain";

test.use({ timezoneId: new Date().getUTCHours() < 11 ? "Pacific/Pago_Pago" : "Pacific/Kiritimati" });

test("a checked ship date reaches the customer and open production, including a later reschedule", async ({ page }, info) => {
  const server = await startLiveBomcadServer({ webDir: process.env.BOMCAD_TEST_WEB });
  const field = (name: string) => page.getByLabel(name, { exact: true });
  const id = (key: string) => page.getByTestId(key);
  try {
    await server.apiFetch("/tenants/seed-sample", {
      method: "POST", body: { sample: "enterprise_mfg", slug: "midwest" },
    });
    await server.authenticatePage(page, "#midwest/operations/quotes");
    await page.goto(server.url + "/?tenant=midwest#operations/quotes");
    const today = await page.evaluate(() => {
      const now = new Date();
      return new Date(now.getTime() - now.getTimezoneOffset() * 60000).toISOString().slice(0, 10);
    });
    const first = dayAfter(today, 35);
    const ship = dayAfter(today, 44);
    const start = dayAfter(today, 7);
    const later = dayAfter(ship, 4);
    await id("new-quote-btn").click();
    await id("std-quote-customer-select").selectOption("C-NORTHSTAR");
    await id("quote-item-0").selectOption("MHC-VALVE-ASSY");
    await id("quote-qty-0").fill("6");
    await id("quote-price-0").fill("590");
    await field("Requested ship date").fill(first);
    const saved = page.waitForResponse(res => res.request().method() === "POST" && res.url().endsWith("/sales/quotes"));
    await id("save-standard-quote-btn").click();
    const quote = (await (await saved).json()).data.quote;
    expect(quote.quote_date).toBe(today);
    expect(quote.lines[0].configuration_json.requested_ship_date).toBe(first);
    await page.getByRole("combobox", { name: "Ship from" }).selectOption("P100");
    await id("quote-stock-MHC-VALVE-ASSY").click();
    await expect(id("atp-date-input")).toHaveValue(first);
    await id("atp-date-input").fill(ship);
    await id("atp-evaluate-btn").click();
    await expect(id("atp-results-panel")).toBeVisible();
    await page.getByRole("button", { name: "Use " + formatShortDate(ship, true) + " · P100" }).click();
    await id("quote-award-" + quote.id).click();
    await expect(field("Fulfillment plant")).toHaveValue("P100");
    await expect(field("Requested ship date")).toHaveValue(ship);
    await field("Customer PO Number").fill("NS-103");
    await page.getByRole("checkbox", { name: "Also create a work order" }).check();
    await expect(field("Production start")).toHaveValue(today);
    await field("Production start").fill(start);
    await page.screenshot({path: info.outputPath("order-dates.png")});
    const created = page.waitForResponse(res => res.url().endsWith("/award"));
    await page.getByRole("button", { name: "Create sales and work orders" }).click();
    const response = await created;
    const body = await response.json();
    expect(response.ok(), JSON.stringify(body.error)).toBe(true);
    const order = body.data.sales_order_record;
    const work = body.data.work_order;
    expect(order).toMatchObject({ order_date: today, requested_date: ship, lines: [{ requested_date: ship }] });
    expect(work).toMatchObject({ start_date: start, due_date: ship, sales_order_id: order.id });
    await expect(id("sales-order-detail-panel")).toContainText(order.id);
    await page.getByRole("button", { name: "More actions for " + order.id }).click();
    await id("so-action-reschedule").click();
    await id("so-reschedule-date-input").fill(later);
    const changes = page.getByRole("region", { name: "Production schedule" });
    await expect(changes).toContainText(work.id);
    await expect(changes).toContainText(formatShortDate(later, true));
    await page.screenshot({path: info.outputPath("moved-dates.png")});
    await id("so-reschedule-save-btn").click();
    await expect(id("so-reschedule-drawer")).toBeHidden();
    await expect(id("sales-order-detail-panel")).toContainText(formatShortDate(later, true));
    const result = await server.apiFetch<{work_orders: WorkOrderRecord[]}>("/tenants/midwest/ops/work-orders?company=MH01");
    expect(result.work_orders.find(row => row.id === work.id)).toMatchObject({ start_date: start, due_date: later });
    await page.screenshot({path: info.outputPath("schedule.png")});
  } finally {
    await server.stop();
  }
});
