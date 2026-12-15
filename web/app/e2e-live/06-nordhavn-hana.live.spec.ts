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

test.describe("Nordhavn Marine Propulsion", () => {
  let server: LiveBomcadServer;

  test.beforeAll(async () => {
    server = await startLiveBomcadServer();
  });

  test.afterAll(async () => {
    await server?.stop();
  });

  test("imports SAP client 300 and traces its sales, planning, finance and engineering records", async ({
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

    const fixture = writeNordhavnSqliteFixture(server.workspaceDir, "nhp_saphanadb_300.sqlite", "SAPHANADB");

    const auditor = attachLiveAuditor(page, {
      // Before HANA import completes, initial coverage/compare/search probes on empty tenant return 404.
      allowHttpStatuses: [
        { urlPattern: /\/hana\/(coverage|compare-source|search-extensions)/, status: 404 },
      ],
    });

    // Sven checks what the import includes, omits and masks.
    await server.authenticatePage(page, `#tenants/${tenant}/operations/integrations`);
    await expect(page.getByRole("heading", { name: /Integrations & Migration Import/i })).toBeVisible();

    await page.getByTestId("hana-sandbox-tab").click();
    await expect(page.getByTestId("hana-setup-empty-card")).toBeVisible();

    await page.getByRole("button", { name: "Connect SAP", exact: true }).click();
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

    await expect(page.getByTestId("sidebar-hana-mandt")).toHaveText(/NHP\s*·\s*MANDT\s*300/i);
    await expect(page.getByTestId("sidebar-pii-masked")).toHaveText("Personal data masked");

    await expect(page.getByText(/Reading SAP system NHP, client 300/)).toBeVisible();
    await expect(page.getByTestId("hana-pii-masked-badge")).toContainText("bank and tax numbers are masked");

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

    await page.getByRole("button", { name: "Your own tables" }).click();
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

    const covShot = await captureVisualProof(page, "06-nordhavn-hana", "coverage");
    expect(covShot).toContain("06-nordhavn-hana-coverage.png");

    // A journal entry changes only the imported copy. Resetting restores the source totals.
    await expect(page.getByTestId("hana-local-delta-count")).toHaveText("Every total matches");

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
    await expect(page.getByTestId("hana-local-delta-count")).toHaveText("Some totals differ");
    await page.getByRole("button", { name: "More SAP actions" }).click();

    const [resetRes] = await Promise.all([
      page.waitForResponse(
        (res) => res.url().includes(`/tenants/${tenant}/hana/reset-snapshot`) && res.request().method() === "POST",
      ),
      page.getByTestId("hana-reset-snapshot-btn").click(),
    ]);
    expect(resetRes.status()).toBe(200);
    await expect(page.getByTestId("hana-local-delta-count")).toHaveText("Every total matches");

    // Katrin’s two sales organizations use different currencies.
    await page.getByTestId("studio-orders").click();
    await expect(page.getByTestId("hana-sales-panel")).toBeVisible();

    const so101Card = page.getByTestId("hana-so-card-0007000101");
    const so102Card = page.getByTestId("hana-so-card-0007000102");
    await expect(so101Card).toBeVisible();
    await expect(so102Card).toBeVisible();
    await expect(so101Card).toContainText("DE10");
    await expect(so101Card).toContainText("€1,200,000.00");
    await expect(so102Card).toContainText("NO10");
    await expect(so102Card).toContainText(/NOK\s*425,000\.00/);

    await so101Card.click();
    await page.getByRole("button", { name: "Close Properties Inspector" }).click();
    await expect(page.getByTestId("hana-sales-panel")).toContainText("NHP-AZI-3500");
    await expect(page.getByTestId("hana-sales-panel")).toContainText("Nordic Offshore Shipping ASA");
    await expect(page.getByTestId("hana-sales-panel")).toContainText("0090005001");

    const katrinText = await page.locator("main.main-pane").innerText();
    assertZeroBkqLeakage(katrinText, "Katrin SalesCpqView");

    // Tomasz checks purchasing history, subcontracting and warehouse stock.
    await page.getByTestId("studio-switcher").click();
    await page.getByTestId("studio-inventory").click();
    await page.getByTestId("sidebar-ops.planning").click();
    await expect(page.getByTestId("hana-mrp-panel")).toBeVisible();

    const procurePanel = page.getByTestId("hana-procure-panel");
    await expect(procurePanel).toBeVisible();
    await expect(page.getByTestId("hana-po-4500900001")).toBeVisible();
    await expect(page.getByTestId("hana-po-4500900002")).toBeVisible();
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

    await page.getByTestId("sidebar-ops.inventory").click();
    const mmbeMatrix = page.getByTestId("hana-mmbe-matrix");
    await expect(mmbeMatrix).toBeVisible();
    await expect(mmbeMatrix).toContainText("NHP-AZI-3500");
    await expect(mmbeMatrix).toContainText("NHP-GEAR-BEVEL");
    await expect(mmbeMatrix).toContainText("NHP-SEAL-VITON");
    await expect(mmbeMatrix).toContainText("A-04-02");

    const tomaszInvText = await page.locator("main.main-pane").innerText();
    assertZeroBkqLeakage(tomaszInvText, "Tomasz InventoryRemnantsView");

    // Miriam compares ledgers, treasury and the masked change history.
    await page.getByTestId("studio-switcher").click();
    await page.getByTestId("studio-books").click();
    await page.getByRole("button", { name: /Reports & CPA/i }).click();
    await page.getByTestId("hana-finance-tab").click();

    const hanaFinPanel = page.getByTestId("hana-finance-panel");
    await expect(hanaFinPanel).toBeVisible();

    const coSelect = page.getByTestId("hana-company-select");
    await expect(coSelect).toBeVisible();
    const coOptions = await coSelect.locator("option").allTextContents();
    expect(coOptions.some((o) => o.includes("DE10"))).toBe(true);
    expect(coOptions.some((o) => o.trim() === "2000")).toBe(false);

    await expect(page.getByTestId("hana-dual-ledger-tb")).toBeVisible();
    await page.getByTestId("ledger-2l-btn").click();
    await expect(page.getByTestId("hana-dual-ledger-tb")).toContainText(/140000|400000/);
    await page.getByTestId("ledger-compare-btn").click();
    await expect(page.getByTestId("hana-dual-ledger-tb")).toBeVisible();

    await page.getByTestId("hana-subview-treasury").click();
    const treasuryPanel = page.getByTestId("hana-treasury-panel");
    await expect(treasuryPanel).toBeVisible();
    await expect(treasuryPanel).toContainText("2026-114");
    await expect(treasuryPanel).toContainText("F110A");
    await expect(treasuryPanel).toContainText("FLOW-0001");
    await expect(treasuryPanel).toContainText("TAXDE");
    await expect(treasuryPanel).toContainText("DE10");
    await expect(treasuryPanel).toContainText("V3");

    const finShot = await captureVisualProof(page, "06-nordhavn-hana", "finance");
    expect(finShot).toContain("06-nordhavn-hana-finance.png");

    await page.getByTestId("hana-subview-change-audit").click();
    const auditPanel = page.getByTestId("hana-change-audit-panel");
    await expect(auditPanel).toBeVisible();
    await expect(auditPanel).toContainText("0000881001");
    await expect(auditPanel).toContainText("NT45");
    await expect(auditPanel).toContainText(/TIBAN\.IBAN|IBAN/i);
    const bankChange = auditPanel.getByRole("row", { name: /TIBAN.IBAN/ });
    await expect(bankChange).toContainText("Hidden personal data");
    await expect(bankChange.getByRole("cell", { name: /^DE00-MASK-/ })).toHaveCount(2);

    const miriamText = await page.locator("main.main-pane").innerText();
    assertZeroBkqLeakage(miriamText, "Miriam ReportsCpaView");
    for (const rawIban of fixture.forbiddenRawIbans) {
      expect(miriamText, `Raw IBAN '${rawIban}' MUST NEVER appear unmasked`).not.toContain(rawIban);
    }

    // Henrik traces a part to its source and checks the corresponding change.
    await page.getByTestId("studio-switcher").click();
    await page.getByTestId("studio-cad").click();
    await expect(page.getByTestId("hana-plm-panel")).toBeVisible();
    await expect(page.getByTestId("hana-dms-card")).toContainText("DWG-AZI-3500");
    await expect(page.getByTestId("hana-ausp-card")).toContainText("1A_SUPER");
    await expect(page.getByTestId("hana-qmel-card")).toContainText("000200009911");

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

    const plmShot = await captureVisualProof(page, "06-nordhavn-hana", "plm-inspector");
    expect(plmShot).toContain("06-nordhavn-hana-plm-inspector.png");

    await page.getByRole("button", { name: "Close Properties Inspector" }).click();
    const henrikPartsText = await page.locator("main.main-pane").innerText();
    assertZeroBkqLeakage(henrikPartsText, "Henrik PartsStageView");

    await page.getByTestId("studio-switcher").click();
    await page.getByTestId("studio-bom").click();
    await page.getByTestId("sidebar-eng.eco").click();
    await page.getByTestId("hana-ecm-tab").click();
    const ecmPanel = page.getByTestId("hana-ecm-panel");
    await expect(ecmPanel).toBeVisible();
    await expect(ecmPanel).toContainText("ECO-NHP-02");
    await expect(ecmPanel).toContainText("00006001001");

    const henrikEcoText = await page.locator("main.main-pane").innerText();
    assertZeroBkqLeakage(henrikEcoText, "Henrik ChangesEcoView");

    await auditor.assertClean(page);
  });
});
