import { afterEach, describe, expect, it, vi } from "vitest";
import {
  BomcadApiError,
  apiRequest,
  attemptLoopbackExchange,
  bomcadApi,
  getApiBaseUrl,
  setStoredBearerToken,
} from "./client";
import { arrayBufferToBase64 } from "../lib/format";
import { US_STATES_TAX_TABLE, getUsStateInfo } from "../lib/states";
import { getProfileConfig, isHanaActiveFromCoverage, normalizeBusinessProfile } from "../lib/profiles";
import { captureReceiptNative, getNativeBridge, scanBarcodeNative } from "../lib/nativeBridge";
import { getInvalidationQueryKeys, parseSseBuffer } from "./sse";
import {
  isLocalDirectCadFormat,
  requiresServerCadConversion,
  supportsWebGL2,
} from "../components/BomcadViewer3D";

describe("Bomcad v2 API Client, Tauri v2 Bridge & Route Contracts", () => {
  afterEach(() => {
    vi.restoreAllMocks();
    setStoredBearerToken(null);
    delete window.__BOMCAD_LOOPBACK_TOKEN__;
    delete window.__BOMCAD_API_BASE__;
    delete window.__TAURI_INTERNALS__;
    delete window.__TAURI__;
  });

  it("unwraps { ok: true, data } envelopes and attaches Bearer auth when configured", async () => {
    setStoredBearerToken("bct_test_token_123");
    const fetchMock = vi.spyOn(globalThis, "fetch").mockResolvedValue(
      new Response(JSON.stringify({ ok: true, data: { status: "ok", version: "2.0" } }), {
        status: 200,
        headers: { "Content-Type": "application/json" },
      }),
    );

    const res = await apiRequest<{ status: string; version: string }>("/health");
    expect(res).toEqual({ status: "ok", version: "2.0" });

    const [, init] = fetchMock.mock.calls[0];
    expect(init?.credentials).toBe("include");
    expect((init?.headers as Headers).get("Authorization")).toBe("Bearer bct_test_token_123");
  });

  it("rejects non-JSON HTML SPA fallback on bomcadApi.health() so preview never impersonates a live server", async () => {
    vi.spyOn(globalThis, "fetch").mockResolvedValue(
      new Response("<!doctype html><html><body>Vite SPA</body></html>", {
        status: 200,
        headers: { "Content-Type": "text/html" },
      }),
    );

    await expect(bomcadApi.health()).rejects.toMatchObject({
      code: "NON_API_RESPONSE",
    });
  });

  it("raises structured BomcadApiError for fail-closed 422 COC_EVIDENCE_MISSING responses", async () => {
    vi.spyOn(globalThis, "fetch").mockImplementation(
      async () =>
        new Response(
          JSON.stringify({
            ok: false,
            error: {
              code: "COC_EVIDENCE_MISSING",
              message: "0 recorded physical QA inspections for WO-8824",
              details: { work_order_id: "WO-8824" },
            },
          }),
          { status: 422, headers: { "Content-Type": "application/json" } },
        ),
    );

    let caught: unknown;
    try {
      await apiRequest("/tenants/apex-precision/docs/coc", { method: "POST", body: {} });
    } catch (e) {
      caught = e;
    }

    expect(caught).toBeInstanceOf(BomcadApiError);
    expect(caught).toMatchObject({
      status: 422,
      code: "COC_EVIDENCE_MISSING",
    });
  });

  it("exchanges desktop loopback token via POST /api/v2/auth/loopback-exchange", async () => {
    window.__BOMCAD_LOOPBACK_TOKEN__ = "lb_secret_xyz";
    const fetchMock = vi.spyOn(globalThis, "fetch").mockResolvedValue(
      new Response(
        JSON.stringify({
          ok: true,
          data: {
            user: { user_id: "u1", email: "owner@local", display_name: "Local Owner" },
            tenants: ["apex-precision"],
          },
        }),
        { status: 200, headers: { "Content-Type": "application/json" } },
      ),
    );

    const res = await attemptLoopbackExchange();
    expect(res.exchanged).toBe(true);
    expect(res.tenants).toEqual(["apex-precision"]);
    expect(String(fetchMock.mock.calls[0][0])).toContain("/api/v2/auth/loopback-exchange");
  });

  it("detects Tauri v2, invokes get_local_server_info + get_pending_deep_link, configures base URL, and exchanges loopback token", async () => {
    const invokeMock = vi.fn(async (cmd: string) => {
      if (cmd === "get_local_server_info") {
        return {
          origin: "http://127.0.0.1:41999",
          apiV2Base: "http://127.0.0.1:41999/api/v2",
          port: 41999,
          loopbackExchangeToken: "bcl_tauri_token_1234567890",
          ready: true,
        };
      }
      if (cmd === "get_pending_deep_link") {
        return "bomcad://tenants/acme/books/invoices/INV-9001";
      }
      return null;
    });
    window.__TAURI_INTERNALS__ = {
      invoke: invokeMock as unknown as <T = unknown>(
        cmd: string,
        args?: Record<string, unknown>,
      ) => Promise<T>,
    };

    const fetchMock = vi.spyOn(globalThis, "fetch").mockResolvedValue(
      new Response(
        JSON.stringify({
          ok: true,
          data: {
            user: { user_id: "local-owner", email: "owner@local", display_name: "Desktop Owner" },
            tenants: ["acme"],
          },
        }),
        { status: 200, headers: { "Content-Type": "application/json" } },
      ),
    );

    const res = await attemptLoopbackExchange();
    expect(invokeMock).toHaveBeenCalledWith("get_local_server_info", undefined);
    expect(invokeMock).toHaveBeenCalledWith("get_pending_deep_link", undefined);
    expect(getApiBaseUrl()).toBe("http://127.0.0.1:41999/api/v2");
    expect(res.exchanged).toBe(true);
    expect(res.pendingDeepLink).toBe("bomcad://tenants/acme/books/invoices/INV-9001");
    expect(String(fetchMock.mock.calls[0][0])).toBe(
      "http://127.0.0.1:41999/api/v2/auth/loopback-exchange",
    );
  });

  it("calls exact canonical v2 server routes for integrations, SAP migration, overview, consolidation, breakdowns, and PDF docs", async () => {
    const calls: Array<{ url: string; method: string; body?: string }> = [];
    vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
      const url = String(input);
      const method = init?.method ?? "GET";
      calls.push({ url, method, body: typeof init?.body === "string" ? init.body : undefined });
      if (url.includes("/docs/")) {
        return new Response(new Uint8Array([0x25, 0x50, 0x44, 0x46]), {
          status: 200,
          headers: {
            "Content-Type": "application/pdf",
            "Content-Disposition": 'inline; filename="doc.pdf"',
          },
        });
      }
      return new Response(JSON.stringify({ ok: true, data: {} }), {
        status: 200,
        headers: { "Content-Type": "application/json" },
      });
    });

    await bomcadApi.getIntegrationsStatus("acme");
    await bomcadApi.generateNacha("acme", { batches: [] });
    await bomcadApi.evaluateNexus("acme", { sales: [] });
    await bomcadApi.export1099Iris("acme", { tax_year: 2026 });
    await bomcadApi.createPaymentLink("acme", { provider: "stripe" });
    await bomcadApi.migrateSap("acme", { tables: { "MARA.csv": "MATNR\nP1\n" }, commit: false });
    await bomcadApi.getOverview("acme", { area: "operations" });
    await bomcadApi.postConsolidation("acme", { reporting_currency: "USD" });
    await bomcadApi.postMaintenanceBreakdown("acme", { work_center_id: "WC-1" });
    await bomcadApi.downloadTravelerPdf("acme", { work_order_id: "WO-1" });
    await bomcadApi.downloadInvoicePdf("acme", { invoice_id: "INV-1" });
    await bomcadApi.batchApproveProposals("acme", { proposal_ids: ["PROP-1", "PROP-2"] });

    const paths = calls.map((c) => `${c.method} ${new URL(c.url).pathname}`);
    expect(paths).toEqual([
      "GET /api/v2/tenants/acme/integrations/status",
      "POST /api/v2/tenants/acme/integrations/nacha",
      "POST /api/v2/tenants/acme/integrations/nexus/evaluate",
      "POST /api/v2/tenants/acme/integrations/1099/iris",
      "POST /api/v2/tenants/acme/integrations/payments/link",
      "POST /api/v2/tenants/acme/migrations/sap",
      "GET /api/v2/tenants/acme/overview",
      "POST /api/v2/tenants/acme/finance/consolidation",
      "POST /api/v2/tenants/acme/maintenance/breakdowns",
      "POST /api/v2/tenants/acme/docs/traveler",
      "POST /api/v2/tenants/acme/docs/invoice",
      "POST /api/v2/tenants/acme/proposals/batch-approve",
    ]);

    expect(JSON.parse(calls[11].body!)).toEqual({ proposal_ids: ["PROP-1", "PROP-2"] });
  });

  it("calls all 16 canonical /api/v2/tenants/{tenant}/hana/* sandbox endpoints", async () => {
    const calls: Array<{ method: string; path: string; search: string; body?: string }> = [];
    vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
      const url = new URL(String(input), "http://localhost");
      calls.push({
        method: init?.method ?? "GET",
        path: url.pathname,
        search: url.search,
        body: typeof init?.body === "string" ? init.body : undefined,
      });
      return new Response(JSON.stringify({ ok: true, data: {} }), {
        status: 200,
        headers: { "Content-Type": "application/json" },
      });
    });

    const t = "brenner-kessler-bkq";
    await bomcadApi.hanaImport(t, { source_kind: "bkq_fixture", mandt: "100", mask_pii: true, commit: true });
    await bomcadApi.getHanaCoverage(t);
    await bomcadApi.getHanaLineage(t, "material", "BK-HSG-400");
    await bomcadApi.searchHanaExtensions(t, "2B201");
    await bomcadApi.getHanaSalesOrders(t);
    await bomcadApi.simulateHanaCreditRelease(t, "0000501422", { release: true });
    await bomcadApi.getHanaSpecialStock(t);
    await bomcadApi.getHanaMrpPlan(t, { plant: "2010", as_of: "2026-06-15" });
    await bomcadApi.getHanaProcureOrders(t);
    await bomcadApi.getHanaFinanceLedgers(t, { company: "2000", ledger: "2L", as_of: "2026-06-15" });
    await bomcadApi.getHanaFinanceGrIr(t, { company: "2000" });
    await bomcadApi.getHanaFinanceControlling(t, { company: "2000" });
    await bomcadApi.getHanaEngineeringPlm(t);
    await bomcadApi.validateHanaPlantOrder(t, { material: "BK-SEAL-VITON-70", plant: "2010", order_type: "PO" });
    await bomcadApi.getHanaCompareSource(t);
    await bomcadApi.resetHanaSnapshot(t);

    expect(calls.map((c) => `${c.method} ${c.path}${c.search}`)).toEqual([
      `POST /api/v2/tenants/${t}/hana/import`,
      `GET /api/v2/tenants/${t}/hana/coverage`,
      `GET /api/v2/tenants/${t}/hana/lineage/material/BK-HSG-400`,
      `GET /api/v2/tenants/${t}/hana/search-extensions?q=2B201`,
      `GET /api/v2/tenants/${t}/hana/sales/orders`,
      `POST /api/v2/tenants/${t}/hana/sales/orders/0000501422/simulate-release`,
      `GET /api/v2/tenants/${t}/hana/mrp/special-stock`,
      `GET /api/v2/tenants/${t}/hana/mrp/plan?plant=2010&as_of=2026-06-15`,
      `GET /api/v2/tenants/${t}/hana/procure/orders`,
      `GET /api/v2/tenants/${t}/hana/finance/ledgers?company=2000&ledger=2L&as_of=2026-06-15`,
      `GET /api/v2/tenants/${t}/hana/finance/gr-ir?company=2000`,
      `GET /api/v2/tenants/${t}/hana/finance/controlling?company=2000`,
      `GET /api/v2/tenants/${t}/hana/engineering/plm`,
      `POST /api/v2/tenants/${t}/hana/engineering/validate-order`,
      `GET /api/v2/tenants/${t}/hana/compare-source`,
      `POST /api/v2/tenants/${t}/hana/reset-snapshot`,
    ]);
  });

  it("encodes arbitrary binary PDF bytes cleanly via ArrayBuffer without UTF-8 corruption", () => {
    const raw = new Uint8Array([0x25, 0x50, 0x44, 0x46, 0x2d, 0x31, 0x2e, 0x34, 0x0a, 0xff, 0x00, 0xfe]);
    const b64 = arrayBufferToBase64(raw.buffer);
    const decoded = Uint8Array.from(atob(b64), (c) => c.charCodeAt(0));
    expect(Array.from(decoded)).toEqual(Array.from(raw));
  });

  it("calls all pinned Section 5 Tenant Files, CAD/ECM, Quality, Hydrated PDFs, Ops/Procure/Sales, MRP, Analyzers, Integrations, and HANA Extended endpoints", async () => {
    const calls: Array<{ method: string; path: string; search: string; body?: string }> = [];
    vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
      const url = new URL(String(input), "http://localhost");
      calls.push({
        method: init?.method ?? "GET",
        path: url.pathname,
        search: url.search,
        body: typeof init?.body === "string" ? init.body : undefined,
      });
      if (url.pathname.endsWith(".pdf") || url.pathname.endsWith("/pdf")) {
        return new Response(new Uint8Array([0x25, 0x50, 0x44, 0x46]), {
          status: 200,
          headers: {
            "Content-Type": "application/pdf",
            "Content-Disposition": 'inline; filename="doc.pdf"',
            "X-Bomcad-Sha256": "abc123",
          },
        });
      }
      return new Response(JSON.stringify({ ok: true, data: {} }), {
        status: 200,
        headers: { "Content-Type": "application/json" },
      });
    });

    const t = "ridgeway-cnc";

    // Files & CAD/ECM
    await bomcadApi.uploadTenantFile(t, {
      filename: "housing.step",
      mime_type: "application/step",
      content_base64: "U1RFUA==",
    });
    await bomcadApi.listTenantFiles(t, { linked_entity_id: "PRT-1" });
    expect(bomcadApi.getTenantFileUrl(t, "FIL-1")).toBe(`/api/v2/tenants/${t}/files/FIL-1`);
    expect(bomcadApi.getCadModelUrl(t, "FIL-1")).toBe(`/api/v2/tenants/${t}/cad/models/FIL-1`);
    await bomcadApi.postCadFit(t, { file_id: "FIL-1", part_a: "A", part_b: "B", min_clearance_mm: 0.25 });
    await bomcadApi.postCadPrint(t, { file_id: "FIL-1", material: "PETG", nozzle_mm: 0.4, layer_height_mm: 0.2 });
    await bomcadApi.getCadMaterialsOverlay(t, { file_id: "FIL-1", company: "US01" });
    await bomcadApi.listEcos(t);
    await bomcadApi.createEco(t, {
      part_id: "PRT-1",
      from_rev: "B",
      to_rev: "C",
      title: "Widen bore",
      process_kind: "subtractive_cnc",
    });
    await bomcadApi.approveEco(t, "ECO-1", { note: "Approved" });
    await bomcadApi.implementEco(t, "ECO-1", { place_mes_hold: true, bump_item_rev: true });

    // Quality CRUD
    await bomcadApi.listQualityGauges(t);
    await bomcadApi.createQualityGauge(t, {
      gauge_id: "G-01",
      name: "Mitutoyo Bore Mic",
      serial_no: "SN-99",
      calibrated_on: "2026-01-01",
      calibration_due: "2027-01-01",
    });
    await bomcadApi.updateQualityGauge(t, "G-01", { calibration_due: "2027-06-01" });
    await bomcadApi.listQualityPlans(t, { part_id: "PRT-1" });
    await bomcadApi.createQualityPlan(t, {
      plan_id: "QP-1",
      part_id: "PRT-1",
      revision: "C",
      characteristics: [{ id: "C1", label: "Bore ID", nominal_mm: 25.0, tol_plus_mm: 0.02, tol_minus_mm: 0.02 }],
    });
    await bomcadApi.listQualityInspections(t, { work_order_id: "WO-1" });
    await bomcadApi.createQualityInspection(t, {
      plan_id: "QP-1",
      work_order_id: "WO-1",
      part_id: "PRT-1",
      measurements: [{ characteristic_id: "C1", gauge_id: "G-01", measured_value: 25.005, unit: "mm" }],
    });
    await bomcadApi.listQualityNcrs(t);
    await bomcadApi.createQualityNcr(t, {
      work_order_id: "WO-1",
      part_id: "PRT-1",
      severity: "major",
      description: "Chatter on bore",
    });
    await bomcadApi.listQualityCapas(t);
    await bomcadApi.createQualityCapa(t, {
      ncr_id: "NCR-1",
      root_cause: "Worn insert",
      corrective_action: "Replace CNMG insert every 40 parts",
    });

    // Hydrated PDFs
    const faiPdf = await bomcadApi.downloadWorkOrderFaiPdf(t, "WO-1", { company: "US01" });
    expect(faiPdf.sha256).toBe("abc123");
    await bomcadApi.downloadWorkOrderCocPdf(t, "WO-1");
    await bomcadApi.downloadWorkOrderCertPacketPdf(t, "WO-1");
    await bomcadApi.downloadBookCheckPdf(t, "CHK-1001");

    // Ops / Procure / Sales
    await bomcadApi.listMesExecutions(t, { work_order_id: "WO-1" });
    await bomcadApi.listWorkOrders(t);
    await bomcadApi.createWorkOrder(t, {
      plant_id: "P1",
      item_id: "PRT-1",
      qty_ordered: "10",
      start_date: "2026-06-01",
      due_date: "2026-06-15",
    });
    await bomcadApi.kitWorkOrder(t, "WO-1", {});
    await bomcadApi.returnWorkOrderRemnant(t, "WO-1", { remaining_length_in: "18.500000" });
    await bomcadApi.sendOutsideProcess(t, "WO-1", { vendor_id: "V-ANO", qty: "10" });
    await bomcadApi.receiveOutsideProcess(t, "WO-1", { vendor_id: "V-ANO", qty: "10" });
    await bomcadApi.completeWorkOrder(t, "WO-1", { good_qty: "10", scrap_qty: "0" });
    await bomcadApi.rescheduleWorkOrder(t, "WO-1", { due_date: "2026-06-20" });
    await bomcadApi.cancelWorkOrder(t, "WO-1", { reason: "Replaced by Rev C" });
    await bomcadApi.receivePurchaseOrder(t, "PO-1", {
      lines: [{ po_line_no: 1, quantity_received: "5" }],
    });
    await bomcadApi.reschedulePurchaseOrder(t, "PO-1", { expected_date: "2026-06-18" });
    await bomcadApi.cancelPurchaseOrder(t, "PO-1", { reason: "Duplicate" });
    await bomcadApi.convertRequisitionToPo(t, { requisition_ids: ["PR-1"] });
    await bomcadApi.shipSalesOrder(t, "SO-1", { lines: [{ line_no: 1, quantity_shipped: "10" }] });
    await bomcadApi.listSalesQuotes(t);
    await bomcadApi.createSalesQuote(t, { customer_id: "C-1", title: "Shaft Rev C" });
    await bomcadApi.awardSalesQuote(t, "Q-1", { selected_qty: "50", create_work_order: true });
    await bomcadApi.downloadSalesQuotePdf(t, "Q-1");

    // MRP Extended
    await bomcadApi.runMrp(t, { mode: "regenerative", plant: "P1" });
    await bomcadApi.getMrpPegging(t, "PLO-1");
    await bomcadApi.listMrpExceptionTriage(t);
    await bomcadApi.saveMrpExceptionTriage(t, { exception_key: "EXC-1", status: "acknowledged" });
    await bomcadApi.executeMrpException(t, {
      exception_code: "10",
      reference_id: "PO-1",
      action: "expedite",
      target_date: "2026-06-12",
    });
    await bomcadApi.getMrpCm25(t, { plant: "P1" });
    await bomcadApi.dispatchMrpCm25(t, { work_order_id: "WO-1", work_center_id: "WC-VF2" });
    await bomcadApi.firmPlannedOrder(t, "PLO-1");
    await bomcadApi.unfirmPlannedOrder(t, "PLO-1");
    await bomcadApi.splitPlannedOrder(t, "PLO-1", { split_qty: "5" });
    await bomcadApi.batchConvertPlannedOrders(t, {
      conversions: [{ planned_order_id: "PLO-1", target: "wo" }],
    });

    // Proposals, Analyzers, Finance & Integrations
    await bomcadApi.batchApproveAndExecuteProposals(t, { proposal_ids: ["PROP-1"] });
    await bomcadApi.runShortageAnalyzer(t, { plant: "P1" });
    await bomcadApi.runInvoiceMatchAnalyzer(t, { po_id: "PO-1" });
    await bomcadApi.runSapAuditAnalyzer(t, { company: "US01" });
    await bomcadApi.getPayrollFilingSummary(t, { year: 2026 });
    await bomcadApi.listIntegrationCredentials(t);
    await bomcadApi.upsertIntegrationCredential(t, "stripe", { api_key: "sk_test_123" });
    await bomcadApi.deleteIntegrationCredential(t, "stripe");
    await bomcadApi.triggerIntegrationSync(t, "plaid", { account_code: "1100" });
    await bomcadApi.getNexusSummary(t, { year: 2026 });

    // HANA Extended
    await bomcadApi.postHanaCompareSource(t, { source_kind: "postgres", mandt: "300" });
    await bomcadApi.getHanaCustomTableRows(t, "ZNH_CUSTOM", { limit: 25, offset: 0 });
    await bomcadApi.getHanaTreasury(t, { company: "DE10" });
    await bomcadApi.getHanaChangeAudit(t, { company: "DE10", table: "LFBK", limit: 50 });
    await bomcadApi.getHanaWmPmQm(t, { plant: "DE11" });

    const observed = calls.map((c) => `${c.method} ${c.path}${c.search}`);
    expect(observed).toEqual([
      `POST /api/v2/tenants/${t}/files`,
      `GET /api/v2/tenants/${t}/files?linked_entity_id=PRT-1`,
      `POST /api/v2/tenants/${t}/cad/fit`,
      `POST /api/v2/tenants/${t}/cad/print`,
      `GET /api/v2/tenants/${t}/cad/materials-stock-overlay?file_id=FIL-1&company=US01`,
      `GET /api/v2/tenants/${t}/ecm/ecos`,
      `POST /api/v2/tenants/${t}/ecm/ecos`,
      `POST /api/v2/tenants/${t}/ecm/ecos/ECO-1/approve`,
      `POST /api/v2/tenants/${t}/ecm/ecos/ECO-1/implement`,
      `GET /api/v2/tenants/${t}/quality/gauges`,
      `POST /api/v2/tenants/${t}/quality/gauges`,
      `PUT /api/v2/tenants/${t}/quality/gauges/G-01`,
      `GET /api/v2/tenants/${t}/quality/plans?part_id=PRT-1`,
      `POST /api/v2/tenants/${t}/quality/plans`,
      `GET /api/v2/tenants/${t}/quality/inspections?work_order_id=WO-1`,
      `POST /api/v2/tenants/${t}/quality/inspections`,
      `GET /api/v2/tenants/${t}/quality/ncrs`,
      `POST /api/v2/tenants/${t}/quality/ncrs`,
      `GET /api/v2/tenants/${t}/quality/capas`,
      `POST /api/v2/tenants/${t}/quality/capas`,
      `GET /api/v2/tenants/${t}/ops/work-orders/WO-1/fai.pdf?company=US01`,
      `GET /api/v2/tenants/${t}/ops/work-orders/WO-1/coc.pdf`,
      `GET /api/v2/tenants/${t}/ops/work-orders/WO-1/cert-packet.pdf`,
      `GET /api/v2/tenants/${t}/books/checks/CHK-1001/pdf`,
      `GET /api/v2/tenants/${t}/mes/executions?work_order_id=WO-1`,
      `GET /api/v2/tenants/${t}/ops/work-orders`,
      `POST /api/v2/tenants/${t}/ops/work-orders`,
      `POST /api/v2/tenants/${t}/ops/work-orders/WO-1/kit`,
      `POST /api/v2/tenants/${t}/ops/work-orders/WO-1/remnant-return`,
      `POST /api/v2/tenants/${t}/ops/work-orders/WO-1/outside-process/send`,
      `POST /api/v2/tenants/${t}/ops/work-orders/WO-1/outside-process/receive`,
      `POST /api/v2/tenants/${t}/ops/work-orders/WO-1/complete`,
      `POST /api/v2/tenants/${t}/ops/work-orders/WO-1/reschedule`,
      `POST /api/v2/tenants/${t}/ops/work-orders/WO-1/cancel`,
      `POST /api/v2/tenants/${t}/procure/purchase-orders/PO-1/receive`,
      `POST /api/v2/tenants/${t}/procure/purchase-orders/PO-1/reschedule`,
      `POST /api/v2/tenants/${t}/procure/purchase-orders/PO-1/cancel`,
      `POST /api/v2/tenants/${t}/procure/requisitions/convert-to-po`,
      `POST /api/v2/tenants/${t}/sales/orders/SO-1/ship`,
      `GET /api/v2/tenants/${t}/sales/quotes`,
      `POST /api/v2/tenants/${t}/sales/quotes`,
      `POST /api/v2/tenants/${t}/sales/quotes/Q-1/award`,
      `GET /api/v2/tenants/${t}/sales/quotes/Q-1/pdf`,
      `POST /api/v2/tenants/${t}/mrp/run`,
      `GET /api/v2/tenants/${t}/mrp/pegging/PLO-1`,
      `GET /api/v2/tenants/${t}/mrp/exceptions/triage`,
      `POST /api/v2/tenants/${t}/mrp/exceptions/triage`,
      `POST /api/v2/tenants/${t}/mrp/exceptions/execute`,
      `GET /api/v2/tenants/${t}/mrp/cm25?plant=P1`,
      `POST /api/v2/tenants/${t}/mrp/cm25/dispatch`,
      `POST /api/v2/tenants/${t}/mrp/planned-orders/PLO-1/firm`,
      `POST /api/v2/tenants/${t}/mrp/planned-orders/PLO-1/unfirm`,
      `POST /api/v2/tenants/${t}/mrp/planned-orders/PLO-1/split`,
      `POST /api/v2/tenants/${t}/mrp/planned-orders/batch-convert`,
      `POST /api/v2/tenants/${t}/proposals/batch-approve-and-execute`,
      `POST /api/v2/tenants/${t}/analyzers/shortage`,
      `POST /api/v2/tenants/${t}/analyzers/invoice-match`,
      `POST /api/v2/tenants/${t}/analyzers/sap-audit`,
      `GET /api/v2/tenants/${t}/finance/payroll-filing-summary?year=2026`,
      `GET /api/v2/tenants/${t}/integrations/credentials`,
      `PUT /api/v2/tenants/${t}/integrations/credentials/stripe`,
      `DELETE /api/v2/tenants/${t}/integrations/credentials/stripe`,
      `POST /api/v2/tenants/${t}/integrations/sync/plaid`,
      `GET /api/v2/tenants/${t}/integrations/nexus/summary?year=2026`,
      `POST /api/v2/tenants/${t}/hana/compare-source`,
      `GET /api/v2/tenants/${t}/hana/custom-tables/ZNH_CUSTOM?limit=25&offset=0`,
      `GET /api/v2/tenants/${t}/hana/finance/treasury?company=DE10`,
      `GET /api/v2/tenants/${t}/hana/finance/change-audit?company=DE10&table=LFBK&limit=50`,
      `GET /api/v2/tenants/${t}/hana/ops/wm-pm-qm?plant=DE11`,
    ]);
  });

  it("validates Wave 0 foundation modules: 50 states + DC, 6 business profiles + T8 HANA guard, SSE invalidation + parser, nativeBridge fallbacks, and C15 CAD format routing", async () => {
    // 50 states + DC
    expect(US_STATES_TAX_TABLE).toHaveLength(51);
    expect(getUsStateInfo("NE")?.defaultRatePct).toBe(5.5);
    expect(getUsStateInfo("KS")?.lawnCareTaxable).toBe(true);
    expect(getUsStateInfo("MO")?.lawnCareTaxable).toBe(false);
    expect(getUsStateInfo("IA")?.defaultRatePct).toBe(6.0);
    expect(getUsStateInfo("DC")?.uniformStatewide).toBe(true);

    // 6 business profiles & alias normalization + T8 empty `{}` HANA guard
    expect(normalizeBusinessProfile("hardware_gizmo")).toBe("hardware_d2c");
    expect(normalizeBusinessProfile("enterprise_manufacturing")).toBe("enterprise_mfg");
    expect(normalizeBusinessProfile("general")).toBe("smb_general");

    const farmCfg = getProfileConfig("ag_farm", { isLive: true, hasHanaSandbox: false });
    expect(farmCfg.defaultArea).toBe("books");
    expect(farmCfg.defaultRoute).toBe("books.overview");
    expect(farmCfg.defaultCpaProfile).toBe("farm");
    expect(farmCfg.defaultMoneyInTab).toBe("invoices");
    expect(farmCfg.showHanaTabs).toBe(false);
    expect(farmCfg.hiddenByDefaultRoutes).toContain("eng.cnc");
    expect(farmCfg.hiddenByDefaultRoutes).toContain("ops.planning");

    const lawnCfg = getProfileConfig("local_service", { isLive: true, hasHanaSandbox: false });
    expect(lawnCfg.defaultMoneyInTab).toBe("routes");
    expect(lawnCfg.showHanaTabs).toBe(false);

    const farmWithAll = getProfileConfig("ag_farm", {
      isLive: true,
      hasHanaSandbox: false,
      showAllWorkspaces: true,
    });
    expect(farmWithAll.hiddenByDefaultRoutes).toHaveLength(0);

    // T8: empty `{}` MUST NOT activate HANA
    expect(isHanaActiveFromCoverage({})).toBe(false);
    expect(isHanaActiveFromCoverage({ tables_discovered: 0, mandt: "" })).toBe(false);
    expect(isHanaActiveFromCoverage({ tables_discovered: 64 })).toBe(true);
    expect(isHanaActiveFromCoverage({ mandt: "300" })).toBe(true);

    // SSE query invalidation matrix & frame parser
    const booksKeys = getInvalidationQueryKeys("acme", "books.invoice.created").map((k) => k[0]);
    expect(booksKeys).toEqual(
      expect.arrayContaining([
        "books-invoices",
        "books-bills",
        "books-statements",
        "books-assets",
        "books-loans",
        "books-routes",
        "books-1099",
        "finance-statements",
        "finance-dimension-pnl",
        "overview",
      ]),
    );
    const mrpKeys = getInvalidationQueryKeys("acme", "mrp.run.completed").map((k) => k[0]);
    expect(mrpKeys).toEqual(
      expect.arrayContaining(["mrp-md04", "mrp-md07", "mrp-cm25", "ledger-stock", "ledger-remnants", "mes-executions"]),
    );
    const execKeys = getInvalidationQueryKeys("acme", "proposal.executed").map((k) => k[0]);
    expect(execKeys).toEqual(expect.arrayContaining(["proposals", "books-bills", "mrp-md04", "quality-inspections"]));

    const parsed = parseSseBuffer('event: tenant_event\ndata: {"kind":"books.bill.created","seq":42}\n\npartial');
    expect(parsed.frames).toEqual([
      { event: "tenant_event", data: '{"kind":"books.bill.created","seq":42}' },
    ]);
    expect(parsed.remainder).toBe("partial");

    // Native bridge graceful browser fallbacks
    expect(getNativeBridge()).toBeNull();
    expect(await captureReceiptNative()).toBeNull();
    expect(await scanBarcodeNative()).toBeNull();

    // C15 CAD viewer format helpers & jsdom WebGL2 detection
    expect(isLocalDirectCadFormat("housing.mesh")).toBe(true);
    expect(isLocalDirectCadFormat("bracket.glb")).toBe(true);
    expect(isLocalDirectCadFormat("enclosure.stl")).toBe(true);
    expect(isLocalDirectCadFormat("valve.step")).toBe(false);
    expect(requiresServerCadConversion("valve.step")).toBe(true);
    expect(requiresServerCadConversion("manifold.stp")).toBe(true);
    expect(requiresServerCadConversion("case.3mf")).toBe(true);
    expect(supportsWebGL2()).toBe(false);
  });
});
