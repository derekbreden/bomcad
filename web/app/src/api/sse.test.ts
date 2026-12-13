import React from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { act, render, screen, waitFor } from "@testing-library/react";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { setStoredBearerToken } from "./client";
import {
  getInvalidationQueryKeys,
  invalidateTenantQueriesForEvent,
  parseSseBuffer,
  useTenantEventStream,
} from "./sse";

function rootNames(tenant: string, kind: string): Set<string> {
  const keys = getInvalidationQueryKeys(tenant, kind);
  for (const [, t] of keys) {
    expect(t).toBe(tenant);
  }
  return new Set(keys.map(([root]) => root));
}

function StreamHarness({ tenant, enabled }: { tenant: string | null; enabled: boolean }) {
  const { status, lastSeq, lastEventKind } = useTenantEventStream(tenant, enabled);
  return React.createElement(
    "div",
    null,
    React.createElement("span", { "data-testid": "sse-status" }, status),
    React.createElement("span", { "data-testid": "sse-seq" }, lastSeq ?? "none"),
    React.createElement("span", { "data-testid": "sse-kind" }, lastEventKind ?? "none"),
  );
}

describe("SSE Invalidator, Parser & Bearer Fetch Stream Fallback", () => {
  beforeEach(() => {
    localStorage.clear();
  });

  afterEach(() => {
    vi.restoreAllMocks();
    localStorage.clear();
  });

  it("maps every domain event prefix to the real TanStack Query keys used across web/app/src/", () => {
    const tenant = "ridgeway-cnc";

    // books.* and journal.* -> Books & Finance views (ReportsCpaView, MoneyInView, MoneyOutView, BankingReconView, AssetsLoansTaxView)
    for (const ev of ["books.invoice.created", "books.statements.imported", "journal.posted"]) {
      const roots = rootNames(tenant, ev);
      expect(roots.has("overview")).toBe(true);
      expect(roots.has("shell-overview")).toBe(true);
      expect(roots.has("statements")).toBe(true);
      expect(roots.has("trial-balance")).toBe(true);
      expect(roots.has("dimension-pnl")).toBe(true);
      expect(roots.has("books-overview-statements")).toBe(true);
      expect(roots.has("books-invoices")).toBe(true);
      expect(roots.has("books-bills")).toBe(true);
      expect(roots.has("books-statements")).toBe(true);
      expect(roots.has("books-assets")).toBe(true);
      expect(roots.has("books-loans")).toBe(true);
      expect(roots.has("books-accounts")).toBe(true);
      expect(roots.has("books-checks")).toBe(true);
      expect(roots.has("books-1099")).toBe(true);
    }

    // stock.* and remnant.* -> InventoryRemnantsView + PlanningApsView
    for (const ev of ["stock.received", "remnant.cut"]) {
      const roots = rootNames(tenant, ev);
      expect(roots.has("ledger-stock")).toBe(true);
      expect(roots.has("ledger-remnants")).toBe(true);
      expect(roots.has("mrp-md04")).toBe(true);
      expect(roots.has("mrp-md07")).toBe(true);
      expect(roots.has("master")).toBe(true);
    }

    // mrp.* -> PlanningApsView
    const mrpRoots = rootNames(tenant, "mrp.run.completed");
    expect(mrpRoots.has("mrp-md04")).toBe(true);
    expect(mrpRoots.has("mrp-md07")).toBe(true);
    expect(mrpRoots.has("mrp-cm25")).toBe(true);
    expect(mrpRoots.has("mrp-pegging")).toBe(true);
    expect(mrpRoots.has("mrp-exception-triage")).toBe(true);
    expect(mrpRoots.has("breakdowns")).toBe(true);

    // mes.* and wo.* -> ShopFloorMesView (ops-work-orders, mes-executions, wo-costing) + Master
    for (const ev of ["mes.clock.recorded", "wo.completed"]) {
      const roots = rootNames(tenant, ev);
      expect(roots.has("mes-executions")).toBe(true);
      expect(roots.has("ops-work-orders")).toBe(true);
      expect(roots.has("wo-costing")).toBe(true);
      expect(roots.has("master")).toBe(true);
    }

    // po.* -> MoneyOutView (books-pos, books-po-receipts) + ledger-stock + MRP
    const poRoots = rootNames(tenant, "po.received");
    expect(poRoots.has("books-pos")).toBe(true);
    expect(poRoots.has("books-po-receipts")).toBe(true);
    expect(poRoots.has("ledger-stock")).toBe(true);
    expect(poRoots.has("mrp-md04")).toBe(true);

    // so.* -> SalesCpqView (sales-quotes, master-sales-orders) + ledger-stock + MRP
    const soRoots = rootNames(tenant, "so.shipped");
    expect(soRoots.has("sales-quotes")).toBe(true);
    expect(soRoots.has("master-sales-orders")).toBe(true);
    expect(soRoots.has("ledger-stock")).toBe(true);
    expect(soRoots.has("mrp-md04")).toBe(true);

    // quality.* -> QualityCertsView
    const qaRoots = rootNames(tenant, "quality.ncr.opened");
    expect(qaRoots.has("quality-gauges")).toBe(true);
    expect(qaRoots.has("quality-plans")).toBe(true);
    expect(qaRoots.has("quality-inspections")).toBe(true);
    expect(qaRoots.has("quality-ncrs")).toBe(true);
    expect(qaRoots.has("quality-capas")).toBe(true);

    // eco.* -> ChangesEcoView uses ["ecm-ecos", activeTenant] (NOT "ecos"!)
    const ecoRoots = rootNames(tenant, "eco.implemented");
    expect(ecoRoots.has("ecm-ecos")).toBe(true);
    expect(ecoRoots.has("tenant-files")).toBe(true);
    expect(ecoRoots.has("master")).toBe(true);

    // proposal.* (pending vs executed)
    const propCreated = rootNames(tenant, "proposal.created");
    expect(propCreated.has("proposals")).toBe(true);
    expect(propCreated.has("proposals-badge")).toBe(true);
    expect(propCreated.has("statements")).toBe(false);

    const propExecuted = rootNames(tenant, "proposal.executed");
    expect(propExecuted.has("proposals")).toBe(true);
    expect(propExecuted.has("proposals-badge")).toBe(true);
    expect(propExecuted.has("statements")).toBe(true);
    expect(propExecuted.has("mrp-md04")).toBe(true);
    expect(propExecuted.has("ledger-stock")).toBe(true);
    expect(propExecuted.has("quality-ncrs")).toBe(true);

    // hana.* -> SAP HANA views across Reports, Planning, Inventory, Parts, Changes, Integrations
    const hanaRoots = rootNames(tenant, "hana.sandbox.imported");
    expect(hanaRoots.has("hana-coverage")).toBe(true);
    expect(hanaRoots.has("hana-compare-source")).toBe(true);
    expect(hanaRoots.has("hana-sales-orders")).toBe(true);
    expect(hanaRoots.has("hana-special-stock")).toBe(true);
    expect(hanaRoots.has("hana-mrp-plan")).toBe(true);
    expect(hanaRoots.has("hana-procure-orders")).toBe(true);
    expect(hanaRoots.has("hana-finance-ledgers")).toBe(true);
    expect(hanaRoots.has("hana-finance-grir")).toBe(true);
    expect(hanaRoots.has("hana-finance-controlling")).toBe(true);
    expect(hanaRoots.has("hana-finance-treasury")).toBe(true);
    expect(hanaRoots.has("hana-finance-change-audit")).toBe(true);
    expect(hanaRoots.has("hana-wm-pm-qm")).toBe(true);
    expect(hanaRoots.has("hana-engineering-plm")).toBe(true);
    expect(hanaRoots.has("hana-engineering-plm-parts")).toBe(true);
    expect(hanaRoots.has("hana-lineage")).toBe(true);
    expect(hanaRoots.has("hana-search-extensions")).toBe(true);
  });

  it("invalidateTenantQueriesForEvent enforces tenant isolation and wildcard prefix invalidation", () => {
    const qc = new QueryClient();
    qc.setQueryData(["hana-custom-table", "nordhavn", "ZZ1_SPEC"], { rows: [] });
    qc.setQueryData(["hana-custom-table", "other-tenant", "ZZ1_SPEC"], { rows: [] });
    qc.setQueryData(["master-plants", "nordhavn"], { plants: [] });
    qc.setQueryData(["master-plants", "other-tenant"], { plants: [] });

    const spy = vi.spyOn(qc, "invalidateQueries");
    invalidateTenantQueriesForEvent(qc, "nordhavn", "hana.sandbox.imported");

    // Wildcard predicate must invalidate nordhavn's hana-* query and NEVER touch other-tenant
    expect(qc.getQueryState(["hana-custom-table", "nordhavn", "ZZ1_SPEC"])?.isInvalidated).toBe(true);
    expect(qc.getQueryState(["hana-custom-table", "other-tenant", "ZZ1_SPEC"])?.isInvalidated).toBe(
      false,
    );
    expect(spy).toHaveBeenCalled();

    invalidateTenantQueriesForEvent(qc, "nordhavn", "master.changed");
    expect(qc.getQueryState(["master-plants", "nordhavn"])?.isInvalidated).toBe(true);
    expect(qc.getQueryState(["master-plants", "other-tenant"])?.isInvalidated).toBe(false);
  });

  it("parseSseBuffer handles multi-chunk split frames, CRLF, keepalive comments, and multi-line data", () => {
    const chunk1 =
      ": heartbeat keepalive\r\n\r\n" +
      "event: connected\r\n" +
      'data: {"last_seq": 7}\r\n\r\n' +
      "event: tenant_event\n" +
      'data: {"kind":"books.';
    const first = parseSseBuffer(chunk1);
    expect(first.frames).toEqual([{ event: "connected", data: '{"last_seq": 7}' }]);
    expect(first.remainder).toBe('event: tenant_event\ndata: {"kind":"books.');

    const chunk2 =
      'invoice.created","seq":8}\n\n' +
      "data: line-one\n" +
      "data: line-two\n\n" +
      "event: partial";
    const second = parseSseBuffer(first.remainder + chunk2);
    expect(second.frames).toEqual([
      { event: "tenant_event", data: '{"kind":"books.invoice.created","seq":8}' },
      { event: "message", data: "line-one\nline-two" },
    ]);
    expect(second.remainder).toBe("event: partial");
  });

  it("useTenantEventStream uses Bearer fetch() streaming fallback (NOT EventSource) and invalidates live queries across multi-chunk frames", async () => {
    setStoredBearerToken("bct_live_token_99");

    const eventSourceSpy = vi.fn();
    const origEventSource = globalThis.EventSource;
    (globalThis as unknown as { EventSource?: unknown }).EventSource = eventSourceSpy;

    const encoder = new TextEncoder();
    let streamController: ReadableStreamDefaultController<Uint8Array> | null = null;
    const stream = new ReadableStream<Uint8Array>({
      start(controller) {
        streamController = controller;
      },
    });

    const fetchSpy = vi.spyOn(globalThis, "fetch").mockResolvedValue(
      new Response(stream, {
        status: 200,
        headers: { "Content-Type": "text/event-stream" },
      }),
    );

    const qc = new QueryClient({ defaultOptions: { queries: { retry: false } } });
    qc.setQueryData(["books-invoices", "nordhavn"], { invoices: [] });
    qc.setQueryData(["hana-coverage", "nordhavn"], { tables_discovered: 98 });

    try {
      const { unmount } = render(
        React.createElement(
          QueryClientProvider,
          { client: qc },
          React.createElement(StreamHarness, { tenant: "nordhavn", enabled: true }),
        ),
      );

      await waitFor(() => {
        expect(fetchSpy).toHaveBeenCalledTimes(1);
      });
      expect(eventSourceSpy).not.toHaveBeenCalled();

      const [reqUrl, reqInit] = fetchSpy.mock.calls[0];
      expect(String(reqUrl)).toBe("/api/v2/tenants/nordhavn/stream");
      expect((reqInit?.headers as Record<string, string>).Authorization).toBe(
        "Bearer bct_live_token_99",
      );
      expect((reqInit?.headers as Record<string, string>).Accept).toBe("text/event-stream");
      expect(reqInit?.credentials).toBe("include");

      // Push split multi-chunk SSE frames into the ReadableStream
      await act(async () => {
        streamController?.enqueue(
          encoder.encode('event: connected\ndata: {"last_seq": 41}\n\nevent: tenant_event\ndata: {"kind":"books.'),
        );
      });

      await waitFor(() => {
        expect(screen.getByTestId("sse-status")).toHaveTextContent("live");
        expect(screen.getByTestId("sse-seq")).toHaveTextContent("41");
      });

      await act(async () => {
        streamController?.enqueue(
          encoder.encode(
            'invoice.created","seq":42}\n\nevent: tenant_event\ndata: {"event_type":"hana.sandbox.imported","seq":43}\n\n',
          ),
        );
      });

      await waitFor(() => {
        expect(screen.getByTestId("sse-seq")).toHaveTextContent("43");
        expect(screen.getByTestId("sse-kind")).toHaveTextContent("hana.sandbox.imported");
      });

      expect(qc.getQueryState(["books-invoices", "nordhavn"])?.isInvalidated).toBe(true);
      expect(qc.getQueryState(["hana-coverage", "nordhavn"])?.isInvalidated).toBe(true);

      unmount();
    } finally {
      (globalThis as unknown as { EventSource?: unknown }).EventSource = origEventSource;
    }
  });

  it("useTenantEventStream uses native EventSource with withCredentials when no Bearer token is stored", async () => {
    setStoredBearerToken(null);

    const listeners: Record<string, Array<(ev: MessageEvent) => void>> = {};
    let closed = false;
    const constructedUrls: Array<{ url: string; init: EventSourceInit | undefined }> = [];

    class FakeEventSource {
      onmessage: ((ev: MessageEvent) => void) | null = null;
      onerror: (() => void) | null = null;
      constructor(url: string, init?: EventSourceInit) {
        constructedUrls.push({ url, init });
      }
      addEventListener(type: string, cb: (ev: MessageEvent) => void) {
        listeners[type] = listeners[type] ?? [];
        listeners[type].push(cb);
      }
      close() {
        closed = true;
      }
    }

    const origEventSource = globalThis.EventSource;
    (globalThis as unknown as { EventSource: unknown }).EventSource = FakeEventSource;
    const fetchSpy = vi.spyOn(globalThis, "fetch");

    const qc = new QueryClient({ defaultOptions: { queries: { retry: false } } });
    qc.setQueryData(["ecm-ecos", "ridgeway"], { ecos: [] });

    try {
      const { unmount } = render(
        React.createElement(
          QueryClientProvider,
          { client: qc },
          React.createElement(StreamHarness, { tenant: "ridgeway", enabled: true }),
        ),
      );

      expect(fetchSpy).not.toHaveBeenCalled();
      expect(constructedUrls).toEqual([
        { url: "/api/v2/tenants/ridgeway/stream", init: { withCredentials: true } },
      ]);

      await act(async () => {
        for (const cb of listeners["connected"] ?? []) {
          cb({ data: JSON.stringify({ last_seq: 12 }) } as MessageEvent);
        }
        for (const cb of listeners["tenant_event"] ?? []) {
          cb({ data: JSON.stringify({ kind: "eco.implemented", seq: 13 }) } as MessageEvent);
        }
      });

      await waitFor(() => {
        expect(screen.getByTestId("sse-status")).toHaveTextContent("live");
        expect(screen.getByTestId("sse-seq")).toHaveTextContent("13");
        expect(screen.getByTestId("sse-kind")).toHaveTextContent("eco.implemented");
      });

      expect(qc.getQueryState(["ecm-ecos", "ridgeway"])?.isInvalidated).toBe(true);

      unmount();
      expect(closed).toBe(true);
    } finally {
      (globalThis as unknown as { EventSource: unknown }).EventSource = origEventSource;
    }
  });
});
