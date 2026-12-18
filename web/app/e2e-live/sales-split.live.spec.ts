import { test, expect } from "@playwright/test";
import { startLiveBomcadServer } from "./helpers/liveServer";
import { dayAfter } from "../src/areas/issues/visitDates";
import { todayIsoDate } from "../src/lib/format";
import type { SalesOrderDiagnosticsResponse, SalesAtpResponse } from "../src/types/domain";

const original = "SO-MH-8001";
const child = original + "-BO1";
const wo = "WO-MH-3001";
const api = "/tenants/midwest";

async function sample() {
  const server = await startLiveBomcadServer();
  try {
    await server.apiFetch("/tenants/seed-sample", {
      method: "POST", body: { sample: "enterprise_mfg", slug: "midwest" },
    });
    const orderPage = (order: string) => server.url + "/?tenant=midwest#operations/orders/" + order;
    const diagnostics = (order: string) =>
      server.apiFetch<SalesOrderDiagnosticsResponse>(api + "/sales/orders/" + order + "/diagnostics?company=MH01");
    return { server, diagnostics, orderPage };
  } catch (err) {
    await server.stop();
    throw err;
  }
}

test("two urgent valves ship while the backorder keeps the remaining production", async ({ page }, info) => {
  const { server, diagnostics, orderPage } = await sample();
  const id = (name: string) => page.getByTestId(name);
  const detail = id("sales-order-detail-panel");
  const split = async (keep: number, date: string, separate: boolean) => {
    await page.getByRole("button", { name: "Actions for line 1", exact: true }).click();
    await id("so-line-split-1").click();
    await id("rescue-ship-now-input").fill(String(keep));
    await id("rescue-bo-date-input").fill(date);
    await id("rescue-split-new-order").selectOption(separate ? "separate" : "same");
    const next = page.waitForResponse(response => response.url().endsWith("/split-line"));
    await id("so-line-rescue-submit-btn").click();
    const response = await next;
    expect(response.ok(), JSON.stringify((await response.json()).error)).toBe(true);
    await expect(id("so-line-rescue-modal")).toBeHidden();
  };

  const receive = async (quantity: number, open: number) => {
    await page.getByRole("button", { name: "Receive " + open, exact: true }).click();
    const good = page.getByLabel("Good Quantity Completed");
    await expect(good).toHaveValue(String(open));
    await good.fill(String(quantity));
    await page.getByLabel("Finished Goods Location").fill("WH-MKE");
    const receipt = page.waitForResponse(response => response.url().endsWith("/complete"));
    await id("confirm-complete-wo-btn").click();
    const received = await receipt;
    expect(received.ok(), JSON.stringify((await received.json()).error)).toBe(true);
    await expect(id("wo-complete-modal")).toBeHidden();
  };
  const checkStock = async (name: string, local: number) => {
    const requested = page.waitForResponse(response => response.url().endsWith("/sales/atp"));
    await id("so-action-next-step").click();
    const stock: SalesAtpResponse = (await (await requested).json()).data;
    expect(stock.shortage_qty).toBe("4");
    expect(stock.promised_qty).toBe("12");
    expect(Number(stock.local_available)).toBe(local);
    const result = id("atp-results-panel");
    if (local < 12) await expect(result).toContainText(wo);
    if (local > 0) await expect(result).toContainText(`use ${Math.min(local, 10)} of 10 units of safety stock`);
    await page.screenshot({ path: info.outputPath(name + ".png") });
    await page.getByRole("button", { name: "Close", exact: true }).last().click();
  };

  try {
    await server.authenticatePage(page, "#midwest/operations/orders");
    await expect(id("so-row-" + original)).toBeVisible();
    await page.goto(orderPage(original));
    const initial = await diagnostics(original);
    const deadline = initial.order.requested_date!;
    await expect(detail).toContainText("4 short");
    await split(28, dayAfter(todayIsoDate(), 2), false);
    const orderLine = (n: number) => id("so-lines-availability-table").getByRole("row")
      .filter({ has: page.getByRole("button", { name: "Actions for line " + n, exact: true }) });
    await expect(orderLine(2).getByText("14 available for this order", { exact: true })).toBeVisible();
    await expect(orderLine(2)).not.toContainText("short");
    await expect(orderLine(1).getByText("12 available for this order", { exact: true })).toBeVisible();
    await expect(orderLine(1)).toContainText("12 due");
    await expect(orderLine(1)).toContainText("4 short");
    await split(12, deadline, true);
    const ship = id("so-action-ship");
    await expect(ship).toBeEnabled();
    await ship.click();
    await page.getByLabel("Ship now for line 1 (ea)", { exact: true }).fill("0");
    await page.getByLabel("Lot for line 2", { exact: true }).selectOption("LOT-VLV-2601");
    const shipment = page.waitForResponse(response => response.url().endsWith("/ship"));
    await id("ship-so-submit-btn").click();
    const posted = await shipment;
    expect(posted.ok(), JSON.stringify((await posted.json()).error)).toBe(true);
    await expect(id("ship-sales-order-drawer")).toBeHidden();

    const retained = await diagnostics(original);
    const incoming = await diagnostics(child);
    expect(retained.line_availability[0].expected_receipts).toHaveLength(0);
    const line = incoming.line_availability[0];
    expect(Number(line.available)).toBe(0);
    expect(Number(line.short_by_date)).toBe(4);
    expect(line.expected_receipts).toMatchObject([{ id: wo, qty: "12" }]);
    await page.goto(orderPage(child));
    await expect(detail).toContainText("4 short");
    await expect(detail).toContainText(wo);
    await page.screenshot({ path: info.outputPath("backorder.png") });
    await checkStock("supply", 0);
    await detail.getByRole("button", { name: wo + " →" }).click();
    const row = id("wo-table-row-" + wo);
    await expect(row).toHaveClass(/selected/);
    await expect(row).toContainText(original);
    await page.screenshot({ path: info.outputPath("production.png") });
    await expect(page).toHaveURL(/operations\/mes\/WO-MH-3001/);
    await page.goBack();
    await expect(detail).toContainText(child);
    await page.goForward();
    await expect(row).toHaveClass(/selected/);

    await page.goto("about:blank");
    await page.goto(server.url + "/?tenant=midwest#operations/mes/" + wo);
    await expect(row).toHaveClass(/selected/);
    await expect(row).toContainText("0 of 12");
    await id("wo-kit-btn-" + wo).click();
    const issue = page.waitForResponse(response => response.url().endsWith("/kit"));
    await page.getByRole("button", { name: "Issue Kit", exact: true }).click();
    const issued = await issue;
    expect(issued.ok(), JSON.stringify((await issued.json()).error)).toBe(true);
    await expect(id("wo-kit-modal")).toBeHidden();
    await expect(row).toContainText("Kitted");
    await page.getByRole("button", { name: "Actions for " + wo }).click();
    await id("wo-confirm-btn-" + wo).click();
    await page.getByLabel("Good Qty", { exact: true }).fill("5");
    await page.getByLabel("Setup Minutes").fill("0");
    await page.getByLabel("Run Minutes").fill("0");
    await page.getByRole("button", { name: "Post Confirmation" }).click();
    await expect(id("wo-confirm-modal")).toBeHidden();
    await expect(row).toContainText("0 of 12");
    expect((await diagnostics(child)).line_availability[0].expected_receipts)
      .toMatchObject([{ id: wo, qty: "12" }]);
    await receive(5, 12);
    await expect(row).toContainText("5 of 12");
    await expect(id("wo-clock-in-btn-" + wo)).toBeVisible();
    await expect(id("wo-clock-out-btn-" + wo)).toHaveCount(0);
    await expect(id("mes-job-costing-card")).toContainText("Work in process · $1,155.00");
    await page.screenshot({ path: info.outputPath("remaining.png") });
    const partial = (await diagnostics(child)).line_availability[0];
    expect(Number(partial.available)).toBe(5);
    expect(Number(partial.short_by_date)).toBe(4);
    expect(partial.expected_receipts).toMatchObject([{ id: wo, qty: "7" }]);
    await page.goto(orderPage(child));
    await expect(detail.getByText("5 available for this order", { exact: true })).toBeVisible();
    await expect(detail).toContainText("4 short");
    await page.screenshot({ path: info.outputPath("partial.png") });
    await checkStock("reserve", 5);

    const moved = dayAfter(deadline, 7);
    await page.getByRole("button", { name: "More actions for " + child }).click();
    await id("so-action-reschedule").click();
    await id("so-reschedule-date-input").fill(moved);
    await id("so-reschedule-save-btn").click();
    await expect(id("so-reschedule-drawer")).toBeHidden();
    const later = await diagnostics(child);
    expect(later.order.requested_date).toBe(moved);
    expect(later.line_availability[0].expected_receipts).toEqual(partial.expected_receipts);
    expect((await diagnostics(original)).order.requested_date).toBe(deadline);
    await detail.getByRole("button", { name: wo + " →" }).click();
    await expect(row).toHaveClass(/selected/);
    await receive(7, 7);
    await expect(row).toContainText("12 of 12");
    const finished = (await diagnostics(child)).line_availability[0];
    expect(Number(finished.available)).toBe(12);
    expect(Number(finished.short_by_date)).toBe(4);
    expect(finished.expected_receipts ?? []).toHaveLength(0);
    await page.goto(orderPage(child));
    await expect(detail.getByText("12 available for this order", { exact: true })).toBeVisible();
    await expect(detail).toContainText("4 short");
    await page.screenshot({ path: info.outputPath("finished.png") });
  } finally {
    await server.stop();
  }
});

