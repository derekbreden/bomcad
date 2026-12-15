import { expect, test } from "@playwright/test";

test("Owen checks a tool, a subtractive change, a saw cut, labor costs and a blocked certificate", async ({ page }) => {
  await page.goto("/");
  await page.getByTestId("studio-switcher").click();
  await page.getByTestId("studio-cad").click();
  await page.getByRole("button", { name: "CNC & G-Code" }).click();
  await expect(page.getByRole("heading", { name: "CNC & G-Code Analysis" })).toBeVisible();

  await page.getByRole("button", { name: "Measure stock & features" }).click();
  const stock = page.getByTestId("cnc-dfm-result-card");
  await stock.getByRole("button", { name: "mm", exact: true }).click();
  await expect(stock).toContainText("142.0 × 96.5 × 48.0 mm");
  await expect(stock).toContainText("63.8%");
  await expect(stock).toContainText("14 holes");

  await expect(page.getByLabel("G-code program")).toHaveValue(/O04010/);
  await page.getByRole("button", { name: "Analyze program" }).click();
  await page.getByRole("row", { name: /T04/ }).click();
  const inspector = page.getByTestId("properties-inspector");
  const record = inspector.getByTestId("inspector-record-id");
  const close = inspector.getByRole("button", { name: "Close Properties Inspector" });
  await expect(record).toHaveText("PRT-MNT-401:T04");
  await close.click();

  await page.getByTestId("studio-switcher").click();
  await page.getByTestId("studio-bom").click();
  await page.getByTestId("sidebar-eng.eco").click();
  await expect(page.getByRole("heading", { name: "Engineering Changes" })).toBeVisible();
  await expect(page.getByText("Added: 0.0 mm³")).toBeVisible();
  await expect(page.getByText("Removed: 184.2 mm³")).toBeVisible();
  await expect(page.getByText("Reworkable", { exact: true })).toBeVisible();
  await expect(page.getByText("None to scrap")).toBeVisible();
  await page.getByRole("button", { name: "Change impact" }).click();
  await expect(record).toHaveText("ECO-2026-09");
  await expect(inspector).toContainText("Subtractive (CNC Turning)");
  await expect(inspector).toContainText("4 EA");
  await expect(inspector).toContainText("0 EA");
  await close.click();

  await page.getByTestId("studio-switcher").click();
  await page.getByTestId("start-inventory").click();
  await expect(page.getByTestId("inv-shelf-panel")).toBeVisible();
  await page.getByRole("tab", { name: "Bar Remnants" }).click();
  const bar = page.getByRole("row", { name: /REM-6061-014/ });
  await expect(bar).toContainText("HT-AL6061-8841");
  await expect(bar).toContainText("MTR-2026-441");
  await expect(bar).toContainText("38.750000");
  await expect(page.getByLabel("Saw kerf override inches")).toHaveValue("0.125000");
  await bar.getByRole("button", { name: 'Cut 6.250"' }).click();
  await expect(bar).toContainText("32.375000");

  await page.getByTestId("studio-switcher").click();
  await page.getByTestId("studio-tickets").click();
  await page.getByTestId("sidebar-ops.mes").click();
  await page.getByRole("tab", { name: "Cards" }).click();
  const job = page.getByTestId("wo-card-WO-8821");
  await expect(job).toContainText("$1,419.00");
  await expect(job).toContainText("Mat $684.00 · Lab $420.00");
  const clock = job.getByRole("group", { name: "Clock phase for WO-8821" });
  await clock.getByRole("button", { name: "Setup" }).click();
  await expect(job.locator(".badge-teal")).toHaveText("Setup");
  await job.getByText("WO-8821", { exact: true }).click();
  await expect(record).toHaveText("WO-8821");
  await expect(inspector).toContainText("Setup");
  await expect(inspector).toContainText("$1,419.00");
  await close.click();
  await clock.getByRole("button", { name: "Run" }).click();
  await expect(job.locator(".badge-teal")).toHaveText("Run");
  await job.getByRole("button", { name: "Clock Out" }).click();
  await expect(job.getByText("Paused", { exact: true })).toBeVisible();
  await job.getByRole("button", { name: "Clock In" }).click();
  await expect(job).toContainText("Running");

  await page.getByTestId("sidebar-ops.quality").click();
  await page.getByTestId("quality-tab-certs").click();
  const ready = page.getByRole("row", { name: /WO-8821/ });
  await expect(ready.getByRole("button", { name: "Certificate", exact: true })).toBeVisible();
  const blocked = page.getByRole("row", { name: /WO-8824/ });
  await expect(blocked.getByRole("cell", { name: "0", exact: true })).toBeVisible();
  await expect(blocked.getByTestId("coc-evidence-missing-badge")).toHaveText("Pending");
  await expect(blocked.getByRole("button", { name: /Certificate|Certification exports/ })).toHaveCount(0);
  await blocked.click();
  await expect(inspector).toContainText(/inspection|measurements/i);
  await expect(inspector.getByRole("button", { name: /Download|Export/ })).toHaveCount(0);
});
