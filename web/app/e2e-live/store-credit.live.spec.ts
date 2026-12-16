import { expect, test } from "@playwright/test";
import { startLiveBomcadServer, attachLiveAuditor } from "./helpers/liveServer";
import { quoteText } from "./helpers/quoteText";
import { formatShortDate, todayIsoDate } from "../src/lib/format";

test("a returned gift buys a tube and pays part of another sale without inflating the till", async ({ page }, info) => {
  const server = await startLiveBomcadServer();
  try {
    const auditor = attachLiveAuditor(page);
    const tenant = "three-speed", company = "US01", plant = "US01-01", date = todayIsoDate();
    await server.createTenant({ slug: tenant, company_code: company, business_profile: "smb_general", legal_name: "Three Speed Bikes" });
    const post = (path: string, body: Record<string, unknown>) =>
      server.apiFetch("/tenants/" + tenant + path, { method: "POST", body });
    for (const [id, name, price, cost] of [
      ["LIGHT", "Rear light", "24.00", "13.50"], ["TUBE", "Road tube", "11.50", "4.25"],
    ]) {
      await post("/master/items", {
        id, company, sku: id, name, base_unit: "ea", kind: "purchased", standard_unit_cost_6dp: cost, default_sell_price: price,
      });
      await post("/ledger/movements", {
        movement_type: "561", company, plant, part_id: id, storage_location: "Wall",
        unit: "ea", qty: "4", expected_on_hand: "0", expected_reserved: "0", unit_cost: cost,
        posting_date: date, reference: "OPEN", reason: "Opening stock",
      });
    }
    await post("/books/op/books.counter.sale", {
      company, date, confirmed: true, receipt_id: "RCPT-GIFT", currency: "USD", plant, part_id: "LIGHT", storage_location: "Wall",
      quantity: "1", unit_price: "24", tax_rate: "8.25", amount_paid: "25.98", payment: "card",
    });
    await post("/books/op/books.invoices.credit", {
      company, date, confirmed: true, source_receipt_id: "RCPT-GIFT", credit_id: "CM-LIGHT", customer_id: "PAT", customer_name: "Pat Lane",
      amount: "24", tax_amount: "1.98", rma_restock: { part_id: "LIGHT", quantity: "1", destination: "fg" },
    });
    const capture = async (name: string) => {
      await expect.poll(() => page.evaluate(() => document.documentElement.scrollWidth)).toBe(390);
      await page.screenshot({ path: info.outputPath(name + ".png") });
    };
    const form = page.getByRole("dialog", { name: "Counter sale" });
    const paid = page.getByRole("dialog", { name: "Paid receipt" });
    const inspector = page.getByTestId("properties-inspector");
    const stock = "#" + tenant + "/operations/inventory";
    await server.authenticatePage(page, stock);
    await page.setViewportSize({ width: 390, height: 844 });
    async function start(part: string) {
      await page.getByTestId("shelf-sell-" + part).click();
      await form.getByLabel("Sales tax (%)").fill("8.25");
      await form.getByLabel("Payment method").selectOption("credit");
      await form.getByLabel("Find store credit").fill("Pat");
      await form.getByRole("button", { name: /CM-LIGHT/ }).click();
    }
    async function record(label: string, name: string) {
      const [response] = await Promise.all([
        page.waitForResponse(r => r.url().endsWith("books.counter.sale")),
        form.getByRole("button", { name: label }).click(),
      ]);
      expect(response.ok(), await response.text()).toBeTruthy();
      const id = response.request().postDataJSON().receipt_id;
      await expect(paid).toContainText(id);
      await capture(name);
      const [pdf] = await Promise.all([page.waitForEvent("download"), paid.getByRole("button", { name: "Receipt PDF", exact: true }).click()]);
      await pdf.saveAs(info.outputPath(name + ".pdf"));
      await paid.getByRole("button", { name: "Open in Books" }).click();
      await expect(inspector).toContainText(id);
      await expect(page.getByText(/Couldn.t open invoice/)).toHaveCount(0);
      return id;
    }
    await start("TUBE");
    await expect(form).toContainText(/Credit to use\s*\$12\.45/);
    await expect(form).toContainText(/Credit after sale\s*\$13\.53/);
    await expect(form).not.toContainText("Store credit used");
    await capture("apply");
    await record("Apply store credit", "paid-with-credit");
    await expect(inspector).toContainText(/Store credit used\s*\$12\.45/);
    await expect(inspector).toContainText(/Credit left at sale\s*\$13\.53/);
    await expect(inspector).not.toContainText("Paid by card");
    await capture("credit-in-books");
    await page.getByRole("button", { name: "Close Properties Inspector" }).click();
    const memo = page.getByRole("row", { name: /CM-LIGHT/ });
    await expect(memo).toContainText(/Credit left\s*\$13\.53/);
    await expect(memo).toContainText(/Credit used\s*\$12\.45/);
    await page.evaluate(hash => { window.location.hash = hash; }, stock);
    await start("LIGHT");
    await expect(form).toContainText(/Balance due\s*\$12\.45/);
    await form.getByLabel("Pay balance by").selectOption("cash");
    await form.getByLabel("Cash received").fill("20");
    await expect(form).toContainText(/Change due\s*\$7\.55/);
    await capture("split");
    const second = await record("Record $12.45 cash", "paid-with-both");
    await page.reload();
    await expect(inspector).toContainText(/Change given\s*\$7\.55/);
    await expect(inspector).toContainText(/Store credit used\s*\$13\.53/);
    await capture("split-in-books");
    await page.getByRole("button", { name: "Close Properties Inspector" }).click();
    await expect(memo).toContainText(/Credit left\s*\$0\.00/);
    await expect(memo).toContainText(/Credit used\s*\$25\.98/);
    await page.getByRole("button", { name: "Counter totals" }).click();
    const totals = page.getByTestId("counter-totals");
    await expect(totals).toContainText(/Cash received\s*\$12\.45/);
    await expect(totals).toContainText(/Card payments\s*\$25\.98/);
    await expect(totals).toContainText(/Store credit used\s*\$25\.98/);
    await expect(totals).toContainText(/Store credit issued\s*\$25\.98/);
    await expect(totals).toContainText(/Net sales before tax\s*\$35\.50/);
    await expect(totals).toContainText(/Tax after returns\s*\$2\.93/);
    await totals.getByLabel("Opening cash").fill("50");
    await totals.getByLabel("Counted cash").fill("62.45");
    await expect(totals).toContainText("Cash matches");
    await capture("register");
    const count = info.outputPath("cash-count.pdf");
    await page.pdf({ path: count, format: "Letter" });
    const paper = await quoteText(count);
    for (const value of [
      "Three Speed Bikes", formatShortDate(date, true), "Location " + plant, "Counted cash $62.45", "Cash matches",
      "Counted by", "Received by", "Cash $12.45", "$20.00 tendered", "$7.55 change", "Store credit CM-LIGHT $13.53",
      "Store credit issued for RCPT-GIFT", "-$25.98", second,
    ]) expect(paper).toContain(value);
    expect(paper).not.toMatch(/Refresh receipts|Clear cash draft|Print count|Pat Lane|Search/);
    await totals.getByRole("button", { name: second }).click();
    await expect(inspector).toContainText(second);
    await inspector.getByRole("button", { name: "Return", exact: true }).click();
    const back = page.getByTestId("return-sale");
    await expect(back).toContainText("Pat Lane");
    await expect(back.getByLabel("Name for the credit")).toHaveCount(0);
    await back.getByRole("button", { name: "Issue credit" }).click();
    await expect(inspector).toContainText(/Credit available\s*\$25\.98/);
    await expect(inspector).toContainText("Pat Lane");
    await auditor.assertClean(page);
  } finally {
    await server.stop();
  }
});
