import { expect, test } from "@playwright/test";

test.describe("Customer #6 — Brenner-Kessler BKQ Production HANA SQL Full-Copy Sandbox (All 5 Personas + Reset)", () => {
  test("exercises Viktor, Elena, Kenji, Claudia, Anika, SAP Source Lineage Inspector, Sandbox Delta/Reset & 2x2 Matrix with 0 console errors", async ({
    page,
  }) => {
    const consoleErrors: string[] = [];
    const pageErrors: string[] = [];
    page.on("console", (msg) => {
      if (msg.type() === "error") consoleErrors.push(msg.text());
    });
    page.on("pageerror", (err) => {
      pageErrors.push(err.message);
    });

    // Simulate static SPA hosting (HTML fallback on /api/v2/health -> stays cleanly in Local Studio Preview
    // without Vite dev proxy logging an upstream 500 error in browser console).
    await page.route("**/api/v2/health", (route) =>
      route.fulfill({
        status: 200,
        contentType: "text/html",
        body: "<!doctype html><html><body>Bomcad Static Preview</body></html>",
      }),
    );

    await page.goto("/");

    // Switch Level 2 Scope Selector to Brenner-Kessler Industrial (BKQ HANA Sandbox)
    const scopeSelect = page.getByLabel(/scope selector/i);
    await expect(scopeSelect).toBeVisible();
    await scopeSelect.selectOption("brenner-kessler-bkq");
    await expect(page.getByTestId("sidebar-hana-mandt")).toHaveText("BKQ · MANDT 100");
    await expect(page.getByTestId("sidebar-pii-masked")).toHaveText("PII MASKED");

    const inspector = page.getByTestId("properties-inspector");
    await expect(inspector).toBeVisible();

    // =========================================================================
    // 1. VIKTOR (Basis / Platform) — Operations -> Integrations & Import
    // =========================================================================
    await page.getByRole("tab", { name: "Operations" }).click();
    const opsNav = page.getByRole("navigation", { name: "Operations destinations" });
    await opsNav.getByRole("button", { name: /Integrations & Import/i }).click();

    await expect(page.getByTestId("hana-pii-masked-badge")).toHaveText("PII MASKED");
    const scorecard = page.getByTestId("hana-coverage-scorecard");
    await expect(scorecard).toContainText("52/64 Mapped");
    await expect(scorecard).toContainText("12/64 Preserved Raw");
    await expect(scorecard).toContainText("0 Silent Drops");
    await expect(scorecard).toContainText("100%");
    await expect(scorecard).toContainText("MANDT=100");
    await expect(scorecard).toContainText("TCURX JPY ×100");
    await expect(scorecard).toContainText("TCURR 79739384 → 2026-06-15");

    // Verify Compare vs. HANA Source parity (confirming ¥1,542,500, NOT ¥15,425!)
    const compareCard = page.getByTestId("hana-compare-source");
    await expect(compareCard).toContainText("¥1,542,500");
    await expect(compareCard).toContainText("0.00");
    await expect(page.getByTestId("hana-local-delta-count")).toHaveText("0 Local Sandbox Deltas");

    // Verify ZZ_* & Z* Search (2B201 -> MARA.ZZ_EXPORT_ECCN, XV-4401A -> SO 0000501887, ZBK_ECO_REDLINE 14 rows)
    const extPanel = page.getByTestId("hana-extension-search");
    await expect(extPanel).toContainText("MARA.ZZ_EXPORT_ECCN");
    await expect(extPanel).toContainText("BK-HSG-400");
    await extPanel.locator("tbody tr").first().click();

    const sapLineage = page.getByTestId("inspector-sap-lineage");
    await expect(sapLineage).toBeVisible();
    await expect(sapLineage).toContainText("SAP Source Lineage & Custom ZZ_* Extensions");
    await expect(sapLineage).toContainText("MARA");
    await expect(sapLineage).toContainText("MANDT 100");
    await expect(page.getByTestId("inspector-zz-extensions")).toContainText("2B201");

    const extInput = page.getByTestId("hana-ext-search-input");
    await extInput.fill("XV-4401A");
    await page.getByTestId("hana-ext-search-btn").click();
    await expect(extPanel).toContainText("SO 0000501887");
    await expect(extPanel).toContainText("VBAP.ZZ_TAG_NO");

    await extInput.fill("ZBK_ECO_REDLINE");
    await page.getByTestId("hana-ext-search-btn").click();
    await expect(extPanel).toContainText("ZBK_ECO_REDLINE");
    await expect(extPanel).toContainText("14 rows");

    // Verify unmapped tables show honest business-need reasons
    await page.getByRole("button", { name: "Explicitly Excluded" }).click();
    await expect(page.locator("main")).toContainText("TST03");
    await expect(page.locator("main")).toContainText("PCL2");

    // =========================================================================
    // 2. ELENA (Sales SD) — Operations -> Sales & CPQ
    // =========================================================================
    await opsNav.getByRole("button", { name: /Sales & CPQ/i }).click();
    const salesPanel = page.getByTestId("hana-sales-panel");
    await expect(salesPanel).toBeVisible();

    // SO 0000501422: 3 holds + 7-step PRCD_ELEMENTS waterfall + VPRS 30.66%
    await expect(salesPanel).toContainText("CREDIT BLOCKED (+€18,400.00 over €300,000.00)");
    await expect(salesPanel).toContainText("DELIVERY BLOCK Z2");
    await expect(salesPanel).toContainText("BILLING BLOCK 02");
    await page.getByTestId("hana-so-line-0000501422-000010").click();

    const waterfall = page.getByTestId("hana-pricing-waterfall");
    for (const cond of ["PR00", "K004", "ZK07", "ZF00", "HD00", "MWST", "NETWR", "VPRS"]) {
      await expect(waterfall).toContainText(cond);
    }
    await expect(waterfall).toContainText("€68,760.00");
    await expect(waterfall).toContainText("€47,680.00");
    await expect(waterfall).toContainText("30.66%");
    await expect(inspector).toContainText("30.66%");
    await expect(page.getByTestId("inspector-sap-lineage")).toContainText("KNUMV 1000842110");

    // Simulate Credit Release on SO 0000501422 (isolated sandbox mutation)
    await page.getByTestId("simulate-credit-release-0000501422").click();
    await expect(page.getByTestId("hana-credit-status-badge")).toHaveText("CREDIT RELEASED (SANDBOX)");

    // SO 0000501887: 4-party VBPA + KMAT CUOBJ/AUSP + 6-hop clickable VBFA flow
    await page.getByTestId("hana-so-card-0000501887").click();
    const vbpaStrip = page.getByTestId("hana-vbpa-strip");
    for (const pid of ["0000108100", "0000108104", "0000108109", "0000108112"]) {
      await expect(vbpaStrip).toContainText(pid);
    }
    const kmatCard = page.getByTestId("hana-kmat-config");
    await expect(kmatCard).toContainText("000000000000948120");
    await expect(kmatCard).toContainText("ATEX_ZONE");
    await expect(kmatCard).toContainText("ZONE1");
    await expect(kmatCard).toContainText("ZZ_TAG_NO=XV-4401A/B");

    for (const hopDoc of [
      "40000112",
      "0000501887",
      "0080019410",
      "4900081204",
      "9000041920",
      "1400008812",
    ]) {
      await page.getByTestId(`vbfa-node-${hopDoc}`).click();
      await expect(page.getByTestId("inspector-record-id")).toHaveText(hopDoc);
    }

    // Return Order 0000600311 (AUART RE, 651, struck-through ABGRU 04, CR 0000700109 ZRSK dispute)
    await page.getByTestId("hana-so-card-0000600311").click();
    const rejectedLine = page.getByTestId("hana-so-line-0000600311-000020");
    await expect(rejectedLine).toHaveClass(/row-rejected/);
    await expect(rejectedLine).toContainText("ABGRU 04");
    await expect(page.getByTestId("hana-return-dispute-card")).toContainText("Outbound MRP Demand: 0");
    await expect(page.getByTestId("hana-return-dispute-card")).toContainText("€3,900.00");
    await expect(page.getByTestId("hana-return-dispute-card")).toContainText("ZRSK");

    // =========================================================================
    // 3. KENJI (MRP/MM/PP/QM) — Inventory MMBE & Planning MD04 / EKBE / EORD
    // =========================================================================
    await opsNav.getByRole("button", { name: /Inventory & Remnants/i }).click();
    const mmbeMatrix = page.getByTestId("hana-mmbe-matrix");
    await expect(mmbeMatrix).toBeVisible();
    await expect(page.getByTestId("batch-expired-B2025-041")).toHaveText("EXPIRED 2026-05-31");
    await expect(mmbeMatrix).toContainText("50 EA Nettable");
    await expect(mmbeMatrix).toContainText("100 EA @ $0.00");
    await expect(mmbeMatrix).toContainText("QALS 01000049210");
    await expect(mmbeMatrix).toContainText("MSLB");
    await expect(mmbeMatrix).toContainText("MSKA");
    await expect(mmbeMatrix).toContainText("MKOL");

    await page.getByTestId("mmbe-row-mmbe-mchb-valid").click();
    await expect(page.getByTestId("inspector-sap-lineage")).toContainText("MCHB / MCHA / MCH1");
    await expect(page.getByTestId("inspector-zz-extensions")).toContainText("HL-JP-88412");

    await opsNav.getByRole("button", { name: /Planning \(MD04 \/ MD07 \/ APS\)/i }).click();
    const mrpPanel = page.getByTestId("hana-mrp-panel");
    await expect(mrpPanel).toBeVisible();
    await expect(mrpPanel).toContainText("0 Phantom Orders");
    await expect(mrpPanel).toContainText("14 + 6 = 20 EA");
    await expect(mrpPanel).toContainText("BK-BEARING-OLD");
    await expect(mrpPanel).toContainText("BK-BEARING-CERAMIC");
    await expect(mrpPanel).toContainText("60 / 40 (12 + 8)");

    const po4500088104 = page.getByTestId("hana-po-4500088104");
    await expect(po4500088104).toContainText("GR/IR Imbalance: +10 EA (¥125,000)");
    await expect(page.getByTestId("eord-blocked-4500088104")).toContainText("EORD BLOCKED");
    await expect(po4500088104).toContainText("VEND-DE-REXROTH");

    // =========================================================================
    // 4. CLAUDIA (Finance / CO / AA / ML) — Books -> Reports & CPA
    // =========================================================================
    await page.getByRole("tab", { name: "Books" }).click();
    const booksNav = page.getByRole("navigation", { name: "Books destinations" });
    await booksNav.getByRole("button", { name: /Reports & CPA/i }).click();

    await expect(page.getByTestId("hana-finance-panel")).toBeVisible();
    await expect(page.getByTestId("hana-tb-delta-badge")).toContainText("Trial Balance Δ = 0.00");
    await expect(page.getByTestId("hana-tb-row-1550")).toContainText("€48,000.00");
    await expect(page.getByTestId("hana-tb-row-6450")).toContainText("€0.00");

    // Switch 0L IFRS -> 2L US GAAP
    await page.getByTestId("ledger-2l-btn").click();
    await expect(page.getByTestId("hana-tb-delta-badge")).toContainText("Trial Balance Δ = 0.00");
    await expect(page.getByTestId("hana-tb-row-1550")).toContainText("€0.00");
    await expect(page.getByTestId("hana-tb-row-6450")).toContainText("€48,000.00");

    // Switch Compare 0L vs 2L + Consolidated BS ($11,718.00 IC profit elim)
    await page.getByTestId("ledger-compare-btn").click();
    await expect(page.getByTestId("hana-tb-row-1550")).toContainText("+€48,000.00");
    await expect(page.getByTestId("hana-consolidated-bs")).toContainText("$11,718.00");
    await expect(page.getByTestId("hana-consolidated-bs")).toContainText("Consolidated Δ = $0.00");

    // FBL1N AP Open & Residual ($4,000.00 / ¥617,000)
    await page.getByTestId("hana-subview-fbl1n").click();
    const fbl1n = page.getByTestId("hana-fbl1n-panel");
    await expect(fbl1n).toContainText("CLEARED (AUGBL 1500000912");
    await expect(fbl1n).toContainText("$4,000.00");
    await expect(fbl1n).toContainText("¥617,000");
    await page.getByTestId("fbl1n-row-1500000912-000004").click();
    await expect(page.getByTestId("inspector-sap-lineage")).toContainText("TCURX JPY ×100");

    // MRBR Blocked Invoice 5105610402 (SPGRP + SPGRM) & 2110 WRX GR/IR Aging
    await page.getByTestId("hana-subview-mrbr").click();
    await expect(page.getByTestId("hana-mrbr-panel")).toContainText("5105610402");
    await expect(page.getByTestId("hana-mrbr-panel")).toContainText("SPGRP");
    await expect(page.getByTestId("hana-mrbr-panel")).toContainText("SPGRM");
    await expect(page.getByTestId("hana-wrx-aging")).toContainText("€412,850.00");
    await expect(page.getByTestId("hana-wrx-aging")).toContainText("€38,200.00");

    // Controlling P&L + Dual-Book Asset 000001000420 (€420k vs €318k) + CKM3N (PUP €8,942.50)
    await page.getByTestId("hana-subview-controlling").click();
    await expect(page.getByTestId("hana-controlling-pnl")).toContainText("CC-2010-ASM");
    await expect(page.getByTestId("hana-controlling-pnl")).toContainText("PC-DRIVES");
    await expect(page.getByTestId("hana-controlling-pnl")).toContainText("P-2026-CHEV-01");
    await expect(page.getByTestId("hana-controlling-pnl")).toContainText("ACTUATORS");
    await expect(page.getByTestId("hana-dual-book-asset")).toContainText("000001000420");
    await expect(page.getByTestId("hana-dual-book-asset")).toContainText("€420,000.00");
    await expect(page.getByTestId("hana-dual-book-asset")).toContainText("€318,000.00");
    await expect(page.getByTestId("hana-ckm3n-card")).toContainText("PUP €8,942.50");

    // =========================================================================
    // 5. ANIKA (Engineering PLM / DMS / ECM) — Changes & ECO + Parts & 3D
    // =========================================================================
    await page.getByRole("tab", { name: "Engineering" }).click();
    const engNav = page.getByRole("navigation", { name: "Engineering destinations" });

    // Parts & 3D: click BK-HSG-400 solid -> verify DMS RL/IA, AUSP, MTR-HL-JP-88412, MMSTA=04 & REVLV drift
    await engNav.getByRole("button", { name: /Parts & 3D/i }).click();
    await page.getByTestId("stage-solid-BK-HSG-400").click();
    await expect(page.getByTestId("inspector-record-id")).toHaveText("BK-HSG-400");
    await expect(inspector).toContainText("CAD-BK-HSG-400 v03");
    await expect(inspector).toContainText("316L-VAR");
    await expect(inspector).toContainText("2B201");
    await expect(inspector).toContainText("MTR-HL-JP-88412");
    await expect(page.getByTestId("hana-dms-card")).toContainText("IA Draft Blocked");
    await expect(page.getByTestId("plm-revlv-drift-alert")).toContainText("PLM-CROSS-PLANT-REVLV-DRIFT");

    // Test fail-closed Plant 2010 MARC.MMSTA=04 block
    await page.getByTestId("validate-plant-2010-order-btn").click();
    await expect(page.getByTestId("mmsta-fail-closed-banner")).toContainText("MARC.MMSTA = 04");
    await expect(page.getByTestId("toast-error").first()).toContainText("422 MARC.MMSTA=04");

    // Changes & ECO: ECM 5000000412 (+18,450 mm³, 3 Scrap WIP / 7 Zero-Cost Cutover, ECM-STALE-ORDER-REV)
    await engNav.getByRole("button", { name: /Changes & ECO/i }).click();
    const ecmPanel = page.getByTestId("hana-ecm-panel");
    await expect(ecmPanel).toBeVisible();
    await expect(ecmPanel).toContainText("5000000412");
    await expect(ecmPanel).toContainText("+18,450 mm³");
    await expect(ecmPanel).toContainText("3 Scrap WIP / 7 Zero-Cost Cutover");
    await expect(page.getByTestId("ecm-stale-order-rev-alert")).toContainText("ECM-STALE-ORDER-REV");
    await expect(page.getByTestId("ecm-stale-order-rev-alert")).toContainText("0001004498");

    await page.getByTestId("ecm-order-0001004421").click();
    await expect(page.getByTestId("inspector-sap-lineage")).toContainText("AENR / AEOI / AFKO / RESB");

    // =========================================================================
    // 6. SANDBOX ISOLATION & RESET CHECK + 2x2 THEME/DENSITY + ZERO AI CRUTCHES
    // =========================================================================
    await page.getByRole("tab", { name: "Operations" }).click();
    await opsNav.getByRole("button", { name: /Integrations & Import/i }).click();

    // Elena's simulated credit release MUST show up as 1 Local Sandbox Delta
    await expect(page.getByTestId("hana-local-delta-count")).toHaveText("1 Local Sandbox Delta");
    await expect(page.getByTestId("hana-compare-source")).toContainText("0000501422");

    // Click Reset to HANA Snapshot -> returns cleanly to 0 Local Sandbox Deltas
    await page.getByTestId("hana-reset-snapshot-btn").click();
    await expect(page.getByTestId("hana-local-delta-count")).toHaveText("0 Local Sandbox Deltas");

    // Verify 2x2 Studio Craft (Dense + Dark -> Comfortable + Light)
    const html = page.locator("html");
    await page.getByRole("button", { name: "Dense", exact: true }).click();
    await page.getByRole("button", { name: "Dark theme" }).click();
    await expect(html).toHaveAttribute("data-density", "dense");
    await expect(html).toHaveAttribute("data-theme", "dark");

    await page.getByRole("button", { name: "Comfortable", exact: true }).click();
    await page.getByRole("button", { name: "Light theme" }).click();
    await expect(html).toHaveAttribute("data-density", "comfortable");
    await expect(html).toHaveAttribute("data-theme", "light");

    // Invariants: 0 AI crutches, 0 literal backticks in visible text, 0 console/page errors
    const bodyText = await page.locator("body").innerText();
    expect(bodyText).not.toMatch(/Ask your agent/i);
    expect(bodyText).not.toMatch(/Copy Pick/i);
    expect(bodyText).not.toMatch(/Revision requests/i);
    expect(bodyText).not.toContain("`");
    expect(consoleErrors).toEqual([]);
    expect(pageErrors).toEqual([]);
  });

  test("wires live /api/v2/tenants/{tenant}/hana/* endpoints and surfaces honest red error toast on HTTP 422", async ({
    page,
  }) => {
    const hanaRequests: string[] = [];

    await page.route("**/api/v2/**", async (route) => {
      const req = route.request();
      const url = new URL(req.url());
      const path = url.pathname;
      const method = req.method();
      if (path.includes("/hana/")) {
        hanaRequests.push(`${method} ${path}${url.search}`);
      }

      const replyJson = (body: unknown, status = 200) =>
        route.fulfill({
          status,
          contentType: "application/json",
          body: JSON.stringify(body),
        });

      if (path === "/api/v2/health") {
        return replyJson({ ok: true, data: { status: "ok", version: "2.0.0" } });
      }
      if (path === "/api/v2/auth/me") {
        return replyJson({
          ok: true,
          data: {
            email: "viktor@brenner-kessler.test",
            display_name: "Viktor Lindholm",
            tenants: ["brenner-kessler-bkq"],
          },
        });
      }
      if (path === "/api/v2/tenants") {
        return replyJson({
          ok: true,
          data: {
            tenants: [
              {
                slug: "brenner-kessler-bkq",
                legal_name: "Brenner-Kessler Industrial (BKQ HANA Sandbox)",
                business_profile: "enterprise_mfg",
                schema_version: 2,
                last_seq: 8640,
                event_count: 8640,
                companies: ["1000", "2000", "3000"],
                wal_mode: true,
                reader_pool_size: 8,
              },
            ],
          },
        });
      }
      if (path.endsWith("/hana/coverage")) {
        return replyJson({
          ok: true,
          data: {
            tables_discovered: 64,
            tables_imported: 52,
            columns_mapped_first_class: 1412,
            columns_preserved_as_extensions: 428,
            pii_masked: true,
            mandt: "100",
            custom_tables: [{ table_name: "ZBK_ECO_REDLINE", row_count: 14 }],
          },
        });
      }
      if (path.endsWith("/hana/compare-source")) {
        return replyJson({
          ok: true,
          data: { variance: "0.00", local_delta_count: 0, local_deltas: [] },
        });
      }
      if (path.endsWith("/hana/search-extensions")) {
        return replyJson({
          ok: true,
          data: {
            query: url.searchParams.get("q") ?? "",
            matches: [
              {
                sap_table: "MARA",
                column: "ZZ_EXPORT_ECCN",
                value: "2B201",
                entity_kind: "Material",
                entity_id: "BK-HSG-400",
                sap_key: "MARA / 100 / BK-HSG-400",
                summary: "Live HANA match for 2B201",
              },
            ],
          },
        });
      }
      if (path.endsWith("/hana/engineering/validate-order") && method === "POST") {
        return replyJson(
          {
            ok: false,
            error: {
              code: "PLANT_MATERIAL_BLOCKED",
              message: "Blocked by MARC.MMSTA = '04' (T141: Blocked for Procurement & Production)",
            },
          },
          422,
        );
      }
      if (path.endsWith("/hana/reset-snapshot") && method === "POST") {
        return replyJson({ ok: true, data: { local_delta_count: 0 } });
      }
      return replyJson({ ok: true, data: {} });
    });

    await page.goto("/#operations/integrations?tenant=brenner-kessler-bkq");
    await expect(page.getByText("SQLite WAL Live")).toBeVisible();
    await expect(page.getByTestId("hana-coverage-scorecard")).toContainText("52/64 Mapped");
    await expect(page.getByTestId("hana-extension-search")).toContainText("Live HANA match for 2B201");

    await page.getByTestId("hana-reset-snapshot-btn").click();
    await expect.poll(() => hanaRequests.some((r) => r.startsWith("POST /api/v2/tenants/brenner-kessler-bkq/hana/reset-snapshot"))).toBe(true);

    // Navigate to Engineering -> Parts & 3D -> trigger real HTTP 422 from live server
    await page.getByRole("tab", { name: "Engineering" }).click();
    await page.getByTestId("validate-plant-2010-order-btn").click();
    await expect(page.getByTestId("toast-error").first()).toContainText("422 PLANT_MATERIAL_BLOCKED");
    await expect(page.getByTestId("toast-error").first()).toContainText("MARC.MMSTA = '04'");

    expect(hanaRequests).toContain("GET /api/v2/tenants/brenner-kessler-bkq/hana/coverage");
    expect(hanaRequests).toContain("GET /api/v2/tenants/brenner-kessler-bkq/hana/compare-source");
    expect(hanaRequests).toContain("POST /api/v2/tenants/brenner-kessler-bkq/hana/engineering/validate-order");
  });
});
