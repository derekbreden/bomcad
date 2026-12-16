import { expect, test } from "@playwright/test";
import { attachLiveAuditor, startLiveBomcadServer } from "./helpers/liveServer";

test("review farm transactions, follow the check into the register and recognize the same file", async ({ page }, info) => {
  const server = await startLiveBomcadServer({ webDir: process.env.BOMCAD_TEST_WEB, ownerDisplayName: "Jerry Brown" });
  try {
    await server.createTenant({
      slug: "west", legal_name: "West Farm", company_code: "US01", business_profile: "ag_farm",
    });
    await server.createTenant({
      slug: "field", legal_name: "Bent Creek Farm", company_code: "US01", business_profile: "ag_farm",
    });
    const auditor = attachLiveAuditor(page);
    const file = {
      name: "old-farm.csv",
      mimeType: "text/csv",
      buffer: Buffer.from([
        "Date,Check Number,Payee,Account,Description,Amount,Enterprise,Bushels",
        "11/13/2025,211,West Branch Co-op,6190,Field diesel,-225.75,corn-2025,",
        "11/21/2025,DEP003,Bent Creek Elevator,4120,Grain sale,1200.00,corn-2025,300",
      ].join("\n")),
    };
    const chooseFile = async () => {
      await page.getByTestId("books-overview-qb-import-btn").click();
      await page.getByTestId("books-pcmars-file-input").setInputFiles(file);
    };
    await server.authenticatePage(page, "#field/books/overview");
    await expect(page.getByRole("combobox", { name: "Company scope selector" })).toHaveValue("field");
    await expect(page.getByRole("heading", { name: "Books overview" })).toBeVisible();
    await chooseFile();
    const summary = page.getByTestId("books-qb-dry-run-summary");
    const rows = summary.getByRole("table", { name: "PcMars transactions" }).locator("tbody tr");
    await expect(summary.getByRole("heading")).toHaveText("Ready to import old-farm.csv");
    await expect(summary.getByText("Transactions in file").locator("+ dd")).toHaveText("2");
    await expect(summary.getByText("Accounts matched").locator("+ dd")).toHaveText("3");
    await expect(rows).toHaveCount(2);
    const check = rows.filter({ hasText: "211" });
    const deposit = rows.filter({ hasText: "DEP003" });
    await expect(check).toContainText("West Branch Co-op");
    await expect(check).toContainText("Field diesel");
    await expect(deposit).toContainText("Bent Creek Elevator");
    await expect(deposit).toContainText("300 bu");
    await expect(summary.getByText("$1,425.75")).toHaveCount(2);
    await expect(summary.getByText("Net change to post").locator("+ dd")).toHaveText("+$974.25");
    await page.screenshot({ path: info.outputPath("preview.png") });
    await expect(check).toContainText("−$225.75");
    await expect(deposit).toContainText("+$1,200.00");
    const desktop = page.viewportSize()!;
    await page.setViewportSize({ width: 390, height: 844 });
    await rows.last().scrollIntoViewIfNeeded();
    await page.screenshot({ path: info.outputPath("phone.png") });
    expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBeLessThanOrEqual(390);
    await page.setViewportSize(desktop);
    await page.getByTestId("books-qb-commit-btn").click();
    await expect(summary.getByRole("heading")).toHaveText("Imported old-farm.csv");
    await expect(summary.getByText("Transactions posted").locator("+ dd")).toHaveText("2");
    await page.screenshot({ path: info.outputPath("posted.png") });
    await page.getByRole("button", { name: "Open the checkbook" }).click();
    const register = page.getByTestId("checkbook-register-table").locator("tr.register-entry");
    await expect(register).toHaveCount(2);
    const payment = register.filter({ hasText: "West Branch Co-op" });
    await expect(payment.locator(".register-ref")).toHaveText("211");
    const receipt = register.filter({ hasText: "Bent Creek Elevator" });
    await expect(receipt.locator(".register-ref")).toHaveText("DEP003");
    await expect(receipt).toContainText("$974.25");
    await page.screenshot({ path: info.outputPath("register.png") });
    await payment.click();
    await expect(page.getByTestId("properties-inspector")).toContainText("211");
    await page.screenshot({ path: info.outputPath("check.png") });
    await page.keyboard.press("Escape");
    await page.getByTestId("sidebar-books.overview").click();
    await page.getByTestId("books-overview-more-btn").click();
    await chooseFile();
    await expect(summary.getByRole("heading")).toContainText("old-farm.csv is already in your books");
    await expect(summary.getByText("Already posted")).toHaveCount(2);
    await expect(page.getByTestId("books-qb-commit-btn")).toHaveCount(0);
    await page.screenshot({ path: info.outputPath("repeat.png") });
    await page.getByRole("button", { name: "See 2025 Schedule F" }).click();
    await expect(page.getByText("$974.25", { exact: true }).first()).toBeVisible();
    await page.screenshot({ path: info.outputPath("schedule-f.png") });
    await auditor.assertClean(page);
  } finally {
    await server.stop();
  }
});

test("the QuickBooks review in Books and Integrations agrees with the journals posted", async ({ page }, info) => {
  const server = await startLiveBomcadServer({ webDir: process.env.BOMCAD_TEST_WEB, ownerDisplayName: "Lee Hill" });
  try {
    await server.createTenant({
      slug: "oak-farm", legal_name: "Oak Farm", company_code: "US01", business_profile: "ag_farm",
    });
    const auditor = attachLiveAuditor(page);
    const file = {
      name: "General Ledger.csv",
      mimeType: "text/csv",
      buffer: Buffer.from([
        "Date,Num,Account,Memo,Debit,Credit",
        "04/12/2026,101,1100,Grain sale,5000.00,",
        "04/12/2026,101,4120,Grain sale,,5000.00",
      ].join("\n")),
    };
    await server.authenticatePage(page, "#oak-farm/books/overview");
    await page.getByTestId("books-overview-qb-import-btn").click();
    await page.getByTestId("books-import-tab-qb").click();
    await page.getByTestId("books-qb-file-input").setInputFiles(file);
    const summary = page.getByTestId("books-qb-dry-run-summary");
    await expect(summary.getByText("Transactions in file").locator("+ dd")).toHaveText("1");
    await page.getByRole("button", { name: "Cancel" }).click();
    await page.getByRole("button", { name: "Integrations & Import" }).click();
    await page.getByLabel("Import QuickBooks Export").setInputFiles(file);
    const panel = page.getByTestId("migration-dry-run-panel");
    await expect(panel.getByText("Transactions in file").locator("+ span")).toHaveText("1");
    await panel.scrollIntoViewIfNeeded();
    await page.screenshot({ path: info.outputPath("quickbooks.png") });
    await page.getByTestId("commit-migration-btn").click();
    await expect(panel.getByText("Transactions posted").locator("+ span")).toHaveText("1");
    await auditor.assertClean(page);
  } finally {
    await server.stop();
  }
});
