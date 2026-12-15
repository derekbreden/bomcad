import { expect, test } from "@playwright/test";

test.describe("Brenner-Kessler SAP sandbox", () => {
  test("trace the imported copy through orders, stock, planning, ledgers and engineering, then reset it", async ({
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

    // The standalone preview has no API. Return its HTML fallback without a dev proxy.
    await page.route("**/api/status", (route) =>
      route.fulfill({
        status: 200,
        contentType: "text/html",
        body: "<!doctype html><html><body>Bomcad Static Preview</body></html>",
      }),
    );

    await page.goto("/");

    await page.getByLabel("Company scope selector").selectOption("brenner-kessler-bkq");
    await expect(page.getByTestId("sidebar-hana-mandt")).toHaveText("BKQ · MANDT 100");
    await expect(page.getByTestId("sidebar-pii-masked")).toHaveText("Personal data masked");

    const inspector = page.getByTestId("properties-inspector");
    const close = inspector.getByRole("button", { name: "Close Properties Inspector" });
    const sapLineage = inspector.getByTestId("inspector-sap-lineage");
    const account = page.getByRole("button", { name: "Account", exact: true });
    await account.click();
    await page.getByRole("switch", { name: "Show SAP transaction codes" }).click();
    await account.click();

    // Viktor checks mapped records, custom fields and what stays in SAP.
    await page.getByTestId("sidebar-ops.integrations").click();
    await expect(page.getByText(/Reading SAP system BKQ, client 100, as of Jun 15, 2026/)).toBeVisible();
    await expect(page.getByTestId("hana-pii-masked-badge")).toContainText("bank and tax numbers are masked");
    const compare = page.getByTestId("hana-compare-source");
    const changes = page.getByTestId("hana-local-delta-count");
    await expect(changes).toHaveText("Every total matches");
    const yen = compare.getByRole("row", { name: /1900004891/ });
    await expect(yen.getByRole("cell", { name: "¥1,542,500" })).toHaveCount(2);
    await expect(yen.getByRole("cell", { name: "—" })).toBeVisible();

    const coverage = page.getByRole("table").filter({ hasText: "Where they are" });
    await expect(coverage.locator("tbody tr")).toHaveCount(17);
    await page.getByRole("button", { name: "Brought in" }).click();
    await expect(coverage.locator("tbody tr")).toHaveCount(11);
    await expect(coverage).toContainText("TCURX / TCURR / TCURF");
    await expect(coverage).toContainText("MSLB / MSKA / MKOL");
    await page.getByRole("button", { name: "Your own tables" }).click();
    await expect(coverage.locator("tbody tr")).toHaveCount(3);
    await expect(coverage.getByRole("row", { name: /ZBK_ECO_REDLINE/ })).toContainText("14");
    await page.getByRole("button", { name: "Left in SAP" }).click();
    await expect(coverage.locator("tbody tr")).toHaveCount(3);
    await expect(coverage.getByRole("row", { name: /TST03/ })).toContainText("Old print jobs");
    await expect(coverage.getByRole("row", { name: /PCL2/ })).toContainText("employee salaries");

    const extPanel = page.getByTestId("hana-extension-search");
    await expect(extPanel).toContainText("MARA.ZZ_EXPORT_ECCN");
    await expect(extPanel).toContainText("BK-HSG-400");
    await expect(extPanel).toContainText("2B201");

    const extInput = page.getByTestId("hana-ext-search-input");
    await extInput.fill("XV-4401A");
    await page.getByTestId("hana-ext-search-btn").click();
    await expect(extPanel).toContainText("SO 0000501887");
    await expect(extPanel).toContainText("VBAP.ZZ_TAG_NO");

    await extInput.fill("ZBK_ECO_REDLINE");
    await page.getByTestId("hana-ext-search-btn").click();
    await expect(extPanel).toContainText("ZBK_ECO_REDLINE");
    await expect(extPanel).toContainText("Change 5000000412");

    // Elena releases the credit hold and traces the made-to-order and return documents.
    await page.getByTestId("studio-orders").click();
    const salesPanel = page.getByTestId("hana-sales-panel");
    await expect(salesPanel).toBeVisible();

    await expect(salesPanel).toContainText("Credit hold: +€18,400.00 over the €300,000.00 limit");
    await expect(salesPanel).toContainText("Delivery block Z2");
    await expect(salesPanel).toContainText("Billing block 02");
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

    await close.click();
    await page.getByTestId("simulate-credit-release-0000501422").click();
    await expect(page.getByTestId("hana-credit-status-badge")).toHaveText("Credit hold released");

    await page.getByTestId("hana-so-card-0000501887").click();
    await close.click();
    const vbpaStrip = page.getByTestId("hana-vbpa-strip");
    for (const pid of ["0000108100", "0000108104", "0000108109", "0000108112"]) {
      await expect(vbpaStrip).toContainText(pid);
    }
    const kmatCard = page.getByTestId("hana-kmat-config");
    await expect(kmatCard).toContainText("000000000000948120");
    await expect(kmatCard).toContainText("ATEX zone");
    await expect(kmatCard).toContainText("Zone 1");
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
      await close.click();
    }

    await page.getByTestId("hana-so-card-0000600311").click();
    await close.click();
    const rejectedLine = page.getByTestId("hana-so-line-0000600311-000020");
    await expect(rejectedLine).toHaveClass(/row-rejected/);
    await expect(rejectedLine).toContainText("Cancelled by the customer");
    await expect(page.getByTestId("hana-return-dispute-card")).toContainText("Outbound MRP Demand: 0");
    await expect(page.getByTestId("hana-return-dispute-card")).toContainText("€3,900.00");
    await expect(page.getByTestId("hana-return-dispute-card")).toContainText("ZRSK");

    // Kenji checks usable batches, order-specific stock and planning decisions.
    await page.getByTestId("studio-switcher").click();
    await page.getByTestId("studio-inventory").click();
    const stock = page.getByTestId("hana-mmbe-matrix");
    await expect(stock.getByTestId("batch-expired-B2025-041")).toHaveText("Expired May 31, 2026");
    await expect(stock.getByRole("row", { name: /In inspection/ })).toContainText("Inspection lot 01000049210");
    for (const [kind, table] of [
      ["At a subcontractor", "MSLB"],
      ["Built for a customer order", "MSKA"],
      ["Supplier's consignment", "MKOL"],
    ]) {
      const row = stock.getByRole("row").filter({ hasText: kind });
      await expect(row).toContainText("Left out");
      if (table === "MKOL") {
        await expect(row).toContainText("100 EA");
        await expect(row).toContainText("$0.00");
      }
      await row.click();
      await expect(sapLineage).toContainText(table);
      await close.click();
    }
    const batch = stock.getByTestId("mmbe-row-mmbe-mchb-valid");
    await expect(batch).toContainText("50 EA");
    await expect(batch).toContainText("Counts");
    await batch.click();
    await expect(sapLineage).toContainText("MCHB");
    await expect(inspector.getByTestId("inspector-zz-extensions")).toContainText("HL-JP-88412");
    await close.click();

    await page.getByTestId("sidebar-ops.planning").click();
    const planning = page.getByTestId("hana-mrp-panel");
    await expect(planning.getByRole("row", { name: /BK-BEARING-OLD/ })).toContainText("Jun 22");
    await expect(planning.getByRole("row", { name: /BK-BEARING-CERAMIC/ })).toContainText("Jul 15");
    await expect(planning.getByRole("row", { name: /BK-PHANTOM-HARNESS/ })).toHaveCount(2);
    await expect(planning.getByRole("row", { name: /BK-CONN-M12/ })).toContainText("Assembled on the line");
    await expect(planning.getByRole("row", { name: /BK-ENC-HEIDEN/ })).toContainText("14 EA");
    await expect(planning.getByRole("row", { name: /BK-ENC-RENISHAW/ })).toContainText("6 EA");
    await expect(planning.getByRole("row", { name: /Supplier quota 60%/ })).toContainText("12 EA");
    await expect(planning.getByRole("row", { name: /Supplier quota 40%/ })).toContainText("8 EA");
    await expect(planning).toContainText("4500088104 was invoiced for 10 more than received");
    const po = planning.getByTestId("hana-po-4500088104");
    await expect(po).toContainText("¥125,000");
    await expect(po).toContainText("Blocked as a source");
    await expect(po).toContainText("VEND-DE-REXROTH");

    // Claudia compares the two ledgers, open supplier items and asset costs.
    await page.getByTestId("studio-switcher").click();
    await page.getByTestId("studio-books").click();
    await page.getByTestId("sidebar-books.reports").click();
    await expect(page.getByTestId("hana-finance-panel")).toBeVisible();
    await expect(page.getByTestId("hana-tb-delta")).toHaveCount(0);
    await expect(page.getByTestId("hana-tb-row-1550")).toContainText("€48,000.00");
    await expect(page.getByTestId("hana-tb-row-6450")).toContainText("€0.00");

    await page.getByTestId("ledger-2l-btn").click();
    await expect(page.getByTestId("hana-tb-delta")).toHaveCount(0);
    await expect(page.getByTestId("hana-tb-row-1550")).toContainText("€0.00");
    await expect(page.getByTestId("hana-tb-row-6450")).toContainText("€48,000.00");

    await page.getByTestId("ledger-compare-btn").click();
    await expect(page.getByTestId("hana-tb-row-1550")).toContainText("+€48,000.00");
    await expect(page.getByTestId("hana-consolidated-bs")).toContainText("$11,718.00");
    await expect(page.getByTestId("hana-consolidated-bs")).toContainText("$3,842,610.00");
    await expect(page.getByTestId("hana-consolidated-bs")).toContainText("Liab $1,491,240.00 + Eq $2,351,370.00");

    await page.getByTestId("hana-subview-fbl1n").click();
    const fbl1n = page.getByTestId("hana-fbl1n-panel");
    await expect(fbl1n).toContainText("CLEARED (AUGBL 1500000912");
    await expect(fbl1n).toContainText("$4,000.00");
    await expect(fbl1n).toContainText("¥617,000");
    await page.getByTestId("fbl1n-row-1500000912-000004").click();
    await expect(sapLineage).toContainText("154.25 yen to the dollar");
    await close.click();

    await page.getByTestId("hana-subview-mrbr").click();
    await expect(page.getByTestId("hana-mrbr-panel")).toContainText("5105610402");
    await expect(page.getByTestId("hana-mrbr-panel")).toContainText("Price €145 higher than the order");
    await expect(page.getByTestId("hana-mrbr-panel")).toContainText("Billed for 10 more than received");
    await expect(page.getByTestId("hana-wrx-aging")).toContainText("€412,850.00");
    await expect(page.getByTestId("hana-wrx-aging")).toContainText("€38,200.00");

    await page.getByTestId("hana-subview-controlling").click();
    await expect(page.getByTestId("hana-controlling-pnl")).toContainText("CC-2010-ASM");
    await expect(page.getByTestId("hana-controlling-pnl")).toContainText("PC-DRIVES");
    await expect(page.getByTestId("hana-controlling-pnl")).toContainText("P-2026-CHEV-01");
    await expect(page.getByTestId("hana-controlling-pnl")).toContainText("ACTUATORS");
    await expect(page.getByTestId("hana-dual-book-asset")).toContainText("000001000420");
    await expect(page.getByTestId("hana-dual-book-asset")).toContainText("€420,000.00");
    await expect(page.getByTestId("hana-dual-book-asset")).toContainText("€318,000.00");
    await expect(page.getByTestId("hana-ckm3n-card")).toContainText("PUP €8,942.50");

    // Anika traces the housing from its CAD model back to the matching custom field.
    await page.getByTestId("studio-switcher").click();
    await page.getByTestId("studio-cad").click();
    await page.getByTestId("stage-solid-BK-HSG-400").click();
    await expect(sapLineage).toContainText("SAP Source Lineage & Custom ZZ_* Extensions");
    await expect(sapLineage).toContainText("MARA");
    await expect(sapLineage).toContainText("MANDT 100");
    await expect(inspector.getByTestId("inspector-zz-extensions")).toContainText("2B201");
    await expect(page.getByTestId("inspector-record-id")).toHaveText("BK-HSG-400");
    await expect(inspector).toContainText("CAD-BK-HSG-400 v03");
    await expect(inspector).toContainText("316L-VAR");
    await expect(inspector).toContainText("MTR-HL-JP-88412");
    await close.click();
    await expect(page.getByTestId("hana-dms-card")).toContainText("IA Draft Blocked");
    const drift = page.getByTestId("plm-revlv-drift-alert");
    await expect(drift).toContainText("Stuttgart (2010) has moved to Rev 03");
    await expect(drift).toContainText("Milwaukee (1010) can still order Rev 01");

    await page.getByTestId("validate-plant-2010-order-btn").click();
    const blocked = page.getByTestId("mmsta-fail-closed-banner");
    await expect(blocked).toContainText("blocked for purchasing and production in plant 2010");
    await expect(blocked).toContainText("MARC.MMSTA 04");

    await page.getByTestId("studio-switcher").click();
    await page.getByTestId("studio-bom").click();
    await page.getByTestId("sidebar-eng.eco").click();
    const ecmPanel = page.getByTestId("hana-ecm-panel");
    await expect(ecmPanel).toBeVisible();
    await expect(ecmPanel).toContainText("5000000412");
    await expect(ecmPanel).toContainText("+18,450 mm³");
    await expect(ecmPanel).toContainText("3 Scrap WIP / 7 Zero-Cost Cutover");
    await expect(page.getByTestId("ecm-stale-order-rev-alert")).toContainText("ECM-STALE-ORDER-REV");
    await expect(page.getByTestId("ecm-stale-order-rev-alert")).toContainText("0001004498");

    await page.getByTestId("ecm-order-0001004421").click();
    await expect(page.getByTestId("inspector-sap-lineage")).toContainText("AENR / AEOI / AFKO / RESB");

    await close.click();

    // The simulated credit release leaves a local change. Resetting restores the hold.
    await page.getByTestId("sidebar-ops.integrations").click();
    await expect(changes).toContainText("1 changed here since the copy");
    await expect(compare).toContainText("0000501422");
    await page.getByRole("button", { name: "More SAP actions" }).click();
    await page.getByTestId("hana-reset-snapshot-btn").click();
    await expect(changes).toHaveText("Every total matches");
    await expect(compare).not.toContainText("0000501422");
    await page.getByTestId("studio-orders").click();
    await expect(page.getByTestId("hana-credit-status-badge")).toContainText("Credit hold: +€18,400.00");

    const html = page.locator("html");
    const density = page.getByTestId("density-toggle-btn");
    const theme = page.getByTestId("theme-toggle-btn");
    await density.click();
    await theme.click();
    await expect(html).toHaveAttribute("data-density", "dense");
    await expect(html).toHaveAttribute("data-theme", "dark");
    await density.click();
    await theme.click();
    await expect(html).toHaveAttribute("data-density", "comfortable");
    await expect(html).toHaveAttribute("data-theme", "light");

    const bodyText = await page.locator("body").innerText();
    expect(bodyText).not.toMatch(/Ask your agent/i);
    expect(bodyText).not.toMatch(/Copy Pick/i);
    expect(bodyText).not.toMatch(/Revision requests/i);
    expect(bodyText).not.toContain("`");
    expect(consoleErrors).toEqual([]);
    expect(pageErrors).toEqual([]);
  });

  test("shows the server’s plant block after a 422 and sends requests to the right company", async ({
    page,
  }) => {
    const hanaRequests: string[] = [];

    await page.route("**/api/**", async (route) => {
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

      if (path === "/api/status") {
        return replyJson({ ok: true, data: { status: "ok", version: "2.0.0" } });
      }
      if (path === "/api/auth/me") {
        return replyJson({
          ok: true,
          data: {
            email: "viktor@brenner-kessler.test",
            display_name: "Viktor Lindholm",
            tenants: ["brenner-kessler-bkq"],
          },
        });
      }
      if (path === "/api/tenants") {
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
    await expect(page.getByRole("button", { name: "Account" })).toContainText("Viktor Lindholm");
    await expect(page.getByRole("row", { name: /ZBK_ECO_REDLINE/ })).toContainText("14 rows");
    await expect(page.getByTestId("hana-extension-search")).toContainText("Live HANA match for 2B201");

    await page.getByRole("button", { name: "More SAP actions" }).click();
    await page.getByTestId("hana-reset-snapshot-btn").click();
    await expect.poll(() => hanaRequests.some((r) => r.startsWith("POST /api/tenants/brenner-kessler-bkq/hana/reset-snapshot"))).toBe(true);

    await page.getByTestId("studio-cad").click();
    await page.getByTestId("validate-plant-2010-order-btn").click();
    await expect(page.getByTestId("mmsta-fail-closed-banner")).toContainText("Blocked by MARC.MMSTA");
    await expect(page.getByTestId("toast-error").first()).toContainText("MARC.MMSTA = '04'");

    expect(hanaRequests).toContain("GET /api/tenants/brenner-kessler-bkq/hana/coverage");
    expect(hanaRequests).toContain("GET /api/tenants/brenner-kessler-bkq/hana/compare-source");
    expect(hanaRequests).toContain("POST /api/tenants/brenner-kessler-bkq/hana/engineering/validate-order");
  });
});
