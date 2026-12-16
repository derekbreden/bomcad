import { expect, test } from "@playwright/test";
import { startLiveBomcadServer } from "./helpers/liveServer";

test("a split check can only post for the amount written", async ({ page }, testInfo) => {
  const server = await startLiveBomcadServer({ ownerDisplayName: "Farm office" });
  try {
    await server.apiFetch("/tenants/seed-sample", {
      method: "POST", body: { sample: "ag_farm", slug: "orchard" },
    });
    await page.context().addCookies([{
      name: server.sessionCookieName, value: server.sessionCookieValue,
      url: server.url, httpOnly: true, sameSite: "Lax",
    }]);
    await page.goto(`${server.url}/#tenants/orchard/books/banking`);
    await page.getByTestId("checkbook-write-check-btn").click();
    const drawer = page.getByTestId("checkbook-write-check-drawer");
    await drawer.getByLabel(/Pay to the order of/i).fill("Orchard Community Bank");
    await drawer.getByLabel("Amount", { exact: true }).fill("1,320.00");
    await drawer.getByTestId("checkbook-check-add-split-btn").click();
    const assign = async (line: number, account: string, amount: string) => {
      const input = drawer.getByTestId("checkbook-check-account-" + line);
      await input.fill(account);
      await input.press("Enter");
      await drawer.locator("#cb-chk-line-amt-" + line).fill(amount);
    };
    await assign(0, "2520", "1000");
    await assign(1, "6215", "32");
    const save = drawer.getByTestId("checkbook-write-check-submit");
    const print = drawer.getByTestId("checkbook-write-check-print-btn");
    const total = drawer.getByTestId("checkbook-check-net-total");
    await expect(total).toHaveText("$288.00 left to assign");
    await expect(save).toBeDisabled();
    await expect(print).toBeDisabled();
    await page.screenshot({ path: testInfo.outputPath("unassigned.png") });
    await drawer.locator("#cb-chk-line-amt-1").fill("320");
    await expect(total).toHaveText("Categories match");
    await expect(print).toBeEnabled();
    await page.screenshot({ path: testInfo.outputPath("balanced.png") });
    const [posted] = await Promise.all([
      page.waitForResponse(r => r.url().endsWith("/books/op/books.checks.write")),
      save.click(),
    ]);
    expect(posted.ok()).toBeTruthy();
    expect(posted.request().postDataJSON().lines).toEqual([
      expect.objectContaining({ account_code: "2520", amount: "1000.00" }),
      expect.objectContaining({ account_code: "6215", amount: "320.00" }),
    ]);
    await expect(drawer).not.toBeVisible();
    await expect(page.getByText("Orchard Community Bank").first()).toBeVisible();
  } finally {
    await server.stop();
  }
});

test("a cleared handwritten check stays out of the print queue and a partial batch only confirms the chosen check", async ({ page }) => {
  const server = await startLiveBomcadServer({ ownerDisplayName: "Flower shop" });
  try {
    const company = "SHOP";
    await server.createTenant({ slug: "meadow", legal_name: "Meadow Floral", company_code: company, business_profile: "smb_general" });
    const op = <T>(verb: string, body = {}) => server.apiFetch<T>("/tenants/meadow/books/op/books." + verb, {
      method: "POST", body: { company, ...body },
    });
    const records = () => op<{ check_id: string; journal_entry_id: string; printed_at?: string }[]>("checks.list");
    await op("opening.record", {
      entry_id: "OPEN", date: "2026-01-01", memo: "Opening balance",
      lines: [{ account: "1100", amount: "2000" }, { account: "3000", amount: "2000" }],
    });
    const bank = "#meadow/books/banking";
    const id = (name: string) => page.getByTestId(name);
    const row = (payee: string) => page.getByRole("row").filter({ hasText: payee });
    await server.authenticatePage(page, bank);
    await id("tab-checkbook-register").click();
    await id("quick-entry-date").fill("2026-12-04");
    await id("quick-entry-ref").fill("102");
    await id("quick-entry-payee").fill("Fair Oaks Greenhouse");
    await id("quick-entry-category").selectOption("6320");
    await id("quick-entry-payment").fill("75.00");
    await expect(page.getByLabel("How to record the payment")).toHaveValue("handwritten");
    await id("quick-entry-submit-btn").click();
    await expect(row("Fair Oaks Greenhouse")).toBeVisible();
    const [hand] = await records();
    await op("reconcile.paper_complete", {
      account_code: "1100", statement_date: "2026-12-06", ending_balance: "1925.00",
      opening_balance: "2000", cleared_entry_ids: [hand.journal_entry_id],
    });
    await op("accounts.create", { code: "1137", name: "Market", account_type: "asset", role: "bank" });
    const queue = (bank_account_code: string, check_number: string, payee_name: string) => op("checks.write", {
      issue_method: "queued", bank_account_code, check_number, payee_name, date: "2026-12-10",
      lines: [{ account_code: "6320", amount: "14.50" }],
    });
    await queue("1100", "103", "Willow Creek Paper");
    await queue("1100", "104", "Petal and Pine");
    await queue("1137", "104", "Market Sundries");

    await server.authenticatePage(page, "#meadow/books/bills");
    await id("tab-checks").click();
    const cleared = row("Fair Oaks Greenhouse");
    await expect(cleared).toContainText("Cleared");
    await expect(cleared).toContainText("Handwritten");
    await expect(cleared).not.toContainText("Printed");
    await expect(cleared.getByRole("button")).toHaveText("Copy PDF");
    const [batch] = await Promise.all([
      page.waitForRequest(req => req.url().endsWith("/docs/checks/batch")),
      id("money-out-batch-print-btn").click(),
    ]);
    expect(batch.postDataJSON().check_ids).toEqual(["CHK-1100-103", "CHK-1100-104"]);
    const review = id("check-print-confirm");
    await expect(review).toBeVisible();
    expect((await records()).filter(c => c.printed_at)).toEqual([]);
    await page.setViewportSize({ width: 390, height: 844 });
    await review.getByRole("checkbox", { name: /Petal and Pine/ }).uncheck();
    await review.getByRole("button", { name: "Confirm printed" }).click();
    await expect(review).toBeHidden();
    expect((await records()).filter(c => c.printed_at).map(c => c.check_id)).toEqual(["CHK-1100-103"]);

    await page.goto(server.url + "/" + bank);
    await id("tab-checks-batch-print").click();
    await expect(row("Willow Creek Paper")).toContainText("Printed");
    await expect(row("Petal and Pine")).toContainText("Queued to print");
    await expect(row("Market Sundries")).toHaveCount(0);
    const print = row("Petal and Pine").getByRole("button", { name: "Print PDF" });
    await row("Petal and Pine").scrollIntoViewIfNeeded();
    await expect(print).toBeInViewport();
    await id("banking-account-select").selectOption("1137");
    await expect(row("Market Sundries")).toContainText("Queued to print");
    await expect(row("Petal and Pine")).toHaveCount(0);
  } finally {
    await server.stop();
  }
});
