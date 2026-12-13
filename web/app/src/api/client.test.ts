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

  it("encodes arbitrary binary PDF bytes cleanly via ArrayBuffer without UTF-8 corruption", () => {
    const raw = new Uint8Array([0x25, 0x50, 0x44, 0x46, 0x2d, 0x31, 0x2e, 0x34, 0x0a, 0xff, 0x00, 0xfe]);
    const b64 = arrayBufferToBase64(raw.buffer);
    const decoded = Uint8Array.from(atob(b64), (c) => c.charCodeAt(0));
    expect(Array.from(decoded)).toEqual(Array.from(raw));
  });
});
