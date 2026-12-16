import { test, expect } from "@playwright/test";
import { startLiveBomcadServer } from "./helpers/liveServer";
import { todayIsoDate } from "../src/lib/format";
import { dayAfter } from "../src/areas/issues/visitDates";
import type { SalesOrderRecord } from "../src/types/domain";

test("a pending line price follows the order across reloads and holds the customer PDF", async ({ page }, info) => {
  const server = await startLiveBomcadServer({ webDir: process.env.BOMCAD_TEST_WEB });
  try {
    const tenant = "factory";
    const base = "/tenants/" + tenant;
    const sales = base + "/master/sales-orders";
    const id = "SO-2026-1003";
    const pdf = server.url + "/api" + base + "/sales/orders/" + id + "/acknowledgement.pdf?company=MH01";
    await server.apiFetch("/tenants/seed-sample", {
      method: "POST", body: { sample: "enterprise_mfg", slug: tenant },
    });
    const today = todayIsoDate();
    await server.apiFetch(sales, {
      method: "POST",
      body: {
        id, company: "MH01", plant_id: "P100", customer_id: "C-NORTHSTAR", currency: "USD",
        order_date: today, requested_date: dayAfter(today, 15), status: "confirmed",
        lines: [{ line_no: 10, item_id: "MHC-SOL-01", description: "Solenoid",
          qty_ordered: "2", qty_shipped: "0", unit: "ea", unit_price: "7.80" }],
      },
    });
    await server.authenticatePage(page, "#" + tenant + "/operations/orders");
    await page.getByText(id, { exact: true }).first().click();
    const request = page.getByTestId("so-blocker-request-pricing-approval");
    const pending = page.getByRole("button", {name: "PDF awaiting price approval"});
    await expect(pending).toBeDisabled();
    await expect(page.getByTestId("so-blocker-BELOW_MARGIN_FLOOR")).toContainText("66.30");
    expect((await page.request.get(pdf)).status()).toBe(422);
    await request.click();
    const review = page.getByRole("button", {name: /^Review PROP-/});
    await expect(review).toBeVisible();
    const first = await review.innerText();
    await page.reload();
    await expect(review).toHaveText(first);
    await expect(request).toHaveCount(0);
    await expect(pending).toBeDisabled();
    await page.screenshot({path: info.outputPath("held.png")});
    const records = await server.apiFetch<{items: {data: SalesOrderRecord; version: number}[]}>(sales);
    const order = records.items.find(item => item.data.id === id)!;
    order.data.lines[0].unit_price = "5";
    await server.apiFetch(sales + "/" + id, {
      method: "PUT", headers: {"If-Match": String(order.version)},
      body: {expected_version: order.version, data: order.data},
    });
    await page.reload();
    await expect(request).toBeVisible();
    await request.click();
    await expect(review).toBeVisible();
    await expect(review).not.toHaveText(first);
    const proposals = base + "/proposals";
    const queue = await server.apiFetch<{proposals: {id: string; kind: string}[]}>(proposals + "?company=MH01");
    const prices = queue.proposals.filter(p => p.kind === "pricing_approval");
    expect(prices).toHaveLength(1);
    for (const action of ["approve", "execute"]) {
      await server.apiFetch(proposals + "/" + prices[0].id + "/" + action, {method: "POST", body: {}});
    }
    await page.reload();
    await expect(page.getByRole("button", {name: "Acknowledgement PDF"}).first()).toBeEnabled();
    await expect(page.getByTestId("so-blocker-PRICING_OVERRIDE_APPROVED")).toContainText("5.00");
    expect((await page.request.get(pdf)).status()).toBe(200);
    await page.screenshot({path: info.outputPath("approved.png")});
  } finally {
    await server.stop();
  }
});
