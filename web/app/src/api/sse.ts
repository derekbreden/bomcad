/**
 * Live Per-Tenant SSE Subscription (`/api/v2/tenants/{tenant}/stream`)
 *
 * - Invalidates exact TanStack Query keys used across Engineering, Operations, Books, Quality,
 *   ECM, MRP, Proposals, and SAP HANA views.
 * - Uses `fetch()` streaming with `Authorization: Bearer <token>` whenever a Bearer token is
 *   stored in `localStorage` (because native browser `EventSource` cannot send auth headers),
 *   falling back to native `EventSource(..., { withCredentials: true })` for cookie sessions.
 */

import { useEffect, useRef, useState } from "react";
import { useQueryClient, type QueryClient } from "@tanstack/react-query";
import { getApiBaseUrl, getStoredBearerToken } from "./client";

export type StreamStatus = "connecting" | "live" | "offline";

export interface ParsedSseFrame {
  event: string;
  data: string;
}

export interface TenantEventStreamOptions {
  onEvent?: (event: { kind: string; seq?: number; payload?: Record<string, unknown> }) => void;
}

const BOOKS_FINANCE_KEY_ROOTS = [
  "statements",
  "finance-statements",
  "trial-balance",
  "dimension-pnl",
  "finance-dimension-pnl",
  "books-overview-statements",
  "books-invoices",
  "books-estimates",
  "books-deposits",
  "books-bills",
  "books-statements",
  "books-undeposited",
  "books-payee-rules",
  "books-statement-suggest",
  "books-reconcile-status",
  "books-assets",
  "books-loans",
  "books-loan-amortization",
  "books-fuel-summary",
  "books-fuel-list",
  "payroll-filing-summary",
  "books-routes",
  "books-visits",
  "books-service-customers",
  "books-service-profitability",
  "books-receipts",
  "books-checks",
  "books-checks-next-number",
  "books-1099",
  "books-accounts",
  "books-pos",
  "books-po-receipts",
  "books",
] as const;

const OPS_MRP_LEDGER_KEY_ROOTS = [
  "mrp-md04",
  "mrp-md07",
  "mrp-cm25",
  "mrp-pegging",
  "mrp-exception-triage",
  "ledger-stock",
  "ledger-remnants",
  "mes-executions",
  "breakdowns",
  "work-orders",
  "ops-work-orders",
  "wo-costing",
  "master-work-orders",
  "master-sales-orders",
  "master-plants",
  "books-pos",
  "books-po-receipts",
  "sales-quotes",
  "master",
] as const;

const QUALITY_KEY_ROOTS = [
  "quality-gauges",
  "quality-plans",
  "quality-inspections",
  "quality-ncrs",
  "quality-capas",
] as const;

const CAD_ECM_KEY_ROOTS = [
  "cad",
  "cad-materials-overlay",
  "ecm-ecos",
  "ecos",
  "tenant-files",
  "master",
] as const;

const PROPOSAL_KEY_ROOTS = ["proposals", "proposals-badge"] as const;

const HANA_KEY_ROOTS = [
  "hana-coverage",
  "hana-compare-source",
  "hana-sales-orders",
  "hana-special-stock",
  "hana-mrp-plan",
  "hana-procure-orders",
  "hana-finance-ledgers",
  "hana-finance-grir",
  "hana-finance-controlling",
  "hana-finance-treasury",
  "hana-finance-change-audit",
  "hana-ops-wm-pm-qm",
  "hana-wm-pm-qm",
  "hana-wm-pm-qm-inv",
  "hana-engineering-plm",
  "hana-engineering-plm-parts",
  "hana-lineage",
  "hana-search-extensions",
] as const;

const OVERVIEW_KEY_ROOTS = ["overview", "shell-overview"] as const;

/**
 * Computes the exact set of TanStack Query key prefixes to invalidate for a given
 * tenant event kind.
 */
