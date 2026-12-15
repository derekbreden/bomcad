/**
 * Wave 3B Live-Server Playwright E2E — Customer 6: Nordhavn Marine Propulsion (`NHP` Client `300`)
 *
 * Imports a real non-BKQ `SAPHANADB.*` SQLite mirror via `IntegrationsImportView` (`source_kind: "sqlite"`,
 * `mandt: "300"`, `mask_pii: true` — NEVER `bkq_fixture`) and exercises ALL 5 employees live:
 * - **Sven** (`IntegrationsImportView` + `Sidebar`): `NHP · MANDT 300`, coverage, GDPR exclusion,
 *   custom Z* table pagination (`ZNH_THRUSTER_SPEC` 120 rows), Compare vs Source & Reset Snapshot.
 * - **Katrin** (`SalesCpqView`): live Nordhavn marine thruster orders (`VKORG != BUKRS`, `EUR`/`NOK`, `VBRK`/`FPLA`).
 * - **Tomasz** (`PlanningApsView` + `InventoryRemnantsView`): live `ekbe_timeline` & `subcontract_summary`
 *   (zero React crash / zero `[object Object]`), `LQUA`/`EQUI`/`AFIH`/`EBAN`/`PLAF`/`PBIM`, live MMBE.
 * - **Miriam** (`ReportsCpaView`): live `DE10` `0L`/`2L` dual-ledger, Treasury (`FEBKO`/`FEBEP`/`REGUH`/
 *   `FQM_FLOW`/`T007A`/`T001B`/`T009`), and Change Audit (`CDHDR`/`CDPOS` with PII-masked IBAN).
 * - **Henrik** (`PartsStageView` + `ChangesEcoView` + `PropertiesInspector`): live Nordhavn PLM materials,
 *   DMS (`DRAW`), Classification (`AUSP`), `QMEL`, `AENR` ECM, and live `GET /hana/lineage/material/NHP-AZI-3500`!
 *
 * ZERO `page.route` API mocking — hits real compiled `bomcad serve`!
 */

import { expect, test } from "@playwright/test";
import {
  attachLiveAuditor,
  captureVisualProof,
  startLiveBomcadServer,
  type LiveBomcadServer,
} from "./helpers/liveServer";
import { writeNordhavnSqliteFixture } from "./helpers/nordhavnFixture";

test.use({ video: "off" });

const FORBIDDEN_BKQ_TOKENS = [
  "BKQ",
  "BK-ACT-4000",
  "BK-HSG-400",
  "BK-VALVE-BODY-316",
  "BK-SEAL-VITON-80",
  "ZBK_ATEX_CERT_LOG",
  "ZBK_ECO_REDLINE",
  "5000000412",
  "0000501887",
];

function assertZeroBkqLeakage(text: string, surface: string) {
  for (const token of FORBIDDEN_BKQ_TOKENS) {
    expect(text, `${surface} leaked hardcoded BKQ token '${token}'`).not.toContain(token);
  }
  expect(text, `${surface} must never render [object Object]`).not.toContain("[object Object]");
}

