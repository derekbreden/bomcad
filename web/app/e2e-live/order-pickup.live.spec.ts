import { expect, test } from "@playwright/test";
import { startLiveBomcadServer, attachLiveAuditor } from "./helpers/liveServer";
import { todayIsoDate } from "../src/lib/format";

test("the last held light is collected, paid for and returned against the same order", async ({ page }, info) => {
  const server = await startLiveBomcadServer();
  try {
    const audit = attachLiveAuditor(page);
    const tenant = "willow", company = "US01", plant = "US01-01", date = todayIsoDate();
    const base = "/tenants/" + tenant;
    await server.createTenant({ slug: tenant, company_code: company, business_profile: "smb_general", legal_name: "Willow Cycles" });
    const post = (path: string, body: Record<string, unknown>) => server.apiFetch(base + path, { method: "POST", body });
    await post("/master/items", {
      id: "LIGHT", company, sku: "LIGHT", name: "Rear light", base_unit: "ea",
      kind: "purchased", standard_unit_cost_6dp: "11.25", default_sell_price: "28",
    });
    await post("/ledger/movements", {
      movement_type: "561", company, plant, part_id: "LIGHT", storage_location: "Display",
      unit: "ea", qty: "1", expected_on_hand: "0", expected_reserved: "0", unit_cost: "11.25",
      posting_date: date, reference: "OPEN", reason: "Opening stock",
    });
    await post("/master/customers", {
      id: "NELL", company, code: "NELL", name: "Nell West", sms_opt_in: false, payment_terms_days: 0, tax_exempt: false, properties: [],
    });
    await post("/master/sales-orders", {
      id: "SO-HOLD", company, plant_id: plant, customer_id: "NELL", customer_po: "HOLD-41",
      order_date: date, requested_date: date, currency: "USD", payment_terms_days: 0, status: "confirmed",
      lines: [{ line_no: 1, item_id: "LIGHT", description: "Rear light", qty_ordered: "1",
        qty_shipped: "0", unit: "ea", unit_price: "24.00", requested_date: date }],
    });
    const capture = async (name: string) => {
      await expect.poll(() => page.evaluate(() => document.documentElement.scrollWidth)).toBe(390);
      await page.screenshot({ path: info.outputPath(name + ".png") });
    };
    const order = () => server.apiFetch<{
      can_invoice: boolean; customer_name: string; invoiced: string; credits: string; goods_cost: string;
      contribution: string; return_cost_change: string; delivered_value: string;
    }>(base + "/sales/orders/SO-HOLD/margin?company=" + company);
    const stock = async () => (await server.apiFetch<{ positions: { on_hand: string; storage_location: string }[] }>(
      base + "/ledger/stock?company=" + company + "&part_id=LIGHT",
    )).positions;
    await server.authenticatePage(page, "#" + tenant + "/operations/inventory");
    await page.setViewportSize({ width: 390, height: 844 });
    await expect(page.getByTestId("shelf-row-LIGHT")).toContainText("1 for Nell West");
    await capture("held-at-counter");
    await page.getByTestId("shelf-orders-LIGHT").click();
    await page.getByRole("button", { name: "Collect payment at pickup" }).click();
    const form = page.getByRole("dialog", { name: "Order pickup" });
    await expect(form).toContainText("Nell West");
    await expect(form).toContainText("$24.00");
    await form.getByLabel("Sales tax (%)").fill("8.25");
    await form.getByLabel("Cash received").fill("30");
    await expect(form).toContainText(/Change due\s*\$4\.02/);
    await capture("payment");
    const [response] = await Promise.all([
      page.waitForResponse(r => r.url().endsWith("/SO-HOLD/pickup")),
      form.getByRole("button", { name: "Complete pickup" }).click(),
    ]);
    expect(response.ok(), await response.text()).toBeTruthy();
    const id = response.request().postDataJSON().receipt_id;
    const paid = page.getByRole("dialog", { name: "Paid receipt" });
    await expect(paid).toContainText(id);
    await expect(paid).toContainText(/Total paid\s*\$25\.98/);
    await capture("receipt");
    const [pdf] = await Promise.all([page.waitForEvent("download"), paid.getByRole("button", { name: "Receipt PDF", exact: true }).click()]);
    await pdf.saveAs(info.outputPath("receipt.pdf"));
    await paid.getByRole("button", { name: "Open in Books" }).click();
    const inspector = page.getByTestId("properties-inspector");
    await expect(inspector).toContainText(id);
    await page.reload();
    await expect(inspector).toContainText("SO-HOLD");
    await expect(inspector).toContainText(/Collected by\s*Nell West/);
    await expect(inspector).toContainText(/Balance due\s*\$0\.00/);
    await capture("receipt-in-books");
    const collected = await order();
    expect(collected.can_invoice).toBe(false);
    expect(collected.customer_name).toBe("Nell West");
    expect(Number(collected.invoiced)).toBe(24);
    expect(Number(collected.delivered_value)).toBe(24);
    expect(Number(collected.goods_cost)).toBe(11.25);
    expect(Number(collected.contribution)).toBe(12.75);
    expect((await stock()).reduce((sum, p) => sum + Number(p.on_hand), 0)).toBe(0);
    await inspector.getByRole("button", { name: "Return", exact: true }).click();
    const back = page.getByTestId("return-sale");
    await expect(back).toContainText("Nell West");
    await expect(back).toContainText("SO-HOLD");
    await expect(back.getByLabel("Name for the credit")).toHaveCount(0);
    await capture("return");
    await back.getByRole("button", { name: "Issue credit" }).click();
    await expect(inspector).toContainText(/Credit available\s*\$25\.98/);
    await expect(inspector).toContainText("Nell West");
    await capture("credit");
    const returned = await order();
    expect(returned.can_invoice).toBe(false);
    expect(Number(returned.credits)).toBe(24);
    expect(Number(returned.return_cost_change)).toBe(-11.25);
    expect(returned.contribution).toBeDefined();
    expect(Number(returned.contribution)).toBe(0);
    const shelf = await stock();
    expect(shelf).toHaveLength(1);
    expect(shelf[0].storage_location).toBe("Display");
    expect(Number(shelf[0].on_hand)).toBe(1);
    await page.goto(server.url + "/?tenant=" + tenant + "#operations/inventory");
    await page.getByTestId("inv-tab-movements").click();
    await page.getByText("Order pickup", { exact: true }).click();
    await expect(inspector).toContainText("SO-HOLD");
    await expect(inspector).toContainText(id);
    await capture("pickup-history");
    await inspector.getByRole("button", { name: "Open receipt in Books" }).click();
    await expect(inspector).toContainText("Nell West");
    await expect(inspector).toContainText(id);
    await audit.assertClean(page);
  } finally {
    await server.stop();
  }
});