export function getInvalidationQueryKeys(
  tenant: string,
  kind: string,
): ReadonlyArray<readonly [string, string]> {
  const normalized = kind.trim().toLowerCase();
  const roots = new Set<string>(OVERVIEW_KEY_ROOTS);

  const addAll = (list: readonly string[]) => {
    for (const root of list) roots.add(root);
  };

  if (
    normalized.startsWith("books.") ||
    normalized.startsWith("finance.") ||
    normalized.startsWith("journal.") ||
    normalized.startsWith("period.") ||
    normalized.startsWith("bank.")
  ) {
    addAll(BOOKS_FINANCE_KEY_ROOTS);
  } else if (
    normalized.startsWith("mrp.") ||
    normalized.startsWith("ledger.") ||
    normalized.startsWith("mes.") ||
    normalized.startsWith("stock.") ||
    normalized.startsWith("remnant.") ||
    normalized.startsWith("procure.") ||
    normalized.startsWith("po.") ||
    normalized.startsWith("wo.") ||
    normalized.startsWith("so.") ||
    normalized.startsWith("sales.") ||
    normalized.startsWith("ops.") ||
    normalized.startsWith("pm.") ||
    normalized.startsWith("maintenance.")
  ) {
    addAll(OPS_MRP_LEDGER_KEY_ROOTS);
  } else if (
    normalized.startsWith("quality.") ||
    normalized.startsWith("qa.") ||
    normalized.startsWith("inspection.") ||
    normalized.startsWith("gauge.") ||
    normalized.startsWith("ncr.") ||
    normalized.startsWith("capa.")
  ) {
    addAll(QUALITY_KEY_ROOTS);
  } else if (
    normalized.startsWith("cad.") ||
    normalized.startsWith("eco.") ||
    normalized.startsWith("ecm.") ||
    normalized.startsWith("file.") ||
    normalized.startsWith("files.")
  ) {
    addAll(CAD_ECM_KEY_ROOTS);
  } else if (normalized.startsWith("proposal.") || normalized.startsWith("analyzer.")) {
    addAll(PROPOSAL_KEY_ROOTS);
    if (normalized === "proposal.executed" || normalized.includes("executed")) {
      addAll(BOOKS_FINANCE_KEY_ROOTS);
      addAll(OPS_MRP_LEDGER_KEY_ROOTS);
      addAll(QUALITY_KEY_ROOTS);
    }
  } else if (normalized.startsWith("hana.")) {
    addAll(HANA_KEY_ROOTS);
  } else if (normalized.startsWith("integration.") || normalized.startsWith("migration.")) {
    roots.add("integrations-status");
    roots.add("integration-credentials");
    roots.add("integrations-credentials");
    roots.add("nexus-summary");
    addAll(BOOKS_FINANCE_KEY_ROOTS);
    roots.add("master");
  } else {
    roots.add("master");
  }

  return Array.from(roots, (root) => [root, tenant] as const);
}

/**
 * Invalidates both exact `[root, tenant]` query keys and wildcarded prefix namespaces
 * (`master-*`, `quality-*`, `hana-*`) for the matching domain.
 */
export function invalidateTenantQueriesForEvent(
  queryClient: QueryClient,
  tenant: string,
  kind: string,
): void {
  const keys = getInvalidationQueryKeys(tenant, kind);
  for (const queryKey of keys) {
    void queryClient.invalidateQueries({ queryKey });
  }

  const normalized = kind.trim().toLowerCase();
  const wildcardPrefixes: string[] = [];
  if (normalized.startsWith("master.") || normalized.startsWith("company.") || normalized === "proposal.executed") {
    wildcardPrefixes.push("master-");
  }
  if (normalized.startsWith("quality.") || normalized.startsWith("qa.")) {
    wildcardPrefixes.push("quality-");
  }
  if (normalized.startsWith("hana.")) {
    wildcardPrefixes.push("hana-");
  }

  if (wildcardPrefixes.length > 0) {
    void queryClient.invalidateQueries({
      predicate: (query) => {
        const key = query.queryKey;
        const first = key[0];
        if (key.length < 2 || key[1] !== tenant || typeof first !== "string") return false;
        return wildcardPrefixes.some((prefix) => first.startsWith(prefix));
      },
    });
  }
}

/**
 * Parses buffered SSE text into complete `{ event, data }` frames plus remaining incomplete buffer.
 */
export function parseSseBuffer(buffer: string): {
  frames: ParsedSseFrame[];
  remainder: string;
} {
  const normalized = buffer.replace(/\r\n/g, "\n");
  const parts = normalized.split("\n\n");
  const remainder = parts.pop() ?? "";
  const frames: ParsedSseFrame[] = [];

  for (const rawBlock of parts) {
    const block = rawBlock.trim();
    if (!block) continue;
    let eventName = "message";
    const dataLines: string[] = [];
    for (const line of block.split("\n")) {
      if (!line || line.startsWith(":")) continue;
      if (line.startsWith("event:")) {
        eventName = line.slice(6).trim() || "message";
      } else if (line.startsWith("data:")) {
        dataLines.push(line.slice(5).trimStart());
      }
    }
    if (dataLines.length > 0) {
      frames.push({ event: eventName, data: dataLines.join("\n") });
    }
  }

  return { frames, remainder };
}

