import { expect, test } from "@playwright/test";

test.describe("Devon Lawn — 1-Click Friday Batch (42), Banking 1120/Split/Unmatch & 6 Business Profiles", () => {
  test("runs 1-click Friday batch with ONE confirmation modal, Banking 1120/split/unmatch, and 6-profile Create Company modal", async ({
    page,
  }) => {
    await page.goto("/");

    // Select Devon's local service company scope
    await page.getByLabel("Company scope selector").selectOption("greenline-lawn");

    // 1. Books -> Money In -> 1-Click Friday Batch Invoicing (42 recurring properties)
    const booksNav = page.getByRole("navigation", { name: "Books destinations" });
    await booksNav.getByRole("button", { name: /Money In/i }).click();
    await expect(page.getByRole("heading", { name: /Money In/i })).toBeVisible();

    const batchBtn = page.getByTestId("friday-batch-invoice-btn");
    await expect(batchBtn).toBeEnabled();
    await expect(batchBtn).toContainText("42");

    // Opens EXACTLY ONE summary confirmation dialog (never 42 individual modals!)
    await batchBtn.click();
    const dialogs = page.getByRole("dialog");
    await expect(dialogs).toHaveCount(1);
    const confirmDialog = page.getByRole("dialog", { name: "Confirm Friday Batch Invoicing" });
    await expect(confirmDialog).toContainText("42 routes");
    await expect(confirmDialog).toContainText("42 completed recurring properties");

    await page.getByTestId("confirm-friday-batch-btn").click();
    await expect(dialogs).toHaveCount(0);
    await expect(batchBtn).toBeDisabled();
    await expect(batchBtn).toContainText("Friday Batch Invoice (0");

    // Confirm batch invoice created cleanly in Invoices subtab
    await page.getByRole("button", { name: /Invoices & Credit Memos/i }).click();
    await expect(page.getByText("Friday Batch (42 recurring properties)")).toBeVisible();

    // 2. Books -> Checkbook & Bank -> Bank Feed & Recon (1120 Undeposited Funds + Split & Unmatch)
    await booksNav.getByRole("button", { name: /Checkbook & Bank/i }).click();
    await expect(page.getByTestId("checkbook-register-view")).toBeVisible();
    await page.getByTestId("tab-bank-feed-recon").click();
    await page.getByTestId("banking-account-select").selectOption("ALL");

    const undepositedRow = page.locator("tr", { hasText: "MOBILE CHECK DEPOSIT BATCH" });
    await expect(undepositedRow).toContainText("Undeposited Batch");
    await undepositedRow.getByRole("button", { name: /Batch Clear 1120/i }).click();
    await expect(undepositedRow).toContainText("Matched");
    await expect(undepositedRow.getByRole("button", { name: /Unmatch/i })).toBeVisible();

    // Split an unmatched bank line, then unmatch it back cleanly
    const homeDepotRow = page.locator("tr", { hasText: "HOME DEPOT #4102" });
    await expect(homeDepotRow).toContainText("Unmatched");
    await homeDepotRow.getByRole("button", { name: /Split/i }).click();
    await expect(homeDepotRow).toContainText("Split");
    const unmatchBtn = homeDepotRow.getByRole("button", { name: /Unmatch/i });
    await expect(unmatchBtn).toBeVisible();
    await unmatchBtn.click();
    await expect(homeDepotRow).toContainText("Unmatched");
    await expect(homeDepotRow.getByRole("button", { name: /Split/i })).toBeVisible();

    // 3. Open Create Company / Tenant modal from Scope switcher -> verify all 6 Business Profiles
    await page.getByRole("button", { name: "Create Company or Tenant" }).click();
    const tenantDialog = page.getByRole("dialog", { name: "Create Company or Tenant" });
    await expect(tenantDialog).toBeVisible();

    const expectedProfiles = [
      "Farm / Agriculture",
      "Local Service",
      "General SMB",
      "Hardware / D2C",
      "CNC Job Shop",
      "Enterprise Multi-Plant",
    ];
    for (const profileLabel of expectedProfiles) {
      await expect(tenantDialog).toContainText(profileLabel);
    }

    // Select Local Service profile and verify provisioning works smoothly
    await tenantDialog.getByRole("button", { name: /Local Service/i }).click();
    await tenantDialog.getByLabel("Company Legal Name").fill("Devon Lawn & Turf LLC");
    await expect(tenantDialog.getByLabel(/Workspace ID/i)).toHaveValue("devon-lawn-turf-llc");
    await tenantDialog.getByRole("button", { name: /Create Company/i }).click();

    await expect(tenantDialog).toHaveCount(0);
    await expect(page.locator(".sidebar-level2")).toContainText("devon-lawn-turf-llc");
  });
});
