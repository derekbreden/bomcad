import { expect, test } from "@playwright/test";
import { startLiveBomcadServer, attachLiveAuditor } from "./helpers/liveServer";
import { todayIsoDate } from "../src/lib/format";

test("a gift return restores stock at cost and a credited visit shows no payment", async ({ page }, info) => {
  const server = await startLiveBomcadServer();
  try {
    const auditor = attachLiveAuditor(page);
    const tenant = "cedar-cycles";
    const base = `/tenants/${tenant}`;
    const today = todayIsoDate();
    await server.createTenant({ slug: tenant, company_code: "US01", business_profile: "smb_general", legal_name: "Cedar Street Cycles" });
    const post = (path: string, body: Record<string, unknown>) => server.apiFetch(base + path, { method: "POST", body });
    await post("/master/items", {
      id: "RL25", company: "US01", sku: "RL25", name: "Rear light", base_unit: "ea", kind: "purchased",
      standard_unit_cost_6dp: "12.00", default_sell_price: "25.00",
    });
    await post("/ledger/movements", {
      movement_type: "701", company: "US01", plant: "US01-01", part_id: "RL25", storage_location: "STOCK",
      unit: "ea", qty: "1", expected_on_hand: "0", expected_reserved: "0", unit_cost: "12.00",
      posting_date: today, reference: "COUNT", reason: "One light on the shelf",
    });
    await post("/books/op/books.invoices.create", {
      invoice_id: "INV-38", customer_id: "SMITH", customer_name: "Sam Smith", date: today,
      lines: [{ description: "Bike fitting · " + today, quantity: "1", unit_price: "85.00", is_service: true }],
      confirmed: true,
    });
    await server.authenticatePage(page, `#${tenant}/books/money-in`);
    const main = page.getByRole("main");
    await main.getByRole("button", { name: "More ways to bring money in" }).click();
    await page.getByTestId("credit-memo-btn").click();
    const drawer = page.getByTestId("credit-memo-rma-drawer");
    const inspector = page.getByTestId("properties-inspector");
    const close = page.getByRole("button", { name: "Close Properties Inspector" });
    await expect(drawer.locator("#cm-amt")).toHaveValue("");
    await drawer.locator("#cm-id").fill("CM-747");
    await drawer.locator("#cm-cust-name").fill("Lee Bell");
    await drawer.locator("#cm-amt").fill("25");
    await drawer.locator("#cm-desc").fill("Unopened rear light · Gift receipt 747");
    await drawer.getByLabel("Return an item to inventory").check();
    await drawer.locator("#cm-rma-part").fill("RL25");
    await drawer.locator("#cm-rma-dest").selectOption("fg");
    await expect(drawer.locator("#cm-rma-cost")).toHaveValue("12");
    await expect(drawer).toContainText("US01-01");
    await page.screenshot({ path: info.outputPath("return-form.png") });
    await drawer.locator("#cm-rma-cost").fill("");
    await expect(drawer.getByRole("button", { name: "Issue credit" })).toBeDisabled();
    await drawer.locator("#cm-rma-cost").fill("12");
    await page.setViewportSize({ width: 390, height: 844 });
    await expect.poll(() => page.evaluate(() => document.documentElement.scrollWidth)).toBe(390);
    await drawer.locator("#cm-rma-dest").scrollIntoViewIfNeeded();
    await page.screenshot({ path: info.outputPath("return-phone.png") });
    await page.setViewportSize({ width: 1440, height: 900 });
    const [response] = await Promise.all([
      page.waitForResponse(r => r.url().endsWith("books.invoices.credit")),
      drawer.getByRole("button", { name: "Issue credit" }).click(),
    ]);
    expect(response.ok(), await response.text()).toBeTruthy();
    await expect(inspector).toContainText("Credit available");
    await expect(inspector).toContainText("Unopened rear light · Gift receipt 747");
    await expect(inspector).not.toContainText("Gift receipt 747 · Rear light");
    await expect(inspector).not.toContainText("Balance due");
    await post("/books/op/books.invoices.credit", response.request().postDataJSON());
    const { positions } = await server.apiFetch<{ positions: { on_hand: string; total_value: string; storage_location: string }[] }>(
      base + "/ledger/stock?company=US01&part_id=RL25",
    );
    expect(positions).toHaveLength(1);
    expect(positions[0].storage_location).toBe("STOCK");
    expect(Number(positions[0].on_hand)).toBe(2);
    expect(Number(positions[0].total_value)).toBe(24);
    const memo = main.getByRole("row", { name: /CM-747/ });
    await expect(memo).toContainText("$25.00");
    await expect(memo).not.toContainText("-$25.00");
    await page.screenshot({ path: info.outputPath("available.png") });
    await close.click();
    const [giftPdf] = await Promise.all([
      page.waitForEvent("download"), memo.getByRole("button", { name: "PDF" }).click(),
    ]);
    expect(giftPdf.suggestedFilename()).toBe("credit-memo-CM-747.pdf");
    await giftPdf.saveAs(info.outputPath("gift.pdf"));

    const invoice = main.getByRole("row", { name: /INV-38/ });
    await invoice.getByRole("button", { name: "Actions for invoice INV-38" }).click();
    await page.getByRole("menuitem", { name: "Credit memo or return" }).click();
    await expect(drawer.locator("#cm-amt")).toHaveValue("85.00");
    await expect(drawer.getByLabel("Return an item to inventory")).not.toBeChecked();
    await drawer.locator("#cm-amt").fill("86");
    await expect(drawer.getByRole("button", { name: "Issue and apply credit" })).toBeDisabled();
    await expect(drawer).toContainText("exceeds the invoice balance");
    await drawer.locator("#cm-amt").fill("85");
    await drawer.locator("#cm-id").fill("CM-38");
    await drawer.locator("#cm-desc").fill("Duplicate charge for fitting");
    await drawer.getByRole("button", { name: "Issue and apply credit" }).click();
    await expect(invoice).toContainText("Credited");
    await expect(invoice.getByRole("button", { name: "Record payment", exact: true })).toHaveCount(0);
    await expect(inspector).toContainText("Applied to INV-38");
    await close.click();
    await invoice.getByText("Sam Smith").click();
    await expect(inspector).toContainText("Credit memo CM-38");
    await expect(inspector).toContainText("Bike fitting · " + today);
    await expect(inspector).toContainText(/Payments received\s*\$0\.00/);
    await expect(inspector).toContainText(/Credits applied\s*\$85\.00/);
    await page.screenshot({ path: info.outputPath("credited.png") });
    await close.click();
    const [billPdf] = await Promise.all([
      page.waitForEvent("download"), invoice.getByRole("button", { name: "PDF" }).click(),
    ]);
    await billPdf.saveAs(info.outputPath("credited.pdf"));
    await auditor.assertClean(page);
  } finally {
    await server.stop();
  }
});

