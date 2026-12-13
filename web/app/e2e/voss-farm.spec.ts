import { expect, test } from "@playwright/test";

test.describe("Voss Family Farm — Hierarchy, Dynamic P&L/BS, Inspector & 2x2 Matrix", () => {
  test("verifies 3-level hierarchy, zero AI crutches, dynamic Cash/Accrual P&L, full BS, and live Properties Inspector", async ({
    page,
  }) => {
    await page.goto("/");

    // Level 1: Top-left unified 3-area switcher (Engineering | Operations | Books)
    const areaTabs = page.getByRole("tablist", { name: "Bomcad Areas" });
    await expect(areaTabs.getByRole("tab")).toHaveText([
      "Engineering",
      "Operations",
      "Books",
    ]);

    // Level 2: Scope switcher -> switch to Voss Family Farms Inc.
    const scopeSelect = page.getByLabel("Company scope selector");
    await expect(scopeSelect).toBeVisible();
    await scopeSelect.selectOption("voss-family-farm");
    await expect(page.locator(".sidebar-level2")).toContainText("voss-family-farm");
    await expect(page.locator(".sidebar-level2")).toContainText("Ag / Schedule F");

    // Level 3: Clean Area Destinations
    const booksNav = page.getByRole("navigation", { name: "Books destinations" });
    await expect(booksNav.getByRole("button", { name: /Reports & CPA/i })).toBeVisible();

    // Non-negotiable invariant: ZERO in-app AI crutches anywhere in the DOM
    const fullText = await page.locator("body").innerText();
    expect(fullText).not.toMatch(/Ask your agent/i);
    expect(fullText).not.toMatch(/Copy Pick/i);
    expect(fullText).not.toMatch(/Revision requests/i);

    // Navigate to Books -> Reports & CPA
    await booksNav.getByRole("button", { name: /Reports & CPA/i }).click();
    const pnlCard = page.getByTestId("pnl-statement");
    await expect(pnlCard).toBeVisible();

    // Accrual P&L: verify dynamic line-by-line Operating Expenses with ZERO em-dash bugs
    const totalOpexRow = page.getByTestId("pnl-total-opex");
    await expect(totalOpexRow).toContainText("$113,450.00");
    await expect(totalOpexRow).not.toContainText("—");

    const accrualMoneyCells = await pnlCard.locator("tbody td.money").allInnerTexts();
    expect(accrualMoneyCells.length).toBeGreaterThanOrEqual(15);
    for (const cell of accrualMoneyCells) {
      expect(cell).not.toContain("—");
      expect(cell).toMatch(/^\-?\$[\d,]+\.\d{2}$/);
    }

    // Toggle Cash basis on dynamic line-by-line P&L and assert live recalculation + ZERO em-dash
    await page.getByTestId("basis-cash-btn").click();
    await expect(pnlCard).toContainText("Cash Basis");
    await expect(totalOpexRow).toContainText("$111,875.00");
    await expect(totalOpexRow).not.toContainText("—");

    const cashMoneyCells = await pnlCard.locator("tbody td.money").allInnerTexts();
    for (const cell of cashMoneyCells) {
      expect(cell).not.toContain("—");
      expect(cell).toMatch(/^\-?\$[\d,]+\.\d{2}$/);
    }

    // Toggle back to Accrual
    await page.getByTestId("basis-accrual-btn").click();
    await expect(totalOpexRow).toContainText("$113,450.00");

    // Full Expanded Balance Sheet: verify required GL accounts & balanced equation
    await page.getByRole("button", { name: /Balance Sheet \(Full Expanded\)/i }).click();
    const bsCard = page.getByTestId("balance-sheet-statement");
    await expect(bsCard).toBeVisible();
    await expect(bsCard).toContainText("Balanced: Assets == Liabilities + Equity");

    const requiredAccounts = ["2050", "2200", "2230", "2250", "2310", "2400", "2500", "3300"];
    for (const code of requiredAccounts) {
      await expect(bsCard.locator("td.mono", { hasText: new RegExp(`^${code}$`) })).toBeVisible();
    }

    // Verify Cash basis Balance Sheet also stays mathematically balanced
    await page.getByTestId("basis-cash-btn").click();
    await expect(bsCard).toContainText("Balanced: Assets == Liabilities + Equity");
    await page.getByTestId("basis-accrual-btn").click();

    // Click row 2230 and verify Always-On Right-Side Properties Inspector updates live
    const inspector = page.getByTestId("properties-inspector");
    await expect(inspector).toBeVisible();

    await bsCard
      .locator("tbody tr", { has: page.locator("td.mono", { hasText: /^2230$/ }) })
      .click();
    const recordId = page.getByTestId("inspector-record-id");
    await expect(recordId).toHaveText("GL-2230");

    const recordFont = await recordId.evaluate((el) => getComputedStyle(el).fontFamily);
    expect(recordFont.toLowerCase()).toMatch(/mono|menlo|consolas|monaco|jetbrains/);

    await expect(inspector).toContainText("Employer Payroll Tax Liability");
    await expect(inspector.locator(".deeplink-box code")).toHaveText(
      "bomcad://voss-family-farm/books/reports/balance-sheet?account=2230&basis=accrual",
    );

    // Click row 3300 (Owner's Draw) and verify live inspector update
    await bsCard
      .locator("tbody tr", { has: page.locator("td.mono", { hasText: /^3300$/ }) })
      .click();
    await expect(recordId).toHaveText("GL-3300");
    await expect(inspector.locator(".deeplink-box code")).toHaveText(
      "bomcad://voss-family-farm/books/reports/balance-sheet?account=3300&basis=accrual",
    );
  });

  test("toggles 2x2 Comfortable|Dense x Light|Dark cleanly and persists across reload", async ({
    page,
  }) => {
    await page.goto("/");

    const html = page.locator("html");
    await expect(html).toHaveAttribute("data-density", "comfortable");
    await expect(html).toHaveAttribute("data-theme", "light");

    // Dense + Light
    await page.getByRole("button", { name: "Dense", exact: true }).click();
    await expect(html).toHaveAttribute("data-density", "dense");
    await expect(html).toHaveAttribute("data-theme", "light");

    // Dense + Dark
    await page.getByRole("button", { name: "Dark theme" }).click();
    await expect(html).toHaveAttribute("data-density", "dense");
    await expect(html).toHaveAttribute("data-theme", "dark");

    // Persist Dense + Dark across reload
    await page.reload();
    await expect(html).toHaveAttribute("data-density", "dense");
    await expect(html).toHaveAttribute("data-theme", "dark");

    // Comfortable + Dark
    await page.getByRole("button", { name: "Comfortable", exact: true }).click();
    await expect(html).toHaveAttribute("data-density", "comfortable");
    await expect(html).toHaveAttribute("data-theme", "dark");

    // Persist Comfortable + Dark across reload
    await page.reload();
    await expect(html).toHaveAttribute("data-density", "comfortable");
    await expect(html).toHaveAttribute("data-theme", "dark");

    // Return to Comfortable + Light
    await page.getByRole("button", { name: "Light theme" }).click();
    await expect(html).toHaveAttribute("data-density", "comfortable");
    await expect(html).toHaveAttribute("data-theme", "light");
  });
});