test.describe("Live E2E 06 — Nordhavn Marine Propulsion (NHP MANDT 300) All 5 Employees", () => {
  let server: LiveBomcadServer;

  test.beforeAll(async () => {
    server = await startLiveBomcadServer();
  });

  test.afterAll(async () => {
    await server?.stop();
  });

  test("imports NHP MANDT 300 via HANA UI and verifies Sven, Katrin, Tomasz, Miriam, and Henrik live", async ({
    page,
  }) => {
    const tenant = "nordhavn-nhp";
    await server.createTenant({
      slug: tenant,
      legal_name: "Nordhavn Marine Propulsion GmbH & Co. KG",
      company_code: "DE10",
      business_profile: "enterprise_mfg",
      currency: "EUR",
      fiscal_year_start_month: 4,
      country_iso2: "DE",
    });

    // Write real SAPHANADB.* SQLite mirror inside the server's workspace root
    const fixture = writeNordhavnSqliteFixture(server.workspaceDir, "nhp_saphanadb_300.sqlite", "SAPHANADB");

    const auditor = attachLiveAuditor(page, {
      // Before HANA import completes, initial coverage/compare/search probes on empty tenant return 404.
      allowHttpStatuses: [
        { urlPattern: /\/hana\/(coverage|compare-source|search-extensions)/, status: 404 },
      ],
    });

    // =========================================================================
    // 1. SVEN — IntegrationsImportView: Import NHP MANDT 300 via UI, Coverage,
    //    GDPR Exclusion, Custom Z* Pagination, Compare vs Source & Reset Snapshot
    // =========================================================================
    await server.authenticatePage(page, `#tenants/${tenant}/operations/integrations`);
    await expect(page.getByRole("heading", { name: /Integrations & Migration Import/i })).toBeVisible();

    await page.getByTestId("hana-sandbox-tab").click();
    await expect(page.getByTestId("hana-setup-empty-card")).toBeVisible();

    await page.getByTestId("hana-connect-open-btn").click();
    const connectDrawer = page.getByTestId("hana-connect-drawer");
    await expect(connectDrawer).toBeVisible();

    await connectDrawer.getByTestId("hana-source-kind-select").selectOption("sqlite");
    await connectDrawer.getByTestId("hana-source-path-input").fill(fixture.dbPath);
    await connectDrawer.locator("#hana-schema-input").fill(fixture.schema);
    await connectDrawer.getByTestId("hana-mandt-input").fill(fixture.mandt);
    await connectDrawer.locator("#hana-asof-input").fill(fixture.asOfDate);

    const [importRes] = await Promise.all([
      page.waitForResponse(
        (res) => res.url().includes(`/tenants/${tenant}/hana/import`) && res.request().method() === "POST",
      ),
      connectDrawer.getByTestId("hana-commit-sync-btn").click(),
    ]);
    expect(importRes.status()).toBe(200);
    await expect(connectDrawer).toBeHidden();

    // Verify dynamic Sidebar badges (`NHP · MANDT 300` + `PII MASKED`)
    await expect(page.getByTestId("sidebar-hana-mandt")).toHaveText(/NHP\s*·\s*MANDT\s*300/i);
    await expect(page.getByTestId("sidebar-pii-masked")).toHaveText(/PII MASKED/i);

    // Verify live Coverage Scorecard & GDPR exclusion (zero GDPR secrets, zero BKQ!)
    const scorecard = page.getByTestId("hana-coverage-scorecard");
    await expect(scorecard).toBeVisible();
    await expect(scorecard).toContainText("MANDT=300");

    // Verify backend coverage payload explicitly excludes GDPR HR/Security tables (PA0009, etc.)
    const covData = await server.apiFetch<{
      mandt?: string;
      tables_excluded_gdpr?: Array<{ sap_table?: string } | string>;
      excluded_clients?: string[];
      other_client_rows_left_out?: number;
    }>(`/tenants/${tenant}/hana/coverage`);
    expect(covData.mandt).toBe("300");
    expect((covData.other_client_rows_left_out ?? 0)).toBeGreaterThan(0);
    const gdprList = (covData.tables_excluded_gdpr ?? []).map((t) =>
      typeof t === "string" ? t : t.sap_table ?? "",
    );
    expect(gdprList).toContain("PA0009");
    expect(gdprList).toContain("PA0002");
    expect(gdprList).toContain("PCL2");

    const svenBodyText = await page.locator("main.main-pane").innerText();
    assertZeroBkqLeakage(svenBodyText, "Sven HANA Coverage");
    for (const secret of fixture.forbiddenGdprSecrets) {
      expect(svenBodyText).not.toContain(secret);
    }

    // Verify custom table pagination (`ZNH_THRUSTER_SPEC`, 120 rows -> 50/page)
    await page.getByRole("button", { name: /Preserved Raw \/ Z\*/i }).click();
    const inspectZBtn = page.getByTestId("inspect-custom-table-ZNH_THRUSTER_SPEC");
    await expect(inspectZBtn).toBeVisible();
    await inspectZBtn.click();

    const customDrawer = page.getByTestId("hana-custom-table-drawer");
    await expect(customDrawer).toBeVisible();
    await expect(customDrawer.getByText(/Showing 1–50 of 120 rows/i)).toBeVisible();
    await customDrawer.getByRole("button", { name: /^Next$/ }).click();
    await expect(customDrawer.getByText(/Showing 51–100 of 120 rows/i)).toBeVisible();
    await customDrawer.getByRole("button", { name: /^Next$/ }).click();
    await expect(customDrawer.getByText(/Showing 101–120 of 120 rows/i)).toBeVisible();
    await customDrawer.getByRole("button", { name: /Close/i }).first().click();
    await expect(customDrawer).toBeHidden();

    // Capture crisp Coverage screenshot before mutating/resetting
    const covShot = await captureVisualProof(page, "06-nordhavn-hana", "coverage");
    expect(covShot).toContain("06-nordhavn-hana-coverage.png");

    // Verify live Compare vs Source catches real variance & Reset Snapshot restores 0.00!
    await expect(page.getByTestId("hana-compare-source")).toContainText(/Ingestion Variance:\s*0\.00/i);

    await server.apiFetch(`/tenants/${tenant}/finance/journal`, {
      method: "POST",
      body: {
        company: "DE10",
        entry_id: "JE-NHP-E2E-MUT-01",
        date: "2026-06-15",
        reference: "E2E-SBX",
        memo: "Live sandbox mutation to verify Compare vs Source & Reset Snapshot",
        lines: [
          { account: "120000", debit: "15000.00", memo: "Cash test" },
          { account: "400000", credit: "15000.00", memo: "Revenue test" },
        ],
      },
    });

    const [cmpMutRes] = await Promise.all([
      page.waitForResponse(
        (res) => res.url().includes(`/tenants/${tenant}/hana/compare-source`) && res.request().method() === "GET",
      ),
      page.getByTestId("hana-recompare-btn").click(),
    ]);
    expect(cmpMutRes.status()).toBe(200);
    await expect(page.getByTestId("hana-compare-source")).toContainText(/NONZERO/i);

    const [resetRes] = await Promise.all([
      page.waitForResponse(
        (res) => res.url().includes(`/tenants/${tenant}/hana/reset-snapshot`) && res.request().method() === "POST",
      ),
      page.getByTestId("hana-reset-snapshot-btn").click(),
    ]);
    expect(resetRes.status()).toBe(200);
    await expect(page.getByTestId("hana-compare-source")).toContainText(/Ingestion Variance:\s*0\.00/i);

    // =========================================================================
    // 2. KATRIN — SalesCpqView: Live Nordhavn Marine Thruster Orders
    //    (`VKORG != BUKRS`, `EUR`/`NOK`, `VBRK`/`FPLA`, zero BKQ_SALES_ORDERS!)
    // =========================================================================
    await page.getByRole("button", { name: /Sales & CPQ/i }).click();
    await expect(page.getByTestId("hana-sales-panel")).toBeVisible();

    const so101Card = page.getByTestId("hana-so-card-0007000101");
    const so102Card = page.getByTestId("hana-so-card-0007000102");
    await expect(so101Card).toBeVisible();
    await expect(so102Card).toBeVisible();
    await expect(so101Card).toContainText("DE10");
    await expect(so101Card).toContainText("EUR");
    await expect(so102Card).toContainText("NO10");
    await expect(so102Card).toContainText("NOK");

    await so101Card.click();
    await expect(page.getByTestId("hana-sales-panel")).toContainText("NHP-AZI-3500");
    await expect(page.getByTestId("hana-sales-panel")).toContainText("Nordic Offshore Shipping ASA");
    // Verify VBRK billing doc & FPLA/FPLT billing plans from live API (note if billing_plans vs billing_plan renders)
    await expect(page.getByTestId("hana-sales-panel")).toContainText("0090005001");

    const katrinText = await page.locator("main.main-pane").innerText();
    assertZeroBkqLeakage(katrinText, "Katrin SalesCpqView");

    // =========================================================================
    // 3. TOMASZ — PlanningApsView + InventoryRemnantsView:
    //    Live `ekbe_timeline` & `subcontract_summary` (ZERO crash / ZERO `[object Object]`),
    //    live `LQUA`/`EQUI`/`AFIH`/`EBAN`/`PLAF`/`PBIM`, live MMBE (zero BK-ACT-4000!)
    // =========================================================================
    await page.getByRole("button", { name: /Planning \(MD04/i }).click();
    await expect(page.getByTestId("hana-mrp-panel")).toBeVisible();

    const procurePanel = page.getByTestId("hana-procure-panel");
    await expect(procurePanel).toBeVisible();
    await expect(page.getByTestId("hana-po-4500900001")).toBeVisible();
    await expect(page.getByTestId("hana-po-4500900002")).toBeVisible();
    // Verify formatted EKBE timeline & subcontract summary (not [object Object]!)
    await expect(procurePanel).toContainText(/5000800001|BWART 101/i);
    await expect(procurePanel).toContainText(/5000800010|541/i);

    const wmPmPanel = page.getByTestId("hana-wm-pm-qm-panel");
    await expect(wmPmPanel).toBeVisible();
    await expect(wmPmPanel).toContainText("A-04-02");
    await expect(wmPmPanel).toContainText("00008005001");
    await expect(wmPmPanel).toContainText("0010050001");
    await expect(wmPmPanel).toContainText("0000400001");
    await expect(wmPmPanel).toContainText("NHP-AZI-3500");

    const tomaszPlanText = await page.locator("main.main-pane").innerText();
    assertZeroBkqLeakage(tomaszPlanText, "Tomasz PlanningApsView");

    // Inventory & Remnants — live HANA MMBE + LQUA
    await page.getByRole("button", { name: /Inventory & Remnants/i }).click();
    const mmbeMatrix = page.getByTestId("hana-mmbe-matrix");
    await expect(mmbeMatrix).toBeVisible();
    await expect(mmbeMatrix).toContainText("NHP-AZI-3500");
    await expect(mmbeMatrix).toContainText("NHP-GEAR-BEVEL");
    await expect(mmbeMatrix).toContainText("NHP-SEAL-VITON");
    await expect(mmbeMatrix).toContainText("A-04-02");

    const tomaszInvText = await page.locator("main.main-pane").innerText();
    assertZeroBkqLeakage(tomaszInvText, "Tomasz InventoryRemnantsView");

    // =========================================================================
    // 4. MIRIAM — ReportsCpaView: Live `DE10` `0L`/`2L` Dual-Ledger,
    //    Treasury (`FEBKO`/`FEBEP`/`REGUH`/`FQM_FLOW`/`T007A`/`T001B`),
    //    and Change Audit (`CDHDR`/`CDPOS` PII-masked IBAN!)
    // =========================================================================
    await page.getByRole("tab", { name: "Books" }).click();
    await page.getByRole("button", { name: /Reports & CPA/i }).click();
    await page.getByTestId("hana-finance-tab").click();

    const hanaFinPanel = page.getByTestId("hana-finance-panel");
    await expect(hanaFinPanel).toBeVisible();

    const coSelect = page.getByTestId("hana-company-select");
    await expect(coSelect).toBeVisible();
    const coOptions = await coSelect.locator("option").allTextContents();
    expect(coOptions.some((o) => o.includes("DE10"))).toBe(true);
    expect(coOptions.some((o) => o.trim() === "2000")).toBe(false);

    // Check 0L -> 2L -> Compare ledgers
    await expect(page.getByTestId("hana-dual-ledger-tb")).toBeVisible();
    await page.getByTestId("ledger-2l-btn").click();
    await expect(page.getByTestId("hana-dual-ledger-tb")).toContainText(/140000|400000/);
    await page.getByTestId("ledger-compare-btn").click();
    await expect(page.getByTestId("hana-dual-ledger-tb")).toBeVisible();

    // Treasury subview (FEBKO/FEBEP/REGUH/FQM_FLOW/T007A/T001B/T009)
    await page.getByTestId("hana-subview-treasury").click();
    const treasuryPanel = page.getByTestId("hana-treasury-panel");
    await expect(treasuryPanel).toBeVisible();
    await expect(treasuryPanel).toContainText("2026-114");
    await expect(treasuryPanel).toContainText("F110A");
    await expect(treasuryPanel).toContainText("FLOW-0001");
    await expect(treasuryPanel).toContainText("TAXDE");
    await expect(treasuryPanel).toContainText("DE10");
    await expect(treasuryPanel).toContainText("V3");

    // Capture crisp Nordhavn Finance / Treasury screenshot!
    const finShot = await captureVisualProof(page, "06-nordhavn-hana", "finance");
    expect(finShot).toContain("06-nordhavn-hana-finance.png");

    // Change Audit subview (CDHDR/CDPOS with PII-masked IBAN & readable ZTERM!)
    await page.getByTestId("hana-subview-change-audit").click();
    const auditPanel = page.getByTestId("hana-change-audit-panel");
    await expect(auditPanel).toBeVisible();
    await expect(auditPanel).toContainText("0000881001");
    await expect(auditPanel).toContainText("NT45");
    await expect(auditPanel).toContainText(/TIBAN\.IBAN|IBAN/i);
    await expect(auditPanel).toContainText(/PII Masked/i);

    const miriamText = await page.locator("main.main-pane").innerText();
    assertZeroBkqLeakage(miriamText, "Miriam ReportsCpaView");
    for (const rawIban of fixture.forbiddenRawIbans) {
      expect(miriamText, `Raw IBAN '${rawIban}' MUST NEVER appear unmasked`).not.toContain(rawIban);
    }

    // =========================================================================
    // 5. HENRIK — PartsStageView + ChangesEcoView + PropertiesInspector:
    //    Live Nordhavn PLM materials/DMS/AUSP/QMEL/ECOs + live `GET /hana/lineage/material/...`!
    // =========================================================================
    await page.getByRole("tab", { name: "Engineering" }).click();
    await page.getByRole("button", { name: /^Parts & 3D/i }).click();
    await expect(page.getByTestId("hana-plm-panel")).toBeVisible();
    await expect(page.getByTestId("hana-dms-card")).toContainText("DWG-AZI-3500");
    await expect(page.getByTestId("hana-ausp-card")).toContainText("1A_SUPER");
    await expect(page.getByTestId("hana-qmel-card")).toContainText("000200009911");

    // Clicking Nordhavn material triggers LIVE `GET /hana/lineage/material/NHP-AZI-3500` in PropertiesInspector!
    const [lineageRes] = await Promise.all([
      page.waitForResponse(
        (res) =>
          res.url().includes(`/tenants/${tenant}/hana/lineage/material/NHP-AZI-3500`) &&
          res.request().method() === "GET",
      ),
      page.locator("table td", { hasText: "NHP-AZI-3500" }).first().click(),
    ]);
    expect(lineageRes.status()).toBe(200);

    const inspector = page.getByTestId("properties-inspector");
    await expect(inspector).toBeVisible();
    await expect(inspector.getByTestId("inspector-record-id")).toHaveText("NHP-AZI-3500");
    const lineageBlock = inspector.getByTestId("inspector-sap-lineage");
    await expect(lineageBlock).toBeVisible();
    await expect(lineageBlock).toContainText("MANDT 300");
    await expect(lineageBlock).toContainText("DNV-1A1-ICE");

    // Capture crisp PLM + Live Lineage Inspector screenshot!
    const plmShot = await captureVisualProof(page, "06-nordhavn-hana", "plm-inspector");
    expect(plmShot).toContain("06-nordhavn-hana-plm-inspector.png");

    const henrikPartsText = await page.locator("main.main-pane").innerText();
    assertZeroBkqLeakage(henrikPartsText, "Henrik PartsStageView");

    // Changes & ECO — live Nordhavn HANA ECM (`ECO-NHP-02`)
    await page.getByRole("button", { name: /Changes & ECO/i }).click();
    const ecmPanel = page.getByTestId("hana-ecm-panel");
    await expect(ecmPanel).toBeVisible();
    await expect(ecmPanel).toContainText("ECO-NHP-02");
    await expect(ecmPanel).toContainText("00006001001");

    const henrikEcoText = await page.locator("main.main-pane").innerText();
    assertZeroBkqLeakage(henrikEcoText, "Henrik ChangesEcoView");

    await auditor.assertClean(page);
  });
});
