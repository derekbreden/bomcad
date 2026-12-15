import * as fs from "node:fs";
import { expect, test, type Page } from "@playwright/test";
import {
  attachLiveAuditor,
  captureVisualProof,
  startLiveBomcadServer,
  type LiveBomcadServer,
} from "./helpers/liveServer";

const TENANT_SLUG = "apex-visual-audit";

async function assertVisualIntegrity(page: Page, label: string): Promise<void> {
  const metrics = await page.evaluate(() => {
    const docEl = document.documentElement;
    const bodyText = document.body.innerText ?? "";
    return {
      innerWidth: window.innerWidth,
      scrollWidth: docEl.scrollWidth,
      bodyScrollWidth: document.body.scrollWidth,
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

    const html = page.locator("html");
    const company = page.getByRole("combobox", { name: "Company scope selector" });
    await server.authenticatePage(page, `#${TENANT_SLUG}/operations/overview`);
    await expect(company).toHaveValue(TENANT_SLUG);
    await expect(page.getByTestId("dock-sync-status")).toHaveText("Saved");

    for (const [width, height] of [[1440, 900], [390, 844]]) {
      await page.setViewportSize({ width, height });
      await page.goto(`${server.url}/#${TENANT_SLUG}/operations/overview`);
      await expect(page.getByRole("heading", { name: "Operations overview" })).toBeVisible();
      await expect(page.getByText(/Apex Fluid & Turbine Co\./i).last()).toBeVisible();
      const mobile = width === 390;
      const account = page.getByRole("button", { name: "Account", exact: true });
      for (const theme of ["light", "dark"]) {
        for (const density of ["comfortable", "dense"]) {
          for (const [setting, value, command] of [
            ["theme", theme, theme === "light" ? "Light appearance" : "Dark appearance"],
            ["density", density, density === "dense" ? "Dense layout" : "Comfortable layout"],
          ]) {
            const attr = `data-${setting}`;
            if (await html.getAttribute(attr) !== value) {
              if (mobile) {
                await account.click();
                await page.getByRole("menuitem", { name: command }).click();
              } else {
                await page.getByTestId(`${setting}-toggle-btn`).click();
              }
            }
            await expect(html).toHaveAttribute(attr, value);
          }
          const label = `${width}x${height} ${theme} ${density}`;
          await assertVisualIntegrity(page, label);
          if ((theme === "light") === (density === "comfortable")) {
            const shot = await captureVisualProof(page, mobile ? "phone" : "visual", `${theme}-${density}`);
            expect(fs.statSync(shot).size).toBeGreaterThan(10_000);
          }
        }
      }

      for (const [studio, route, id] of [
        ["BOM", "engineering/materials", "eng.materials"], ["CAD", "engineering/parts", "eng.parts"],
        ["Books", "books/reports", "books.reports"], ["Work", "work/jobs", "work.jobs"],
        ["Inventory", "operations/inventory", "ops.inventory"], ["Inventory", "operations/planning", "ops.planning"],
        ["Orders", "operations/orders", "ops.sales"], ["Quotes", "operations/quotes", "ops.quotes"],
      ]) {
        await page.goto(`${server.url}/#${TENANT_SLUG}/${route}`);
        const navigation = page.getByRole("button", { name: /Open navigation for Apex Fluid/ });
        if (mobile) {
          await expect(navigation).toContainText(studio);
          await navigation.click();
        }
        await expect(page.getByTestId(`sidebar-${id}`)).toHaveAttribute("aria-current", "page");
        await expect(page.getByTestId("studio-switcher")).toContainText(studio);
        if (mobile) await page.getByTestId(`sidebar-${id}`).click();
        await expect(page.getByRole("main")).not.toBeEmpty();
        if (id === "ops.inventory") {
          await page.getByRole("tab", { name: "Bar Remnants" }).click();
          await expect(page.getByText(/HT-316L-9021/).first()).toBeVisible();
        }
        await assertVisualIntegrity(page, `${width}x${height} ${route}`);
      }
    }
    await auditor.assertClean(page);
  });
});
