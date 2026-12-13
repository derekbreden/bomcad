import { expect, test } from "@playwright/test";

test.describe("Marcus MRP — Planning (MD04/MD07/CM25/What-If), Pending Review, Master Data (21) & ⌘K", () => {
  test("verifies MD04, MD07, CM25 Gantt PM outage, Forked What-If, Batch Approve, Master Data 21, and honest ⌘K", async ({
    page,
  }) => {
    await page.goto("/");

    // Switch Level 1 to Operations
    await page.getByRole("tab", { name: "Operations" }).click();
    const opsNav = page.getByRole("navigation", { name: "Operations destinations" });

    // 1. Operations -> Planning (MD04 / MD07 / APS)
    await opsNav.getByRole("button", { name: /Planning \(MD04 \/ MD07 \/ APS\)/i }).click();
    await expect(
      page.getByRole("heading", { name: /Planning \(MD04 \/ MD07 \/ CM25 APS\)/i }),
    ).toBeVisible();

    // CM25 finite-capacity Gantt bars including persistent PM outage alert
    await expect(page.getByText("WC-HAAS-VF4")).toBeVisible();
    await expect(page.locator(".gantt-bar.job").first()).toBeVisible();
    const pmOutageBar = page.locator(".gantt-bar.pm-outage", {
      hasText: "PM BREAKDOWN: Spindle Drawbar",
    });
    await expect(pmOutageBar).toBeVisible();
    await pmOutageBar.click();
    await expect(page.getByTestId("inspector-record-id")).toHaveText("PM-BD-404");
    await expect(page.getByTestId("properties-inspector")).toContainText("Machine Down");

    // MD04 Pegged Supply / Demand
    await page.getByRole("button", { name: /MD04 Pegged Supply \/ Demand/i }).click();
    await expect(page.getByText("MD04 Stock / Requirements Pegging")).toBeVisible();
    await expect(page.getByText("SO-2026-112").first()).toBeVisible();
    await expect(page.getByText("PLO-5012")).toBeVisible();
    await page.getByRole("button", { name: /Convert → WO/i }).click();
    await expect(page.locator("tr", { hasText: "PLO-5012" })).toContainText("Converted");

    // MD07 Exceptions cockpit
    await page.getByRole("button", { name: /MD07 Exceptions/i }).click();
    await expect(page.getByText("MD07 MRP Controller Exception Cockpit")).toBeVisible();
    await expect(page.getByText("SHORTAGE (-14)")).toBeVisible();
    await expect(page.getByText("EX-904 CRITICAL")).toBeVisible();
    await expect(page.getByText("EXPEDITE 4d")).toBeVisible();

    // Forked What-If simulator
    await page.getByRole("button", { name: /Forked What-If Simulator/i }).click();
    await page.getByRole("button", { name: /Run Forked What-If/i }).click();
    await expect(page.getByText("Simulated Shortages")).toBeVisible();
    await expect(page.getByText("Jobs Pushed")).toBeVisible();
    await expect(page.getByText("Peak Haas Utilization")).toBeVisible();

    // 2. Operations -> Pending Review -> 1-click Batch Approve
    await opsNav.getByRole("button", { name: /Pending Review/i }).click();
    const batchApproveBtn = page.getByTestId("batch-approve-btn");
    await expect(batchApproveBtn).toContainText("Batch Approve (3)");
    await expect(batchApproveBtn).toBeEnabled();

    await batchApproveBtn.click();
    await expect(batchApproveBtn).toBeDisabled();
    await expect(batchApproveBtn).toContainText("Batch Approve (0)");

    // Verified proposals transitioned cleanly to Approved; blocked CoC stays Blocked
    await expect(page.locator("tr", { hasText: "PROP-2026-0184" })).toContainText("Approved");
    await expect(page.locator("tr", { hasText: "PROP-2026-0185" })).toContainText("Approved");
    await expect(page.locator("tr", { hasText: "PROP-2026-0186" })).toContainText("Approved");
    await expect(page.locator("tr", { hasText: "PROP-2026-0187" })).toContainText("Blocked");

    // 3. Operations -> Master Data (21) -> verify entity switching
    await opsNav.getByRole("button", { name: /Master Data/i }).click();
    await expect(
      page.getByRole("heading", { name: /Master Data Registry \(All 21 Entities\)/i }),
    ).toBeVisible();

    const entityButtons = [
      "Companies",
      "Plants",
      "Warehouse Bins",
      "Customers",
      "Vendors",
      "Items / Parts",
      "Service Items",
      "BOMs",
      "Routings",
      "Work Centers",
      "Sales Orders",
      "Quotes & Estimates",
      "Work Orders",
      "Purchase Orders",
      "Purchase Requisitions",
      "Planned Orders",
      "Fixed Assets",
      "Loans & LOC",
      "Tax Profiles",
      "Recurring Schedules",
      "Bank Connections",
    ];
    expect(entityButtons).toHaveLength(21);
    for (const label of entityButtons) {
      await expect(
        page.locator("main").getByRole("button", { name: new RegExp(`^${label.replace(/[.*+?^${}()|[\]\\]/g, "\\$&")}\\s*\\(`) }),
      ).toBeVisible();
    }

    // Switch between entities and verify table + inspector update cleanly
    await page.locator("main").getByRole("button", { name: /^Work Centers\s*\(/ }).click();
    await expect(page.getByText("/master/work-centers")).toBeVisible();
    await expect(page.getByText("WC-HAAS-VF4").first()).toBeVisible();

    await page.locator("main").getByRole("button", { name: /^Purchase Orders\s*\(/ }).click();
    await expect(page.getByText("/master/purchase-orders")).toBeVisible();
    await page.locator("tr", { hasText: "PO-4418" }).click();
    await expect(page.getByTestId("inspector-record-id")).toHaveText("PO-4418");

    // 4. Honest ⌘K Command Palette (zero ghost SAP T-codes, navigates to real destination)
    await page.keyboard.press("Meta+k");
    const cmdDialog = page.getByRole("dialog", { name: "Command Palette" });
    await expect(cmdDialog).toBeVisible();

    const cmdInput = cmdDialog.locator("input[type='text']");
    await cmdInput.fill("VA01");
    await expect(cmdDialog).toContainText("No matching views or records.");

    await cmdInput.fill("MM01");
    await expect(cmdDialog).toContainText("No matching views or records.");

    await cmdInput.fill("Inventory & Remnants");
    await expect(cmdDialog.locator(".cmd-item").first()).toContainText("Inventory & Remnants");
    await cmdInput.press("Enter");

    await expect(cmdDialog).toHaveCount(0);
    await expect(
      page.getByRole("heading", { name: /Inventory Buckets & 6-dp Bar Remnants/i }),
    ).toBeVisible();
  });
});