test("use a gift credit once, hand over the remainder and keep the invoice out of cash receipts", async ({ page }, info) => {
  const server = await startLiveBomcadServer();
  try {
    const auditor = attachLiveAuditor(page);
    const today = todayIsoDate();
    await server.createTenant({ slug: "willow", legal_name: "Willow Spoke Bikes", business_profile: "smb_general", company_code: "US01" });
    const post = (op: string, body: Record<string, unknown>) => server.apiFetch("/tenants/willow/books/op/books.invoices." + op, {
      method: "POST", body: { date: today, customer_name: "Nell West", confirmed: true, ...body },
    });
    await post("credit", { customer_id: "NELL", credit_id: "CM-747", amount: "24.00", description: "Unopened rear light" });
    for (const [id, customer] of [["INV-215", "NELL"], ["INV-216", "WEST"]]) {
      await post("create", { invoice_id: id, customer_id: customer,
        lines: [{ description: "New tube", quantity: "1", unit_price: "10.00", is_service: true }] });
    }
    await server.authenticatePage(page, "#willow/books/money-in");
    const memo = page.getByRole("row", { name: /CM-747/ });
    const bill = page.getByRole("row", { name: /INV-215/ });
    const use = { name: "Use credit" };
    await expect(memo.getByRole("button", use)).toBeVisible();
    await expect(page.getByRole("row", { name: /INV-216/ }).getByRole("button", use)).toHaveCount(0);
    await bill.getByRole("button", { name: "Record payment", exact: true }).click();
    await page.getByRole("button", { name: "Use Nell West’s available credit" }).click();
    const drawer = page.getByTestId("use-credit");
    await expect(drawer.getByLabel("Credit memo")).toHaveValue("CM-747");
    await drawer.getByRole("button", { name: "Cancel" }).click();
    await bill.getByRole("button", use).click();
    await expect(drawer.getByLabel("Credit to use")).toHaveValue("10.00");
    await drawer.getByRole("button", { name: "Cancel" }).click();
    await memo.getByRole("button", use).click();
    await expect(drawer.getByLabel("Invoice")).toHaveValue("INV-215");
    await drawer.getByLabel("Credit to use").fill("11");
    await expect(drawer.getByRole("button", { name: "Apply credit" })).toBeDisabled();
    await drawer.getByLabel("Credit to use").fill("4.15");
    await expect(drawer).toContainText("$19.85");
    await expect(drawer).toContainText("$5.85");
    await drawer.getByLabel("Credit to use").fill("10");
    await page.setViewportSize({ width: 390, height: 844 });
    await expect(drawer).toContainText("$14.00");
    await expect.poll(() => page.evaluate(() => document.documentElement.scrollWidth)).toBe(390);
    await page.screenshot({ path: info.outputPath("use-credit.png") });
    const [apply] = await Promise.all([
      page.waitForResponse(r => r.url().endsWith("books.invoices.apply_credit")),
      drawer.getByRole("button", { name: "Apply $10.00" }).click(),
    ]);
    expect(apply.ok(), await apply.text()).toBeTruthy();
    await page.setViewportSize({ width: 1440, height: 900 });
    const inspector = page.getByTestId("properties-inspector");
    await expect(inspector).toContainText("Applied to INV-215");
    await expect(inspector).toContainText(/Credit available\s*\$14\.00/);
    await page.screenshot({ path: info.outputPath("remaining.png") });
    const close = page.getByRole("button", { name: "Close Properties Inspector" });
    await close.click();
    await expect(bill).toContainText("Credited");
    await expect(memo.getByRole("button", use)).toHaveCount(0);
    const [slip] = await Promise.all([
      page.waitForEvent("download"), memo.getByRole("button", { name: "PDF" }).click(),
    ]);
    await slip.saveAs(info.outputPath("remaining.pdf"));
    await bill.getByText("Nell West").click();
    await expect(inspector).toContainText("Credit memo CM-747");
    await expect(inspector).toContainText(/Payments received\s*\$0\.00/);
    await expect(inspector).toContainText(/Credits applied\s*\$10\.00/);
    await auditor.assertClean(page);
  } finally {
    await server.stop();
  }
});
