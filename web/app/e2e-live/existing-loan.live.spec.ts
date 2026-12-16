import { writeFile } from "node:fs/promises";
import { expect, test, type Page } from "@playwright/test";
import { startLiveBomcadServer, type LiveBomcadServer } from "./helpers/liveServer";

async function registerNote(server: LiveBomcadServer, page: Page) {
  const lender = "Nelson Creek Community Bank";
  const op = <T = unknown>(name: string, body: Record<string, unknown> = {}) =>
    server.apiFetch<T>(`/tenants/creek/books/op/books.${name}`, {
      method: "POST", body: { company: "FARM", ...body },
    });
  await server.createTenant({
    slug: "creek", company_code: "FARM", legal_name: "Nelson Creek Farm", business_profile: "ag_farm",
  });
  await op("opening.record", {
    entry_id: "OPEN", date: "2026-01-01",
    lines: [{ account: "1100", amount: "8000" }, { account: "2520", amount: "8000" }],
  });
  const check = await op<{ journal_entry_id: string }>("checks.write", {
    date: "2026-12-04", check_number: "341", bank_account_code: "1100", payee_name: lender,
    memo: "Combine note", lines: [
      { account_code: "2520", amount: "1000" }, { account_code: "6215", amount: "320" },
    ],
  });
  await op("reconcile.paper_complete", {
    account_code: "1100", statement_date: "2026-12-11",
    opening_balance: "8000", ending_balance: "6680", cleared_entry_ids: [check.journal_entry_id],
  });
  const bankHistory = () => op("reconcile.paper_history", { account_code: "1100" });
  const before = await bankHistory();
  await server.authenticatePage(page, "#tenants/creek/books/assets-tax");
  const loans = page.getByTestId("assets-tab-loans");
  const button = (name: string) => page.getByRole("button", { name, exact: true });
  await loans.click();
  await button("Add loan").click();
  await page.locator("#ln-lender").fill(lender);
  await page.locator("#ln-principal").fill("8000");
  await page.locator("#ln-apr").fill("4");
  await page.locator("#ln-freq").selectOption("annual");
  await page.locator("#ln-orig").fill("2025-12-04");
  await page.locator("#ln-mat").fill("2033-12-04");
  await page.locator("#ln-gl").selectOption("2520");
  await page.locator("#ln-notes").fill("Combine");
  await expect(page.locator("#ln-proc")).toHaveValue("");
  await page.getByTestId("submit-register-loan-btn").click();
  await expect(page.getByTestId("register-loan-drawer")).toBeHidden();
  return { bankHistory, before, loans, button };
}

test("An existing loan can use a cleared check exactly once without posting another payment", async ({ page }, info) => {
  const server = await startLiveBomcadServer();
  try {
    const { bankHistory, before, loans, button } = await registerNote(server, page);
    const exportBooks = async (filename: string) => {
      const response = await page.request.get(server.url + "/api/tenants/creek/exports/accountant/download", {
        params: { company: "FARM", from: "2026-01-01", to: "2026-12-31", profile: "ag_farm", extended: true },
      });
      expect(response.ok()).toBeTruthy();
      expect(response.headers()["content-type"]).toContain("application/zip");
      await writeFile(info.outputPath(filename), await response.body());
    };
    const writes: string[] = [];
    page.on("request", (request) => {
      const verb = request.url().split("/books/op/books.loans.")[1];
      if (verb && ["link_payments", "payment", "draw"].includes(verb)) writes.push(verb);
    });
    await button("Review check 341").click();
    const review = page.getByTestId("loan-activity-drawer");
    await expect(review).toContainText("$1,188.22 yearly");
    await expect(review).toContainText("Cleared Dec 11, 2026");
    const choice = review.getByRole("checkbox", { name: /Check 341/ });
    await expect(choice).not.toBeChecked();
    await expect(button("Link selected payments")).toBeDisabled();
    await choice.check();
    await page.setViewportSize({ width: 390, height: 844 });
    await expect(review).toContainText("$7,000.00");
    await expect(review).toContainText("$1,000.00");
    await expect(review).toContainText("$320.00");
    expect(await review.evaluate((el) => el.scrollWidth <= el.clientWidth)).toBe(true);
    await page.screenshot({ path: info.outputPath("review.png") });
    await exportBooks("unlinked.zip");
    await button("Link check 341").click();
    await expect(review).toBeHidden();
    expect(writes).toEqual(["link_payments"]);
    expect(await bankHistory()).toEqual(before);

    await page.setViewportSize({ width: 1440, height: 900 });
    await page.reload();
    await loans.click();
    await page.getByTestId(/^loan-history-btn-/).click();
    const history = page.getByTestId(/^loan-history-panel-/);
    await expect(history).toContainText("Check 341 · 1100 · Cleared Dec 11, 2026");
    await expect(history).toContainText("$7,000.00");
    await expect(button("Review check 341")).toHaveCount(0);
    await history.screenshot({ path: info.outputPath("linked.png") });
    await exportBooks("linked.zip");
    await button("Record payment").click();
    await expect(page.locator("#la-total-pmt")).toHaveValue("1188.22");
    await page.locator("#la-princ").fill("1000");
    await page.locator("#la-int").fill("320");
    await expect(button("Post payment of $1,188.22")).toBeDisabled();
    await page.getByRole("tab", { name: "Original schedule" }).click();
    const first = review.getByRole("row").filter({ hasText: "Dec 4, 2026" });
    await expect(first).toContainText("$1,188.22");
  } finally {
    await server.stop();
  }
});

test("prepare the farm package with an open check and link it without leaving reports", async ({ page }, info) => {
  const server = await startLiveBomcadServer();
  try {
    const { bankHistory, before, button } = await registerNote(server, page);
    await page.goto(server.url + "/?tenant=creek#books/reports");
    await page.getByRole("group", { name: "Tax year" }).getByRole("button", { name: "2026" }).click();
    await button("Download CPA package").click();
    const review = page.getByTestId("cpa-loan-review");
    await expect(review).toContainText("Check 341");
    await expect(review).toContainText("$1,000.00 principal");
    await expect(review).toContainText("$320.00 interest");
    const download = async (action: string, name: string) => {
      const [file] = await Promise.all([page.waitForEvent("download"), button(action).click()]);
      await file.saveAs(info.outputPath(name));
      await expect(review).toBeHidden();
    };
    await page.setViewportSize({ width: 390, height: 844 });
    await page.screenshot({ path: info.outputPath("package.png") });
    await download("Download with review notes", "pending.zip");
    await button("Download CPA package").click();
    await button("Review check 341").click();
    const choice = page.getByRole("checkbox", { name: /Check 341/ });
    await expect(choice).not.toBeChecked();
    await choice.check();
    await expect(page.getByRole("tab", { name: "New payment" })).toHaveCount(0);
    await expect(page.getByTestId("loan-activity-drawer")).toContainText("$7,000.00");
    await page.screenshot({ path: info.outputPath("principal.png") });
    await button("Link check 341").click();
    await expect(review).toContainText("included in the loan schedule");
    await download("Download package", "ready.zip");
    await download("Download CPA package", "repeat.zip");
    expect(await bankHistory()).toEqual(before);
    await expect(page).toHaveURL(/#books\/reports/);
  } finally {
    await server.stop();
  }
});
