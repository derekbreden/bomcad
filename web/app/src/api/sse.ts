/**
 * Live Per-Tenant SSE Subscription (`/api/v2/tenants/{tenant}/stream`)
 *
 * Automatically invalidates targeted TanStack Query caches on backend events
 * without polling or 24-HTTP-call waterfalls.
 */

import { useEffect, useState } from "react";
import { useQueryClient } from "@tanstack/react-query";
import { getApiBaseUrl } from "./client";

export type StreamStatus = "connecting" | "live" | "offline";

export function useTenantEventStream(tenant: string | null, enabled: boolean): {
  status: StreamStatus;
  lastSeq: number | null;
  lastEventKind: string | null;
} {
  const queryClient = useQueryClient();
  const [status, setStatus] = useState<StreamStatus>("offline");
  const [lastSeq, setLastSeq] = useState<number | null>(null);
  const [lastEventKind, setLastEventKind] = useState<string | null>(null);

  useEffect(() => {
    if (!enabled || !tenant || typeof EventSource === "undefined") {
      setStatus("offline");
      return;
    }

    const base = getApiBaseUrl();
    const url = `${base}/tenants/${encodeURIComponent(tenant)}/stream`;
    let closed = false;
    setStatus("connecting");

    const source = new EventSource(url, { withCredentials: true });

    const invalidateForKind = (kind: string) => {
      setLastEventKind(kind);
      if (kind.startsWith("books.") || kind.startsWith("finance.")) {
        void queryClient.invalidateQueries({ queryKey: ["statements", tenant] });
        void queryClient.invalidateQueries({ queryKey: ["trial-balance", tenant] });
        void queryClient.invalidateQueries({ queryKey: ["dimension-pnl", tenant] });
        void queryClient.invalidateQueries({ queryKey: ["books", tenant] });
      } else if (kind.startsWith("mrp.") || kind.startsWith("ledger.") || kind.startsWith("mes.")) {
        void queryClient.invalidateQueries({ queryKey: ["mrp", tenant] });
        void queryClient.invalidateQueries({ queryKey: ["stock", tenant] });
        void queryClient.invalidateQueries({ queryKey: ["remnants", tenant] });
      } else if (kind.startsWith("cad.") || kind.startsWith("eco.")) {
        void queryClient.invalidateQueries({ queryKey: ["cad", tenant] });
        void queryClient.invalidateQueries({ queryKey: ["master", tenant] });
      } else if (kind.startsWith("proposal.")) {
        void queryClient.invalidateQueries({ queryKey: ["proposals", tenant] });
      } else {
        void queryClient.invalidateQueries({ queryKey: ["master", tenant] });
      }
    };

    source.addEventListener("connected", (ev) => {
      if (closed) return;
      setStatus("live");
      try {
        const payload = JSON.parse((ev as MessageEvent).data) as { last_seq?: number };
        if (typeof payload.last_seq === "number") setLastSeq(payload.last_seq);
      } catch {
        // Ignore malformed init frame
      }
    });

    source.addEventListener("tenant_event", (ev) => {
      if (closed) return;
      setStatus("live");
      try {
        const payload = JSON.parse((ev as MessageEvent).data) as { kind?: string; seq?: number };
        if (typeof payload.seq === "number") setLastSeq(payload.seq);
        invalidateForKind(payload.kind ?? "tenant.updated");
      } catch {
        invalidateForKind("tenant.updated");
      }
    });

    source.onmessage = (ev) => {
      if (closed) return;
      setStatus("live");
      try {
        const payload = JSON.parse(ev.data) as { kind?: string };
        invalidateForKind(payload.kind ?? "tenant.updated");
      } catch {
        invalidateForKind("tenant.updated");
      }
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