test("an earlier backorder cannot ship late production or count the same valves twice", async ({ page }, info) => {
  const { server, diagnostics, orderPage } = await sample();
  const orders = api + "/sales/orders/";
  try {
    const due = (await diagnostics(original)).order.requested_date!;
    await server.apiFetch(orders + original + "/split-line", {
      method: "POST", body: {
        company: "MH01", line_no: 1, ship_now_qty: "14",
        backorder_requested_date: dayAfter(due, 7), split_to_new_order: true,
      },
    });
    const later = (await diagnostics(child)).line_availability[0];
    expect(Number(later.short_by_date)).toBe(4);
    expect(later.expected_receipts).toMatchObject([{ id: wo, qty: "12" }]);

    const early = dayAfter(todayIsoDate(), 2);
    await server.apiFetch(orders + child + "/reschedule", {
      method: "POST", body: { company: "MH01", requested_date: early },
    });
    const urgent = (await diagnostics(child)).line_availability[0];
    const firstOrder = (await diagnostics(original)).line_availability[0];
    expect(Number(urgent.available)).toBe(14);
    expect(Number(urgent.short_by_date)).toBe(2);
    expect(urgent.expected_receipts ?? []).toHaveLength(0);
    expect(Number(firstOrder.available)).toBe(0);
    expect(firstOrder.expected_receipts).toMatchObject([{ id: wo, qty: "10" }]);
    expect(Number(firstOrder.short_by_date)).toBe(4);
    await server.createTenant({
      slug: "summit", legal_name: "Summit Service", company_code: "US01", business_profile: "local_service",
    });

    await server.authenticatePage(page, "#midwest/operations/orders");
    await expect(page.getByTestId("so-row-" + child)).toBeVisible();
    await page.goto(orderPage(child));
    const detail = page.getByTestId("sales-order-detail-panel");
    await expect(detail.getByText("14 available for this order", { exact: true })).toBeVisible();
    await expect(detail).toContainText("2 short");
    await page.screenshot({ path: info.outputPath("early.png") });
    const company = page.getByRole("combobox", { name: "Company scope selector" });
    await company.selectOption("summit");
    await expect(company).toHaveValue("summit");
    await expect(detail).toBeHidden();
    await page.goto(server.url + "/?tenant=summit#operations/orders");
    await expect(page.getByRole("heading", { name: "No sales orders yet" })).toBeVisible();
    await expect(page.getByText(child, { exact: true })).toHaveCount(0);
    await company.selectOption("midwest");
    await expect(detail).toContainText(child);
    await page.goBack();
    await expect(company).toHaveValue("summit");
    await expect(detail).toBeHidden();
    await page.goForward();
    await expect(company).toHaveValue("midwest");
    await expect(detail).toContainText(child);
    await page.setViewportSize({ width: 390, height: 844 });
    await page.reload();
    await expect(detail).toContainText(child);
    await page.screenshot({ path: info.outputPath("backorder-mobile.png") });
  } finally {
    await server.stop();
  }
});
