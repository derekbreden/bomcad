import { expect, test, type Locator } from "@playwright/test";
import { startLiveBomcadServer, attachLiveAuditor } from "./helpers/liveServer";
import { todayIsoDate } from "../src/lib/format";

test("a walk-in takes a paid light, with a gift receipt that Books can reprint", async ({ page }, info) => {
  const server = await startLiveBomcadServer();
  try {
    const auditor = attachLiveAuditor(page);
    const tenant = "willow-spoke", company = "US01", part = "FF-R";
    const base = `/tenants/${tenant}`;
    await server.createTenant({ slug: tenant, company_code: company, business_profile: "smb_general", legal_name: "Willow Spoke Bikes" });
    const post = (path: string, body: Record<string, unknown>) => server.apiFetch(base + path, { method: "POST", body });
    await post("/master/items", {
      id: part, company, sku: part, name: "Firefly USB rear light", base_unit: "ea", kind: "purchased",
      standard_unit_cost_6dp: "11.25", default_sell_price: "24.00",
    });
    await post("/ledger/movements", {
      movement_type: "701", company, plant: "US01-01", part_id: part, storage_location: "Lights",
      unit: "ea", qty: "4", expected_on_hand: "0", expected_reserved: "0", unit_cost: "11.25",
      posting_date: todayIsoDate(), reference: "COUNT", reason: "On the shelf",
    });
    await server.authenticatePage(page, `#${tenant}/operations/inventory`);
    const shelf = page.getByTestId("shelf-row-FF-R");
    await expect(shelf).toContainText("$24.00");
    await page.getByLabel("Find a part or location").fill("firefly rear");
    await shelf.getByRole("button", { name: "Sell", exact: true }).click();
    const form = page.getByRole("dialog", { name: "Counter sale" });
    await expect(form.getByLabel("Unit price (USD)")).toHaveValue("24.00");
    await form.getByLabel("Sales tax (%)").fill("0");
    await expect(form).toContainText("Total $24.00");
    await form.getByLabel("Cash received").fill("23.99");
    await expect(form.getByRole("button", { name: "Record cash sale" })).toBeDisabled();
    await form.getByLabel("Cash received").fill("50");
    await expect(form).toContainText(/Change due\s*\$26\.00/);
    await page.screenshot({ path: info.outputPath("counter.png") });
    await page.setViewportSize({ width: 390, height: 844 });
    const fits = () => expect.poll(() => page.evaluate(() => document.documentElement.scrollWidth)).toBe(390);
    await fits();
    await page.screenshot({ path: info.outputPath("counter-phone.png") });
    const [response] = await Promise.all([
      page.waitForResponse(r => r.url().endsWith("books.counter.sale")),
      form.getByRole("button", { name: "Record cash sale" }).click(),
    ]);
    expect(response.ok(), await response.text()).toBeTruthy();
    const id = response.request().postDataJSON().receipt_id;
    const paid = page.getByRole("dialog", { name: "Paid receipt" });
    await expect(paid).toContainText(id);
    await expect(paid).toContainText(/Cash received\s*\$50\.00/);
    await expect(paid).toContainText(/Change due\s*\$26\.00/);
    await fits();
    await page.screenshot({ path: info.outputPath("paid-phone.png") });
    async function print(button: Locator, kind: string, name: string) {
      const [pdf] = await Promise.all([page.waitForEvent("download"), button.click()]);
      expect(pdf.suggestedFilename()).toBe(`${kind}-${id}.pdf`);
      await pdf.saveAs(info.outputPath(`${name}.pdf`));
    }
    await print(paid.getByRole("button", { name: "Receipt PDF", exact: true }), "receipt", "receipt");
    await print(paid.getByRole("button", { name: "Gift receipt PDF" }), "gift-receipt", "gift");
    await paid.getByRole("button", { name: "Open in Books" }).click();
    const inspector = page.getByTestId("properties-inspector");
    await expect(inspector).toContainText("Firefly USB rear light");
    await expect(inspector).toContainText(/Cash received\s*\$50\.00/);
    await expect(inspector).toContainText(/Change given\s*\$26\.00/);
    await page.reload();
    await expect(inspector).toContainText(id);
    await expect(inspector.getByRole("button", { name: "Return", exact: true })).toBeVisible();
    await print(inspector.getByRole("button", { name: "Gift receipt PDF" }), "gift-receipt", "gift-from-books");
    await fits();
    await page.screenshot({ path: info.outputPath("books-phone.png") });
    await page.setViewportSize({ width: 1440, height: 900 });
    await page.reload();
    await expect(inspector).toContainText(id);
    await print(inspector.getByRole("button", { name: "Receipt PDF", exact: true }), "receipt", "receipt-from-books");
    await page.getByRole("button", { name: "Close Properties Inspector" }).click();
    const row = page.getByRole("main").getByRole("row").filter({ hasText: id });
    await page.getByLabel("Search by number, customer or item…").fill("Firefly");
    await expect(row).toContainText("Firefly USB rear light");
    await expect(row).toContainText("Paid");
    await expect(row.getByRole("button", { name: "Pay", exact: true })).toHaveCount(0);
    await page.screenshot({ path: info.outputPath("books.png") });
    await print(row.getByRole("button", { name: "Receipt PDF", exact: true }), "receipt", "reprint");
    await row.getByRole("button", { name: `Actions for receipt ${id}` }).click();
    await print(page.getByRole("menuitem", { name: "Gift receipt PDF" }), "gift-receipt", "gift-reprint");
    await post("/books/op/books.counter.sale", response.request().postDataJSON());
    const { positions } = await server.apiFetch<{ positions: { on_hand: string; total_value: string }[] }>(
      base + "/ledger/stock?company=US01&part_id=FF-R",
    );
    expect(positions).toHaveLength(1);
    expect(Number(positions[0].on_hand)).toBe(3);
    expect(Number(positions[0].total_value)).toBe(33.75);
    await row.getByRole("button", { name: "Return", exact: true }).click();
    const back = page.getByTestId("return-sale");
    await expect(back).toContainText(id);
    await expect(back).toContainText("Firefly USB rear light");
    await expect(back.getByLabel("Return quantity")).toHaveValue("1");
    await expect(back.getByRole("button", { name: "Issue credit" })).toBeDisabled();
    await back.getByLabel("Name for the credit").fill("Nell West");
    await page.setViewportSize({ width: 390, height: 844 });
    await fits();
    await page.screenshot({ path: info.outputPath("gift-return.png") });
    const [credit] = await Promise.all([
      page.waitForResponse(r => r.url().endsWith("books.invoices.credit")),
      back.getByRole("button", { name: "Issue credit" }).click(),
    ]);
    expect(credit.ok(), await credit.text()).toBeTruthy();
    expect(credit.request().postDataJSON().source_receipt_id).toBe(id);
    const memo = credit.request().postDataJSON().credit_id;
    await expect(inspector).toContainText("Nell West");
    await expect(inspector).toContainText("Receipt " + id);
    await expect(inspector).toContainText(/Credit available\s*\$24\.00/);
    await expect(page).toHaveURL(new RegExp("#books/invoices/" + memo + "$"));
    await page.screenshot({ path: info.outputPath("gift-credit.png") });
    await page.setViewportSize({ width: 1440, height: 900 });
    await page.getByRole("button", { name: "Close Properties Inspector" }).click();
    await expect(page).toHaveURL(/#books\/money-in(\?tab=invoices)?$/);
    const restored = await server.apiFetch<{ positions: { on_hand: string; total_value: string }[] }>(
      base + "/ledger/stock?company=US01&part_id=FF-R",
    );
    expect(Number(restored.positions[0].on_hand)).toBe(4);
    expect(Number(restored.positions[0].total_value)).toBe(45);
    await page.reload();
    await expect(row).toBeVisible();
    await expect(inspector).toBeHidden();
    await expect(row.getByRole("button", { name: "Return", exact: true })).toHaveCount(0);
    await row.getByText("Firefly USB rear light").first().click();
    await expect(inspector).toContainText(memo);
    await page.screenshot({ path: info.outputPath("return-history.png") });
    await page.getByRole("button", { name: "Close Properties Inspector" }).click();
    await page.getByRole("button", { name: "Counter totals" }).click();
    const totals = page.getByTestId("counter-totals");
    await expect(totals).toContainText(/Store credit issued\s*\$24\.00/);
    await totals.getByLabel("Opening cash").fill("75");
    await totals.getByLabel("Cash taken out").fill("20");
    await totals.getByLabel("Counted cash").fill("78.75");
    await expect(totals).toContainText("$0.25 short");
    await post("/books/op/books.counter.sale", {
      ...response.request().postDataJSON(), receipt_id: "RCPT-SECOND", tax_rate: "7.5", amount_paid: "25.80", payment: "card", cash_tendered: undefined,
    });
    await totals.getByRole("button", { name: "Refresh receipts" }).click();
    await expect(totals).toContainText(/Total received\s*\$49\.80/);
    await expect(totals).toContainText(/Sales tax included\s*\$1\.80/);
    await expect(totals).toContainText(/Expected cash\s*\$79\.00/);
    await expect(totals).toContainText("$0.25 short");
    await page.screenshot({ path: info.outputPath("counter-count.png") });
    await page.setViewportSize({ width: 390, height: 844 });
    await fits();
    await totals.getByLabel("Counted cash").fill("79.00");
    await expect(totals).toContainText("Cash matches");
    await page.screenshot({ path: info.outputPath("counter-count-phone.png") });
    await totals.getByRole("button", { name: memo }).click();
    await expect(inspector).toContainText("Nell West");
    await page.goto(server.url + "/?tenant=" + tenant + "#operations/inventory");
    await page.getByTestId("inv-tab-movements").click();
    const receipt = page.getByRole("button", { name: "Open receipt RCPT-SECOND" });
    await expect(receipt).toBeVisible();
    await expect(page.getByText("Counter sale", { exact: true })).toHaveCount(2);
    await fits();
    await page.screenshot({ path: info.outputPath("sales-on-shelf.png") });
    await receipt.click();
    await expect(inspector).toContainText("RCPT-SECOND");
    await expect(inspector).toContainText("$25.80");
    await auditor.assertClean(page);
  } finally {
    await server.stop();
  }
});
