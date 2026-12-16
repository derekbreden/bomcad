import { expect, test } from "@playwright/test";
import { startLiveBomcadServer } from "./helpers/liveServer";

test("A card charge follows the report date from profit and loss to Accounts and the register", async ({ page }) => {
  const server = await startLiveBomcadServer();
  try {
    await server.createTenant({
      slug: "rays", company_code: "WIRE", legal_name: "Ray's Electric", business_profile: "local_service",
    });
    const charge = (date: string, amount: string) =>
      server.apiFetch("/tenants/rays/books/op/books.journal.post", {
        method: "POST",
        body: {
          company: "WIRE", entry_id: `SWITCH-${date}`, date, reference: "6128", memo: "Kitchen switch",
          lines: [{ account: "5010", debit: amount }, { account: "2050", credit: amount }],
        },
      });
    await charge("2026-12-15", "9.50");
    await charge("2026-12-18", "14.00");
    await server.authenticatePage(page, "#tenants/rays/books/reports");
    const start = page.getByLabel("Report start date");
    const end = page.getByLabel("Report end date");
    await page.getByTitle("Choose custom report date range").click();
    await start.fill("2026-01-01");
    await end.fill("2026-12-15");
    await expect(page.getByRole("row").filter({ hasText: "5010" }).first()).toContainText("$9.50");
    await page.getByTestId("tab-chart-of-accounts").click();
    const chart = page.getByTestId("chart-of-accounts-panel");
    const expense = page.getByTestId("coa-balance-5010");
    const card = page.getByTestId("coa-balance-2050");
    await expect(expense).toHaveText("$9.50");
    await expect(card).toHaveText("$9.50");
    await expect(chart).toContainText("Dec 15, 2026");
    await expect(page.getByRole("group", { name: "Accounting basis" })).toHaveCount(0);
    await end.fill("2026-12-14");
    await expect(expense).toHaveText("$0.00");
    await expect(card).toHaveText("$0.00");
    await end.fill("2026-12-19");
    await expect(expense).toHaveText("$23.50");
    await end.fill("2026-12-15");
    await expect(expense).toHaveText("$9.50");
    await page.getByTestId("coa-view-register-5010").click();
    const strip = page.getByTestId("gl-account-balance-strip");
    await expect(strip).toContainText("5010");
    await expect(strip).toContainText("$9.50");
    await expect(strip).toContainText("Dec 15, 2026");
    await expect(page.getByTestId("gl-expand-SWITCH-2026-12-18")).toHaveCount(0);
    await page.getByTestId("gl-expand-SWITCH-2026-12-15").click();
    const journal = page.getByTestId("gl-lines-SWITCH-2026-12-15");
    await expect(journal).toContainText("5010");
    await expect(journal).toContainText("2050");

    await server.apiFetch("/tenants/rays/books/op/books.journal.post", {
      method: "POST",
      body: {
        company: "WIRE", entry_id: "PAY-CARD", date: "2026-12-15", memo: "Pay card",
        lines: [{ account: "2050", debit: "9.50" }, { account: "1100", credit: "9.50" }],
      },
    });
    await page.reload();
    await page.getByRole("tab", { name: "Trial Balance" }).click();
    const settled = page.getByTestId("trial-balance-statement").getByRole("row").filter({ hasText: "2050" });
    await expect(settled).toContainText("Business Credit Card");
    await expect(settled).not.toContainText("$9.50");
    await page.getByTestId("tab-chart-of-accounts").click();
    await expect(card).toHaveText("$0.00");
    await expect(expense).toHaveText("$9.50");
  } finally {
    await server.stop();
  }
});