export function useTenantEventStream(
  tenant: string | null,
  enabled: boolean,
  options?: TenantEventStreamOptions,
): {
  status: StreamStatus;
  lastSeq: number | null;
  lastEventKind: string | null;
} {
  const queryClient = useQueryClient();
  const [status, setStatus] = useState<StreamStatus>("offline");
  const [lastSeq, setLastSeq] = useState<number | null>(null);
  const [lastEventKind, setLastEventKind] = useState<string | null>(null);
  const onEventRef = useRef(options?.onEvent);
  onEventRef.current = options?.onEvent;

  useEffect(() => {
    if (!enabled || !tenant) {
      setStatus("offline");
      return;
    }

    const base = getApiBaseUrl();
    const url = `${base}/tenants/${encodeURIComponent(tenant)}/stream`;
    const bearerToken = getStoredBearerToken();
    let closed = false;

    const handleFrame = (eventName: string, rawData: string) => {
      if (closed) return;
      setStatus("live");
      if (eventName === "connected") {
        try {
          const payload = JSON.parse(rawData) as { last_seq?: number };
          if (typeof payload.last_seq === "number") setLastSeq(payload.last_seq);
        } catch {
          // Ignore malformed init frame
        }
        return;
      }

      try {
        const payload = JSON.parse(rawData) as {
          kind?: string;
          event_type?: string;
          event?: string;
          seq?: number;
          [key: string]: unknown;
        };
        if (typeof payload.seq === "number") setLastSeq(payload.seq);
        const kind = payload.kind ?? payload.event_type ?? payload.event ?? "tenant.updated";
        setLastEventKind(kind);
        invalidateTenantQueriesForEvent(queryClient, tenant, kind);
        onEventRef.current?.({
          kind,
          seq: typeof payload.seq === "number" ? payload.seq : undefined,
          payload,
        });
      } catch {
        setLastEventKind("tenant.updated");
        invalidateTenantQueriesForEvent(queryClient, tenant, "tenant.updated");
        onEventRef.current?.({ kind: "tenant.updated" });
      }
    };

    // Path 1: Bearer token present -> stream via fetch() because native EventSource drops Authorization headers.
    if (bearerToken) {
      if (typeof fetch !== "function") {
        setStatus("offline");
        return;
      }
      let controller: AbortController | null = null;
      let reconnectTimer: ReturnType<typeof setTimeout> | null = null;
      let backoffMs = 1_000;

      const connectFetchStream = async () => {
        if (closed) return;
        controller = new AbortController();
        setStatus("connecting");
        try {
          const response = await fetch(url, {
            method: "GET",
            headers: {
              Authorization: `Bearer ${bearerToken}`,
              Accept: "text/event-stream",
              "Cache-Control": "no-cache",
            },
            credentials: "include",
            signal: controller.signal,
          });

          if (!response.ok || !response.body) {
            throw new Error(`SSE HTTP ${response.status}`);
          }

          if (closed) return;
          setStatus("live");
          backoffMs = 1_000;

          const reader = response.body.getReader();
          const decoder = new TextDecoder();
          let buffer = "";

          while (!closed) {
            const { value, done } = await reader.read();
            if (done) break;
            if (value) {
              buffer += decoder.decode(value, { stream: true });
              const { frames, remainder } = parseSseBuffer(buffer);
              buffer = remainder;
              for (const frame of frames) {
                handleFrame(frame.event, frame.data);
              }
            }
          }
        } catch {
          // Handled via reconnect scheduling below unless closed.
        }

        if (!closed) {
          setStatus("offline");
          const delay = backoffMs;
          backoffMs = Math.min(backoffMs * 2, 15_000);
          reconnectTimer = setTimeout(() => {
            void connectFetchStream();
          }, delay);
        }
      };

      void connectFetchStream();

      return () => {
        closed = true;
        if (reconnectTimer) clearTimeout(reconnectTimer);
        controller?.abort();
      };
    }

    // Path 2: Cookie / loopback session -> native EventSource with credentials.
    if (typeof EventSource === "undefined") {
      setStatus("offline");
      return;
    }

    setStatus("connecting");
    const source = new EventSource(url, { withCredentials: true });

    source.addEventListener("connected", (ev) => {
      handleFrame("connected", String((ev as MessageEvent).data ?? ""));
    });

    source.addEventListener("tenant_event", (ev) => {
      handleFrame("tenant_event", String((ev as MessageEvent).data ?? ""));
    });

    source.onmessage = (ev) => {
      handleFrame("message", String(ev.data ?? ""));
    };

    source.onerror = () => {
      if (!closed) setStatus("offline");
    };

    return () => {
      closed = true;
      source.close();
    };
  }, [tenant, enabled, queryClient]);

  return { status, lastSeq, lastEventKind };
}
