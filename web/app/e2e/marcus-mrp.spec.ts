import { expect, test } from "@playwright/test";

test("Marcus traces shortages, checks capacity and converts a planned order", async ({ page }) => {
  await page.goto("/");
  await page.getByTestId("studio-switcher").click();
  await page.getByTestId("start-inventory").click();
  await page.getByTestId("sidebar-ops.planning").click();
  await expect(page.getByRole("heading", { name: "Planning" })).toBeVisible();
  const row = (id: string) => page.getByRole("row").filter({ hasText: id });
  await expect(page.getByRole("tab", { name: "Exceptions 4" })).toHaveAttribute("aria-selected", "true");
  await expect(row("SO-2026-112").filter({ hasText: "Sales order" })).toContainText("Short 14");
  await expect(row("PO-4418")).toContainText("EXPEDITE 4d");

  await page.getByRole("tab", { name: "Capacity" }).click();
  await expect(page.getByText("WC-HAAS-VF4", { exact: true })).toBeVisible();
  await expect(page.getByText(/WO-8821 · Op10 Rough/).first()).toBeVisible();
  await page.getByText(/PM BREAKDOWN: Spindle Drawbar/).first().click();
  await expect(page.getByTestId("inspector-record-id")).toHaveText("PM-BD-404");
  await expect(page.getByTestId("properties-inspector")).toContainText("Machine Down");
  await page.getByRole("button", { name: "Close Properties Inspector" }).click();

  await page.getByRole("tab", { name: "What-if" }).click();
  await page.getByTestId("run-whatif-btn").click();
  const main = page.getByRole("main");
  await expect(main).toContainText(/Simulated Shortages\s*4/);
  await expect(main).toContainText(/Jobs Pushed\s*3/);
  await expect(main).toContainText(/Peak Haas Utilization\s*100%/);

  await page.getByRole("tab", { name: "Supply & Demand" }).click();
  const planned = row("PLO-5012");
  await expect(planned).toContainText("SO-2026-112");
  await planned.getByRole("button", { name: "Build 25" }).click();
  const confirm = page.getByRole("dialog", { name: "Create work order?" });
  await expect(confirm).toContainText("14 for demand + 11 above target");
  await confirm.getByRole("button", { name: "Create work order" }).click();
  await expect(planned).toContainText("Converted");
  await expect(planned.getByRole("checkbox")).toHaveCount(0);
});

test("Marcus approves eligible requests, checks source records and finds Inventory by keyboard", async ({ page }) => {
  await page.goto("/");
  await page.getByTestId("sidebar-ops.review").click();
  const approve = page.getByTestId("batch-approve-btn");
  await expect(approve).toContainText("Approve 3 selected");
  await expect(page.getByRole("checkbox", { name: "Select PROP-2026-0187" })).toBeDisabled();
  await approve.click();
  await expect(approve).toHaveCount(0);
  for (const number of [184, 185, 186]) {
    await expect(page.getByTestId("proposal-status-PROP-2026-0" + number)).toHaveText("Approved, not applied");
  }
  await expect(page.getByTestId("proposal-status-PROP-2026-0187")).toHaveText("Blocked");

  await page.getByTestId("sidebar-ops.master").click();
  const records = page.getByRole("combobox", { name: "Showing" });
  const options = await records.locator("option").allTextContents();
  expect(options).toEqual(expect.arrayContaining([
    "Companies", "Plants", "Warehouse Bins", "Customers", "Vendors", "Items / Parts",
    "Service Items", "BOMs", "Routings", "Work Centers", "Sales Orders", "Quotes & Estimates",
    "Work Orders", "Purchase Requisitions", "Planned Orders",
  ]));
  expect(options).not.toContain("Purchase Orders");
  await records.selectOption({ label: "Work Centers" });
  await expect(page.getByRole("row").filter({ hasText: "WC-HAAS-VF4" })).toContainText("92% load");
  await records.selectOption({ label: "Purchase Requisitions" });
  await page.getByRole("row").filter({ hasText: "PR-2026-309" }).click();
  await expect(page.getByTestId("inspector-record-id")).toHaveText("PR-2026-309");
  await expect(page.getByTestId("properties-inspector")).toContainText("$648.00");
  await page.getByRole("button", { name: "Close Properties Inspector" }).click();

  await page.keyboard.press("ControlOrMeta+k");
  const palette = page.getByRole("dialog", { name: "Command Palette" });
  const search = palette.getByRole("textbox");
  await search.fill("VA01");
  await expect(palette.getByRole("button").first()).toContainText("Sales orders");
  await search.fill("MD04");
  await expect(palette.getByRole("button").first()).toContainText("Planning & MRP");
  await search.fill("ZZ999");
  await expect(palette).toContainText("No matching views or records.");
  await search.fill("Parts & Inventory");
  await expect(palette.getByRole("button").first()).toContainText("Parts & Inventory");
  await search.press("Enter");
  await expect(palette).toHaveCount(0);
  await expect(page.getByRole("heading", { name: "Parts & Inventory" })).toBeVisible();
  await expect(page.getByTestId("studio-switcher")).toContainText("BOM");
});
