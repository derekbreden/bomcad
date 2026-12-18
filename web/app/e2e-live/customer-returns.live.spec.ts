import { expect, test } from "@playwright/test";
import { attachLiveAuditor, startLiveBomcadServer } from "./helpers/liveServer";
import { todayIsoDate } from "../src/lib/format";

test("a counter return and a return that waits for its goods reach the same records in Sales and Money In", async ({ page }, info) => {
  const server = await startLiveBomcadServer({ ownerDisplayName: "Jo" });
  try {
    const audit = attachLiveAuditor(page);
    const tenant = "spoke-chain", company = "US01", plant = "US01-01", date = todayIsoDate();
    const base = "/tenants/" + tenant;
    await server.createTenant({ slug: tenant, company_code: company, business_profile: "smb_general", legal_name: "Spoke & Chain Cycles" });
    const post = (path: string, body: Record<string, unknown>) => server.apiFetch(base + path, { method: "POST", body });
    await post("/master/customers", { id: "CUST-LEE-BELL", company, code: "CUST-LEE-BELL", name: "Lee Bell", payment_terms_days: 30 });
    for (const [id, name, price, cost] of [["LIGHT", "Rear light", "24.00", "13.50"], ["PUMP", "Floor pump", "45.00", "22.00"]]) {
      await post("/master/items", {
        id, company, sku: id, name, base_unit: "ea", kind: "purchased", standard_unit_cost_6dp: cost, default_sell_price: price,
      });
      await post("/ledger/movements", {
        movement_type: "561", company, plant, part_id: id, storage_location: "Wall", unit: "ea", qty: "4",
        expected_on_hand: "0", expected_reserved: "0", unit_cost: cost, posting_date: date, reference: "OPEN", reason: "Opening stock",
      });
    }
    await post("/books/op/books.counter.sale", {
      company, date, confirmed: true, receipt_id: "RCPT-7", currency: "USD", plant, part_id: "LIGHT", storage_location: "Wall",
      quantity: "1", unit_price: "24", tax_rate: "0", amount_paid: "24", payment: "card",
    });
    await post("/books/op/books.invoices.create", {
      invoice_id: "INV-20", customer_id: "CUST-LEE-BELL", customer_name: "Lee Bell", date, confirmed: true,
      lines: [{ part_id: "PUMP", description: "Floor pump", quantity: "2", unit_price: "45.00" }],
    });
    const onHand = async (part: string) => (await server.apiFetch<{ positions: { on_hand: string; bucket: unknown }[] }>(
      `${base}/ledger/stock?company=${company}&part_id=${part}`,
    )).positions.reduce((sum, p) => sum + Number(p.on_hand), 0);

    // Lee brings the light back to the counter: Jo takes the return in Money In, no RMA.
    await server.authenticatePage(page, `#${tenant}/books/money-in`);
    const main = page.getByRole("main");
    const receipt = main.getByRole("row").filter({ hasText: "RCPT-7" });
    await receipt.getByRole("button", { name: "Return", exact: true }).click();
    const back = page.getByTestId("return-sale");
    await back.getByLabel("Name for the credit").fill("Lee Bell");
    await page.screenshot({ path: info.outputPath("counter-return.png") });
    const [counter] = await Promise.all([
      page.waitForResponse(r => r.url().endsWith("books.invoices.credit")),
      back.getByRole("button", { name: /Issue credit/ }).click(),
    ]);
    expect(counter.ok(), await counter.text()).toBeTruthy();
    const storeCredit: string = counter.request().postDataJSON().credit_id;
    expect(await onHand("LIGHT")).toBe(4);
    await page.getByRole("button", { name: "Close Properties Inspector" }).click();

    // Lee also sends back the two pumps: Sales authorizes the return before they arrive.
    await page.goto(`${server.url}/#${tenant}/operations/sales/customers/CUST-LEE-BELL`);
    await page.getByTestId("crm-tab-rmas").click();
    const returns = page.getByTestId("crm-rmas-panel");
    await expect(returns.getByTestId("return-row-" + storeCredit)).toContainText("$24.00");
    await returns.getByRole("button", { name: "Authorize return" }).click();
    const authorize = page.getByTestId("authorize-return");
    await authorize.getByLabel("Item", { exact: true }).selectOption("PUMP");
    await authorize.getByLabel("Quantity", { exact: true }).fill("2");
    await expect(authorize.getByLabel("Credit per item")).toHaveValue("45.00");
    await authorize.getByLabel("When it arrives").selectOption("fg");
    await authorize.getByLabel("Reason").fill("Gauge cracked in shipping");
    await authorize.getByRole("button", { name: "Authorize return" }).click();
    const rma = returns.getByRole("row").filter({ hasText: "RMA-" });
    await expect(rma).toContainText("Waiting for goods");
    const id = (await rma.locator("td").first().innerText()).split("\n")[0].trim();

    // One pump arrives first and goes back on the shelf at its cost.
    await rma.getByRole("button", { name: "Receive" }).click();
    const receive = page.getByTestId("receive-return");
    await expect(receive.getByLabel("Cost per item")).toHaveValue("22");
    await expect(receive).toContainText("US01-01 · Wall");
    await receive.getByLabel("Quantity received").fill("1");
    await page.screenshot({ path: info.outputPath("receive-part.png") });
    await receive.getByRole("button", { name: "Receive" }).click();
    await expect(rma).toContainText("1 of 2 received");
    expect(await onHand("PUMP")).toBe(5);

    // The second one is broken: it is written off, not shelved.
    await rma.getByRole("button", { name: "Receive" }).click();
    await receive.getByLabel("Where does it go?").selectOption("scrap");
    await receive.getByRole("button", { name: "Receive" }).click();
    await expect(rma).toContainText("Received");
    expect(await onHand("PUMP")).toBe(5);

    // The credit goes through Books, against the open invoice, and shelves nothing again.
    await rma.getByRole("button", { name: "Credit", exact: true }).click();
    const credit = page.getByTestId("credit-memo-rma-drawer");
    await expect(credit).toContainText("Credit return " + id);
    await expect(credit).toContainText("Returned · 1 × Floor pump back on the shelf · 1 × Floor pump scrapped");
    await expect(credit.locator("#cm-amt")).toHaveValue("90.00");
    await credit.locator("#cm-action").selectOption("apply");
    await credit.locator("#cm-apply-inv").click();
    await page.getByRole("option", { name: /INV-20/ }).click();
    await expect(credit).toContainText("Balance after credit · $0.00");
    await page.screenshot({ path: info.outputPath("credit-return.png") });
    const [credited] = await Promise.all([
      page.waitForResponse(r => r.url().endsWith("/credit")),
      credit.getByRole("button", { name: /Issue and apply credit/ }).click(),
    ]);
    expect(credited.ok(), await credited.text()).toBeTruthy();
    const creditId: string = credited.request().postDataJSON().credit_id;
    await expect(rma).toContainText("Credited on " + creditId);
    await expect(rma).toContainText("Applied");
    expect(await onHand("PUMP")).toBe(5);
    await page.screenshot({ path: info.outputPath("customer-returns.png") });
    await page.setViewportSize({ width: 390, height: 844 });
    await expect.poll(() => page.evaluate(() => document.documentElement.scrollWidth)).toBe(390);
    await returns.scrollIntoViewIfNeeded();
    await page.screenshot({ path: info.outputPath("customer-returns-phone.png") });
    await page.setViewportSize({ width: 1440, height: 900 });

    // Money In shows both credits with the same numbers, the second one naming its return.
    await page.goto(`${server.url}/#${tenant}/books/money-in`);
    const pumps = main.getByRole("row").filter({ hasText: creditId });
    await expect(pumps).toContainText("$90.00");
    await expect(main.getByRole("row").filter({ hasText: storeCredit })).toContainText("$24.00");
    await pumps.click();
    const inspector = page.getByTestId("properties-inspector");
    await expect(inspector).toContainText(id);
    await expect(inspector).toContainText("Applied");
    await page.screenshot({ path: info.outputPath("money-in.png") });
    await page.evaluate(() => localStorage.removeItem("bomcad.theme"));
    await page.emulateMedia({ colorScheme: "dark" });
    await page.goto("about:blank");
    await page.goto(`${server.url}/#${tenant}/operations/sales/customers/CUST-LEE-BELL`);
    await page.getByTestId("crm-tab-rmas").click();
    await expect(returns.getByTestId("return-row-" + id)).toContainText("Credited on " + creditId);
    await page.screenshot({ path: info.outputPath("customer-returns-dark.png") });
    await audit.assertClean(page);
  } finally {
    await server.stop();
  }
});
