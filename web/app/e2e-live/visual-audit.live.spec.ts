import * as fs from "node:fs";
import { expect, test, type Page } from "@playwright/test";
import {
  attachLiveAuditor,
  captureVisualProof,
  startLiveBomcadServer,
  type LiveBomcadServer,
} from "./helpers/liveServer";

// Workaround for local Playwright installs without ffmpeg-1013 while playwright.live.config.ts sets video: "retain-on-failure".
test.use({ video: "off" });

const TENANT_SLUG = "apex-visual-audit";

async function assertVisualIntegrity(page: Page, label: string): Promise<void> {
  const metrics = await page.evaluate(() => {
    const docEl = document.documentElement;
    const bodyText = document.body.innerText ?? "";
    return {
      innerWidth: window.innerWidth,
      scrollWidth: docEl.scrollWidth,
      bodyScrollWidth: document.body.scrollWidth,
      theme: docEl.getAttribute("data-theme"),
      density: docEl.getAttribute("data-density"),
      hasBacktick: bodyText.includes("`"),
      hasObjectObject: bodyText.includes("[object Object]"),
      hasAskAgent: /Ask your agent/i.test(bodyText),
      hasCopyPick: /Copy Pick/i.test(bodyText),
      hasRevisionRequests: /Revision requests/i.test(bodyText),
    };
  });

  expect(
    metrics.scrollWidth,
    `${label}: documentElement horizontal overflow (scrollWidth=${metrics.scrollWidth} > innerWidth=${metrics.innerWidth})`,
  ).toBeLessThanOrEqual(metrics.innerWidth + 1);
  expect(
    metrics.bodyScrollWidth,
    `${label}: body horizontal overflow (bodyScrollWidth=${metrics.bodyScrollWidth} > innerWidth=${metrics.innerWidth})`,
  ).toBeLessThanOrEqual(metrics.innerWidth + 1);
  expect(metrics.hasBacktick, `${label}: literal backtick found in visible DOM`).toBe(false);
  expect(metrics.hasObjectObject, `${label}: [object Object] found in visible DOM`).toBe(false);
  expect(metrics.hasAskAgent, `${label}: forbidden AI crutch 'Ask your agent' found`).toBe(false);
  expect(metrics.hasCopyPick, `${label}: forbidden AI crutch 'Copy Pick' found`).toBe(false);
  expect(metrics.hasRevisionRequests, `${label}: forbidden AI crutch 'Revision requests' found`).toBe(false);
}

