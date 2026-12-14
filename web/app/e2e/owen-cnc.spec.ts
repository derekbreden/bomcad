import { expect, test } from "@playwright/test";

test.describe("Owen CNC — G-Code, Subtractive ECO, 6-dp Remnants, MES Setup/Run & Fail-Closed CoC", () => {
  test("verifies CNC OBB/MRR/.nc analysis, ECO blast radius, 6-dp remnants, MES Setup/Run clocking, and fail-closed CoC", async ({
    page,
  }) => {
    await page.goto("/");

    // 1. Engineering -> CNC & G-Code
    await page.getByRole("tab", { name: "Engineering" }).click();
    const engNav = page.getByRole("navigation", { name: "Engineering destinations" });
    await engNav.getByRole("button", { name: /CNC & G-Code/i }).click();

    await expect(page.getByRole("heading", { name: /CNC & G-Code Analysis/i })).toBeVisible();
    await expect(page.getByText("Bounding Box (OBB)")).toBeVisible();
    await expect(page.getByText("63.8%")).toBeVisible();
    await expect(page.getByText("14 holes")).toBeVisible();
    await expect(page.getByLabel("G-code source program")).toContainText("O04010");

    await page.getByRole("button", { name: /Analyze Program/i }).click();
    await expect(page.locator("tr", { hasText: "T04" })).toBeVisible();
    await page.locator("tr", { hasText: "T04" }).click();
    await expect(page.getByTestId("inspector-record-id")).toHaveText("PRT-MNT-401:T04");

    // 2. Engineering -> Changes & ECO (subtractive blast radius)
    await engNav.getByRole("button", { name: /Changes & ECO/i }).click();
    await expect(
      page.getByRole("heading", { name: /Engineering Changes, CCB & ECO Governance/i }),
    ).toBeVisible();
    await expect(page.getByText("Added: 0.0 mm³")).toBeVisible();
    await expect(page.getByText("Removed: 184.2 mm³")).toBeVisible();
    await expect(page.getByText("Reworkable", { exact: true })).toBeVisible();
    await expect(page.getByText("0 units scrapped")).toBeVisible();

    await page.getByRole("button", { name: /Compute ECO Blast-Radius/i }).click();
    await expect(page.getByTestId("inspector-record-id")).toHaveText("ECO-2026-09");
    await expect(page.getByTestId("properties-inspector")).toContainText("Subtractive (CNC Turning)");

    // 3. Operations -> Parts & Inventory (Stock on Shelf first, then Bar Remnants tab)
    await page.getByRole("tab", { name: "Operations" }).click();
    const opsNav = page.getByRole("navigation", { name: "Operations destinations" });
    await opsNav.getByRole("button", { name: /Parts & Inventory/i }).click();

    await expect(page.getByRole("heading", { name: /Parts & Stock on Shelf/i })).toBeVisible();
    await page.getByTestId("inv-tab-remnants").click();
    await expect(page.getByTestId("inv-remnants-panel")).toBeVisible();

    const remRow = page.locator("tr", { hasText: "REM-6061-014" });
    await expect(remRow).toContainText("HT-AL6061-8841");
    await expect(remRow).toContainText("MTR-2026-441");
    await expect(remRow).toContainText("38.750000");

    // Saw cut 6.250 in + 0.125 in kerf -> 32.375000 in
    await remRow.getByRole("button", { name: /Cut 6\.250"/i }).click();
    await expect(remRow).toContainText("32.375000");

    // 4. Operations -> Work Orders & Shop (Setup vs Run clocking & job costing)
    await opsNav.getByRole("button", { name: /Work Orders & Shop/i }).click();
    await expect(page.getByRole("heading", { name: /Shop Floor Execution \(MES\)/i })).toBeVisible();

    const wo8821Card = page.locator(".card", { hasText: "WO-8821" });
    await expect(wo8821Card).toContainText("$1,419.00");
    await expect(wo8821Card).toContainText("Mat $684.00 · Lab $420.00");

    // Switch Setup vs Run clocking phase & verify Properties Inspector live job costing
    const phaseGroup = wo8821Card.getByRole("group", { name: "Clock phase for WO-8821" });
    await phaseGroup.getByRole("button", { name: "Setup", exact: true }).click();
    await expect(wo8821Card.locator(".badge-teal")).toHaveText("Setup");

    await wo8821Card.getByText("WO-8821").click();
    await expect(page.getByTestId("inspector-record-id")).toHaveText("WO-8821");
    await expect(page.getByTestId("properties-inspector")).toContainText("Setup");
    await expect(page.getByTestId("properties-inspector")).toContainText("$1,419.00");

    await phaseGroup.getByRole("button", { name: "Run", exact: true }).click();
    await expect(wo8821Card.locator(".badge-teal")).toHaveText("Run");

    await wo8821Card.getByRole("button", { name: /Clock Out/i }).click();
    await expect(wo8821Card).toContainText("Idle");
    await wo8821Card.getByRole("button", { name: /Clock In/i }).click();
    await expect(wo8821Card).toContainText("Running");

    // 5. Operations -> Quality & Certs -> honest fail-closed COC_EVIDENCE_MISSING guard
    await opsNav.getByRole("button", { name: /Quality & Certs/i }).click();
    await expect(
      page.getByRole("heading", { name: /Quality, CoC & Cert Packets/i }),
    ).toBeVisible();

    const cocBadge = page.getByTestId("coc-evidence-missing-badge");
    await expect(cocBadge).toHaveText("Inspection Required");
    await expect(cocBadge).toHaveAttribute("data-status", "COC_EVIDENCE_MISSING");

    const blockedRow = page.locator("tr", { hasText: "WO-8824" });
    await expect(blockedRow).toContainText("Inspection Required");
    await expect(blockedRow).not.toContainText("PASS · Verified");

    // Attempting Cert Packet on 0-inspection WO-8824 MUST fail closed
    await blockedRow.getByRole("button", { name: /Packet/i }).click();
    await expect(page.getByRole("alert")).toContainText(/Inspection|measurements|CoC/i);
    await expect(blockedRow).toContainText("Inspection Required");
    await expect(blockedRow).not.toContainText("PASS · Verified");
  });
});
