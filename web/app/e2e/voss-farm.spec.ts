import { expect, test } from "@playwright/test";

test("Farm books show Schedule F, cash and accrual statements, and the accounts behind each balance", async ({ page }) => {
  await page.goto("/");
  const company = page.getByRole("combobox", { name: "Company scope selector" });
  await company.selectOption({ label: "Voss Family Farms Inc." });
  await expect(company).toHaveValue("voss-family-farm");

  await page.getByRole("button", { name: "All studios" }).click();
  for (const studio of ["BOM", "CAD", "Books", "Work", "Inventory", "Orders", "Quotes"]) {
    await expect(page.getByTestId("studio-" + studio.toLowerCase())).toContainText(studio);
  }
  await page.getByTestId("studio-books").click();
  const books = page.getByRole("navigation", { name: "Books destinations" });
  await books.getByRole("button", { name: "Reports & CPA" }).click();
  await expect(page.getByRole("tab", { name: "Schedule F", selected: true })).toBeVisible();
  await expect(page.getByRole("heading", { name: /Schedule F/ })).toBeVisible();
  await expect(page.locator("body")).not.toContainText(/Ask your agent|Copy Pick|Revision requests/i);

  await page.getByRole("tab", { name: "Profit & Loss" }).click();
  const pnl = page.getByTestId("pnl-statement");
  async function checkIncome(basis: string, expenses: string, income: string) {
    await expect(page.getByTestId("pnl-total-opex")).toContainText(expenses);
    const net = pnl.getByRole("row", { name: "Net Income (" + basis + " Basis)" });
    await expect(net).toContainText(income);
    const amounts = await pnl.locator("tbody td.money").allInnerTexts();
    expect(amounts.length).toBeGreaterThanOrEqual(15);
    for (const amount of amounts) expect(amount).toMatch(/^-?\$[\d,]+\.\d{2}$/);
  }
  await checkIncome("Cash", "$111,875.00", "$37,705.00");
  await page.getByRole("button", { name: "Accrual" }).click();
  await checkIncome("Accrual", "$113,450.00", "$60,980.00");

  await page.getByRole("tab", { name: "Balance Sheet" }).click();
  const sheet = page.getByTestId("balance-sheet-statement");
  const account = (name: string) => sheet.getByRole("cell", { name, exact: true });
  for (const code of ["2050", "2200", "2230", "2250", "2310", "2400", "2500", "3300"]) {
    await expect(account(code)).toBeVisible();
  }
  async function checkBalance(assets: string, liabilities: string, equity: string) {
    for (const [name, amount] of [
      ["Total Assets", assets],
      ["Total Liabilities", liabilities],
      ["Total Equity", equity],
      ["Total Liabilities & Equity", assets],
    ]) {
      await expect(sheet.getByRole("row").filter({ has: page.getByRole("cell", { name, exact: true }) }))
        .toContainText(amount);
    }
  }
  await checkBalance("$577,660.50", "$220,620.50", "$357,040.00");
  await page.getByRole("button", { name: "Cash", exact: true }).click();
  await checkBalance("$543,040.50", "$201,070.50", "$341,970.00");
  await page.getByRole("button", { name: "Accrual" }).click();

  const inspector = page.getByTestId("properties-inspector");
  for (const [code, title, balance] of [
    ["2230", "Employer Payroll Tax Liability", "$3,690.00"],
    ["3300", "Owner's Draw", "-$19,000.00"],
  ]) {
    await account(code).click();
    const record = inspector.getByTestId("inspector-record-id");
    await expect(record).toHaveText("GL-" + code);
    expect(await record.evaluate(el => getComputedStyle(el).fontFamily)).toMatch(/mono|menlo|consolas|monaco|jetbrains/i);
    await expect(inspector).toContainText(title);
    await expect(inspector).toContainText(balance);
    await expect(inspector.getByText("Technical details")).toHaveCount(0);
    await inspector.getByRole("button", { name: "Close Properties Inspector" }).click();
  }

  await company.selectOption("apex-precision");
  await books.getByRole("button", { name: "Reports & CPA" }).click();
  await page.getByRole("tab", { name: "Balance Sheet" }).click();
  await page.getByRole("button", { name: "Accrual" }).click();
  for (const code of ["2230", "3300"]) {
    await account(code).click();
    await inspector.getByText("Technical details").click();
    await expect(inspector.locator("code")).toHaveText(
      "bomcad://apex-precision/books/reports/balance-sheet?account=" + code + "&basis=accrual",
    );
    await inspector.getByRole("button", { name: "Close Properties Inspector" }).click();
  }
});

test("Display density and theme can change independently and persist across reload", async ({ page }) => {
  await page.goto("/");
  async function checkDisplay(density: string, theme: string) {
    await expect(page.locator("html")).toHaveAttribute("data-density", density);
    await expect(page.locator("html")).toHaveAttribute("data-theme", theme);
  }
  await checkDisplay("comfortable", "light");
  await page.getByRole("button", { name: "Display density: comfortable" }).click();
  await checkDisplay("dense", "light");
  await page.getByRole("button", { name: "Switch to dark theme" }).click();
  await checkDisplay("dense", "dark");
  await page.reload();
  await checkDisplay("dense", "dark");
  await page.getByRole("button", { name: "Display density: dense" }).click();
  await checkDisplay("comfortable", "dark");
  await page.reload();
  await checkDisplay("comfortable", "dark");
  await page.getByRole("button", { name: "Switch to light theme" }).click();
  await checkDisplay("comfortable", "light");
});
