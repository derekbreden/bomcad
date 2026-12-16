import { expect, test } from "@playwright/test";
import { startLiveBomcadServer } from "./helpers/liveServer";

test("payment on receipt stays with a Sales customer in Books and follows the invoice date", async ({ page }, testInfo) => {
  const server = await startLiveBomcadServer({ ownerDisplayName: "Service desk" });
  try {
    await server.apiFetch("/tenants/seed-sample", {
      method: "POST", body: { sample: "enterprise_mfg", slug: "valves" },
    });
    await page.context().addCookies([{
      name: server.sessionCookieName, value: server.sessionCookieValue,
      url: server.url, httpOnly: true, sameSite: "Lax",
    }]);
    const company = server.url + "/#tenants/valves/";
    await page.goto(company + "operations/quotes");
    await page.getByTestId("sales-tab-customers").click();
    await page.getByTestId("customers-add-btn").click();
    await page.getByTestId("customer-editor-name").fill("June Moreno");
    const id = await page.getByTestId("customer-editor-id").inputValue();
    await page.locator("#cust-ed-terms").fill("0");
    await page.getByTestId("customer-editor-save-btn").click();
    const customer = page.getByTestId("customer-360-detail");
    await expect(customer).toContainText("June Moreno");
    await expect(customer).toContainText("Due on receipt");
    const account = customer.getByTestId("customer-360-credit-card");
    await expect(customer).toContainText("Owes us");
    await expect(account).toHaveCount(0);
    await page.screenshot({ path: testInfo.outputPath("terms.png") });
    await page.getByTestId("customer-360-edit-btn").click();
    await expect(page.locator("#cust-ed-terms")).toHaveValue("0");
    await page.getByTestId("customer-editor-credit-limit").fill("500");
    await page.getByTestId("customer-editor-save-btn").click();
    await expect(page.getByTestId("customer-editor-save-btn")).not.toBeVisible();
    await expect(account).toContainText("Purchases on account");
    await expect(account).toContainText("$500.00 limit · $500.00 unused");
    await page.screenshot({ path: testInfo.outputPath("account.png") });
    await page.getByTestId("customer-360-edit-btn").click();
    await page.getByTestId("customer-editor-credit-hold").check();
    await page.getByTestId("customer-editor-save-btn").click();
    await expect(account).toContainText("On credit hold");
    await expect(account).not.toContainText(/unused|No limit/);
    await page.screenshot({ path: testInfo.outputPath("hold.png") });
    await page.getByTestId("customer-360-edit-btn").click();
    await page.getByTestId("customer-editor-credit-hold").uncheck();
    await page.getByTestId("customer-editor-credit-limit").fill("");
    await page.getByTestId("customer-editor-save-btn").click();
    await expect(account).toHaveCount(0);
    await page.goto(company + "books/money-in?tab=customers");
    const edit = page.getByTestId("contacts-edit-customers-" + id);
    await expect(edit.locator("xpath=ancestor::tr")).toContainText("Due on receipt");
    await edit.click();
    await expect(page.locator("#ct-terms-customers")).toHaveValue("0");
    await page.getByTestId("contacts-save-btn-customers").click();
    await expect(page.getByTestId("contacts-save-btn-customers")).not.toBeVisible();
    await page.goto(company + "books/money-in?tab=invoices");
    await page.getByTestId("new-invoice-btn").click();
    await page.getByTestId("invoice-customer-picker").locator("select").selectOption(id);
    const billed = page.locator("#inv-date");
    const due = page.locator("#inv-due");
    await expect(due).toHaveValue(await billed.inputValue());
    await billed.fill("2027-01-02");
    await expect(due).toHaveValue("2027-01-02");
    await page.screenshot({ path: testInfo.outputPath("invoice.png") });
    await due.fill("2027-01-10");
    await billed.fill("2027-01-03");
    await expect(due).toHaveValue("2027-01-10");
  } finally {
    await server.stop();
  }
});
