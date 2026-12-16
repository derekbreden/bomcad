import { expect, test } from "@playwright/test";
import { startLiveBomcadServer, attachLiveAuditor } from "./helpers/liveServer";
import { todayIsoDate } from "../src/lib/format";

test("two planters share one payment and a return restores just the second item", async ({ page }, info) => {
  const server = await startLiveBomcadServer();
  try {
    const audit = attachLiveAuditor(page);
    const tenant = "birch-garden";
    const company = "US01";
    const base = "/tenants/" + tenant;
    const post = (path: string, body: object) => server.apiFetch(base + path, { method: "POST", body });
    await server.createTenant({ slug: tenant, company_code: company, business_profile: "smb_general", legal_name: "Birch Garden Center" });
    for (const [id, name, price] of [["POT-6", "Small blue planter", "26"], ["POT-10", "Large blue planter", "40"]]) {
      await post("/master/items", {
        id, name, company, sku: id, base_unit: "ea", kind: "purchased", standard_unit_cost_6dp: "11", default_sell_price: price,
      });
      await post("/ledger/movements", {
        movement_type: "561", company, plant: "US01-01", part_id: id, storage_location: "Bench 5", unit: "ea",
        qty: id === "POT-10" ? "2" : "1", expected_on_hand: "0", expected_reserved: "0", unit_cost: "11",
        posting_date: todayIsoDate(), reference: "OPENING", reason: "Counted today",
      });
    }
    const capture = async (name: string) => {
      await expect.poll(() => page.evaluate(() => document.documentElement.scrollWidth - innerWidth)).toBe(0);
      await page.screenshot({ path: info.outputPath(name + ".png") });
    };
    await server.authenticatePage(page, "#" + tenant + "/operations/inventory");
    await page.setViewportSize({ width: 390, height: 844 });
    await page.getByTestId("shelf-sell-POT-10").click();
    const form = page.getByRole("dialog", { name: "Counter sale" });
    await form.getByLabel("Sales tax (%)").fill("7.5");
    await form.getByRole("button", { name: "Save till rate" }).click();
    await form.getByLabel("Payment method").selectOption("card");
    await form.getByRole("button", { name: "Add another item" }).click();
    await form.getByLabel("Add another item").fill("blue 6");
    await form.getByRole("button", { name: /Small blue planter/ }).click();
    await expect(form).toContainText(/Sales tax \$4\.95\s*Total \$70\.95/);
    await capture("basket");
    const [sale] = await Promise.all([
      page.waitForResponse(r => r.url().endsWith("books.counter.sale")),
      form.getByRole("button", { name: "Record card payment" }).click(),
    ]);
    expect(sale.ok(), await sale.text()).toBeTruthy();
    const request = sale.request().postDataJSON();
    expect(request.lines.map((l: { part_id: string }) => l.part_id)).toEqual(["POT-10", "POT-6"]);
    const paid = page.getByRole("dialog", { name: "Paid receipt" });
    await expect(paid).toContainText(/Paid by card\s*\$70\.95/);
    await expect(paid).toContainText("Small blue planter");
    await capture("paid");
    for (const [label, file] of [["Receipt PDF", "sale"], ["Gift receipt PDF", "gift"]]) {
      const [pdf] = await Promise.all([page.waitForEvent("download"), paid.getByRole("button", { name: label, exact: true }).click()]);
      await pdf.saveAs(info.outputPath(file + ".pdf"));
    }
    await paid.getByRole("button", { name: "Open in Books" }).click();
    const record = page.getByTestId("properties-inspector");
    await expect(record).toContainText("Small blue planter");
    await page.reload();
    await expect(record).toContainText("Large blue planter");
    await capture("reopened");
    await page.getByRole("button", { name: "Close Properties Inspector" }).click();
    await page.getByRole("button", { name: "Sell from the shelf" }).click();
    const suffix = request.receipt_id.slice(-4);
    await page.getByTestId("shelf-search-input").fill(suffix);
    await page.getByRole("button", { name: /Find .* in receipts/ }).click();
    await expect(page.getByPlaceholder("Search by number, customer or item…")).toHaveValue(suffix);
    const original = page.getByRole("row").filter({ hasText: request.receipt_id });
    await capture("found");
    await original.getByRole("button", { name: "Return", exact: true }).click();
    const back = page.getByTestId("return-sale");
    await expect(back.getByRole("button", { name: "Issue credit" })).toHaveCount(0);
    await capture("items");
    await back.getByRole("button", { name: /Small blue planter/ }).click();
    await back.getByLabel("Name for the credit").fill("Hannah Bell");
    await expect(back).toContainText("Store credit$27.95");
    await capture("return");
    const [credit] = await Promise.all([
      page.waitForResponse(r => r.url().endsWith("books.invoices.credit")),
      back.getByRole("button", { name: "Issue credit" }).click(),
    ]);
    expect(credit.ok(), await credit.text()).toBeTruthy();
    expect(credit.request().postDataJSON()).toMatchObject({
      source_receipt_id: request.receipt_id, source_receipt_line: 2, amount: "26.00", tax_amount: "1.95",
      rma_restock: {part_id: "POT-6", quantity: "1"},
    });
    await expect(record).toContainText(/Credit available\s*\$27\.95/);
    await capture("credit");
    await page.getByRole("button", { name: "Close Properties Inspector" }).click();
    await page.getByRole("button", { name: "Counter totals" }).click();
    const till = page.getByTestId("counter-totals");
    await expect(till).toContainText(/Card payments\s*\$70\.95/);
    await expect(till).toContainText(/Store credit issued\s*\$27\.95/);
    await expect(till).toContainText(/Net sales before tax\s*\$40\.00/);
    await expect(till).toContainText(/Tax after returns\s*\$3\.00/);
    await capture("register");
    for (const [part, count] of [["POT-6", 1], ["POT-10", 1]] as const) {
      const { positions } = await server.apiFetch<{ positions: { on_hand: string }[] }>(
        base + "/ledger/stock?company=US01&part_id=" + part,
      );
      expect(positions.reduce((n, p) => n + Number(p.on_hand), 0)).toBe(count);
    }
    await page.keyboard.press("Escape");
    const memo = credit.request().postDataJSON().credit_id;
    const search = page.getByPlaceholder("Search by number, customer or item…");
    await search.fill(memo);
    const openCredit = async () => {
      await page.getByText(memo, { exact: true }).click();
      await record.getByRole("button", { name: "Choose a replacement" }).click();
    };
    await openCredit();
    const picker = page.getByRole("dialog", { name: "Choose a replacement" });
    await expect(picker).toContainText("Hannah Bell");
    await picker.getByRole("button", { name: "Back to shelf" }).click();
    await page.getByTestId("shelf-sell-POT-10").click();
    await expect(form.getByLabel("Payment method")).toHaveValue("cash");
    await page.keyboard.press("Escape");
    await page.getByRole("button", { name: "Receipts & returns" }).click();
    await openCredit();
    await picker.getByLabel("Find a replacement").fill("blue");
    await capture("replacement");
    await picker.getByRole("button", { name: /Large blue planter/ }).click();
    await expect(form.getByLabel("Payment method")).toHaveValue("credit");
    await expect(form.getByLabel("Sales tax (%)")).toHaveValue("7.5");
    await expect(form).toContainText("Hannah Bell");
    await expect(form.getByRole("button", { name: /Hold for pickup|Create sales order/ })).toHaveCount(0);
    await expect(form).toContainText(/Balance due\s*\$15\.05/);
    await form.getByLabel("Pay balance by").selectOption("cash");
    await form.getByLabel("Cash received").fill("20");
    await capture("apply");
    const [replacement] = await Promise.all([
      page.waitForResponse(r => r.url().endsWith("books.counter.sale")),
      form.getByRole("button", { name: "Record $15.05 cash" }).click(),
    ]);
    expect(replacement.ok(), await replacement.text()).toBeTruthy();
    expect(replacement.request().postDataJSON()).toMatchObject({
      amount_paid: "43.00", payment: "cash", cash_tendered: "20.00", credit: { credit_id: memo, amount: "27.95" },
    });
    await expect(paid).toContainText(/Change due\s*\$4\.95/);
    await capture("change");
    await paid.getByRole("button", { name: "Done" }).click();
    await page.getByRole("button", { name: "Receipts & returns" }).click();
    await expect(page.getByRole("row").filter({ hasText: memo })).toContainText(/Credit left\s*\$0\.00/);
    await capture("exchanged");
    await page.getByRole("button", { name: "Counter totals" }).click();
    await expect(till).toContainText(/Cash received\s*\$15\.05/);
    await expect(till).toContainText(/Store credit used\s*\$27\.95/);
    await capture("count");
    await audit.assertClean(page);
  } finally {
    await server.stop();
  }
});
