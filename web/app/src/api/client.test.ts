import { afterEach, describe, expect, it, vi } from "vitest";
import {
  BomcadApiError,
  apiRequest,
  attemptLoopbackExchange,
  setStoredBearerToken,
} from "./client";
import { arrayBufferToBase64 } from "../lib/format";

describe("Bomcad v2 API Client & Binary Utilities", () => {
  afterEach(() => {
    vi.restoreAllMocks();
    setStoredBearerToken(null);
    delete window.__BOMCAD_LOOPBACK_TOKEN__;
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

  it("encodes arbitrary binary PDF bytes cleanly via ArrayBuffer without UTF-8 corruption", () => {
    // Raw PDF header + non-UTF-8 binary comment bytes (%PDF-1.4\n%âãÏÓ)
    const raw = new Uint8Array([0x25, 0x50, 0x44, 0x46, 0x2d, 0x31, 0x2e, 0x34, 0x0a, 0xff, 0x00, 0xfe]);
    const b64 = arrayBufferToBase64(raw.buffer);
    const decoded = Uint8Array.from(atob(b64), (c) => c.charCodeAt(0));
    expect(Array.from(decoded)).toEqual(Array.from(raw));
  });
});