test.describe("Live Visual Audit — Desktop & Mobile across Light/Dark x Comfortable/Dense", () => {
  let server: LiveBomcadServer;

  test.beforeAll(async () => {
    server = await startLiveBomcadServer();
    await server.createTenant({
      slug: TENANT_SLUG,
      legal_name: "Apex Fluid & Turbine Co.",
      company_code: "US01",
      business_profile: "enterprise_mfg",
      currency: "USD",
      fiscal_year_start_month: 1,
      country_iso2: "US",
    });

    // Seed real live records so Overview, Inventory, Planning, and Books render live non-empty data.
    await server.apiFetch(`/tenants/${TENANT_SLUG}/master/items`, {
      method: "POST",
      body: {
        id: "APX-IMP-400",
        company: "US01",
        sku: "APX-IMP-400",
        name: "Investment-Cast 316L Impeller",
        description: "Investment-Cast 316L Impeller",
        kind: "manufactured",
        base_unit: "ea",
        uom_conversions: [],
        standard_unit_cost_6dp: "340.000000",
        default_sell_price: "780.00",
        plant_mrp: {},
      },
    });
    await server.apiFetch(`/tenants/${TENANT_SLUG}/ledger/remnants/receive`, {
      method: "POST",
      body: {
        remnant_id: "REM-316L-001",
        company: "US01",
        part_id: "BAR-316L-250",
        alloy: "316L",
        cross_section: { shape: "round", diameter_in: "2.500000" },
        original_length_in: "96.000000",
        min_usable_length_in: "6.000000",
        saw_kerf_in: "0.125000",
        unit_cost_per_in: "4.375000",
        heat_number: "HT-316L-9021",
        mtr_attachment_id: "MTR-316L-9021",
        rack_location: "RACK-A04",
        posting_date: "2026-04-01",
        reference: "BAR-RCV-001",
      },
    });
  });

  test.afterAll(async () => {
    await server?.stop();
  });

  test("audits Desktop 1440x900 and Mobile 390x844 across Light/Dark x Comfortable/Dense", async ({
    page,
  }) => {
    test.setTimeout(120_000);

    const auditor = attachLiveAuditor(page, {
      allowHttpStatuses: [{ urlPattern: /\/hana\/coverage$/, status: 404 }],
    });

    // ------------------------------------------------------------------
    // 1. Desktop (1440 x 900) — Light/Dark x Comfortable/Dense matrix
    // ------------------------------------------------------------------
    await page.setViewportSize({ width: 1440, height: 900 });
    await server.authenticatePage(page, `#${TENANT_SLUG}/operations/ops.overview`);

    await expect(page.getByRole("heading", { name: "Operations Overview" })).toBeVisible();
    await expect(page.getByText(/Apex Fluid & Turbine Co\./i).first()).toBeVisible();
    await expect(page.getByText("Live SSE")).toBeVisible({ timeout: 10_000 });
    await expect(page.locator(".kpi-card").filter({ hasText: "6-dp Bar Remnants" })).toContainText("1");

    const lightBtn = page.getByRole("button", { name: "Light theme" });
    const darkBtn = page.getByRole("button", { name: "Dark theme" });
    const comfortableBtn = page.getByRole("button", { name: "Comfortable" });
    const denseBtn = page.getByRole("button", { name: "Dense" });

    // 1a. Desktop Light + Comfortable -> capture visual-light-comfortable.png
    await lightBtn.click();
    await comfortableBtn.click();
    await expect(page.locator("html")).toHaveAttribute("data-theme", "light");
    await expect(page.locator("html")).toHaveAttribute("data-density", "comfortable");
    await assertVisualIntegrity(page, "Desktop 1440x900 Light+Comfortable (Overview)");
    const lightShot = await captureVisualProof(page, "visual", "light-comfortable");
    expect(fs.statSync(lightShot).size).toBeGreaterThan(10_000);

    // 1b. Desktop Light + Dense
    await denseBtn.click();
    await expect(page.locator("html")).toHaveAttribute("data-theme", "light");
    await expect(page.locator("html")).toHaveAttribute("data-density", "dense");
    await assertVisualIntegrity(page, "Desktop 1440x900 Light+Dense (Overview)");

    // 1c. Desktop Dark + Comfortable
    await darkBtn.click();
    await comfortableBtn.click();
    await expect(page.locator("html")).toHaveAttribute("data-theme", "dark");
    await expect(page.locator("html")).toHaveAttribute("data-density", "comfortable");
    await assertVisualIntegrity(page, "Desktop 1440x900 Dark+Comfortable (Overview)");

    // 1d. Desktop Dark + Dense -> capture visual-dark-dense.png
    await denseBtn.click();
    await expect(page.locator("html")).toHaveAttribute("data-theme", "dark");
    await expect(page.locator("html")).toHaveAttribute("data-density", "dense");
    await assertVisualIntegrity(page, "Desktop 1440x900 Dark+Dense (Overview)");
    const darkShot = await captureVisualProof(page, "visual", "dark-dense");
    expect(fs.statSync(darkShot).size).toBeGreaterThan(10_000);

    // 1e. Sweep major views on Desktop (Engineering, Operations, Books)
    for (const view of [
      { hash: `#${TENANT_SLUG}/engineering/eng.parts`, label: "Desktop eng.parts" },
      { hash: `#${TENANT_SLUG}/operations/ops.inventory`, label: "Desktop ops.inventory" },
      { hash: `#${TENANT_SLUG}/operations/ops.planning`, label: "Desktop ops.planning" },
      { hash: `#${TENANT_SLUG}/books/books.reports`, label: "Desktop books.reports" },
    ]) {
      await page.goto(`${server.url}/${view.hash}`, { waitUntil: "domcontentloaded" });
      await expect(page.locator(".view-title").first()).toBeVisible();
      await assertVisualIntegrity(page, view.label);
    }

    // ------------------------------------------------------------------
    // 2. Mobile (390 x 844) — Light/Dark x Comfortable/Dense matrix
    // ------------------------------------------------------------------
    await page.setViewportSize({ width: 390, height: 844 });
    await page.goto(`${server.url}/#${TENANT_SLUG}/operations/ops.overview`, {
      waitUntil: "domcontentloaded",
    });
    await expect(page.locator(".topbar")).toBeVisible();

    // Ensure sidebar overlay isn't obstructing content if open on narrow mobile viewport
    const sidebarToggle = page.getByRole("button", { name: "Toggle navigation sidebar" });
    if (await page.locator(".sidebar").isVisible().catch(() => false)) {
      await sidebarToggle.click();
    }

    for (const combo of [
      { theme: "light" as const, density: "comfortable" as const },
      { theme: "light" as const, density: "dense" as const },
      { theme: "dark" as const, density: "comfortable" as const },
      { theme: "dark" as const, density: "dense" as const },
    ]) {
      await page.evaluate(
        ({ t, d }) => {
          document.documentElement.setAttribute("data-theme", t);
          document.documentElement.setAttribute("data-density", d);
        },
        { t: combo.theme, d: combo.density },
      );
      await expect(page.locator("html")).toHaveAttribute("data-theme", combo.theme);
      await expect(page.locator("html")).toHaveAttribute("data-density", combo.density);
      await assertVisualIntegrity(
        page,
        `Mobile 390x844 ${combo.theme}+${combo.density} (Overview)`,
      );
    }

    await auditor.assertClean(page);
  });
});
