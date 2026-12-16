import { useCallback, type ReactNode } from "react";
import { useQueryClient } from "@tanstack/react-query";
import { inBrowserSample } from "../lib/browserSample";
import { sampleProductionOrder } from "../areas/operations/sampleProductionOrder";
import { emitNavHints } from "../lib/navHints";
import { RECORD_KIND_LABELS, recordRoute, type RecordKind } from "../lib/records";
import { sampleCompanies } from "../lib/studios";
import { useAppState } from "../state/AppStateContext";
import type { WorkOrderRecord } from "../types/domain";

/** Opens any record where it lives: the destination that owns it, focused on that record. */
export function useOpenRecord(): (kind: RecordKind, id: string) => void {
  const { navigate, activeTenant, inspect } = useAppState();
  const client = useQueryClient();
  return useCallback(
    (kind: RecordKind, id: string) => {
      const factory = sampleCompanies.enterprise_mfg;
      if (inBrowserSample && activeTenant === factory.slug && kind === "part") {
        emitNavHints({ [`bomcad.inventory.item.${activeTenant}.${factory.code}`]: id });
        navigate("ops.inventory");
        return;
      }
      if (inBrowserSample && kind === "work_order") {
        const key = ["master", activeTenant, "work-orders"];
        type Orders = { items: { data: WorkOrderRecord }[] };
        const records = client.getQueryData<Orders>(key) ?? client.getQueryDefaults(key).initialData as Orders | undefined;
        const work = records?.items.find(row => row.data.id === id)?.data;
        if (work) {
          const sale = work.sales_order_id && recordRoute("sales_order", work.sales_order_id);
          inspect(sampleProductionOrder(activeTenant, work, sale ? () => {
            emitNavHints(sale.hints);
            navigate(sale.destination);
          } : undefined));
          return;
        }
      }
      const route = recordRoute(kind, id);
      if (!route) return;
      emitNavHints(route.hints);
      navigate(route.destination);
    },
    [activeTenant, client, inspect, navigate],
  );
}

interface RecordLinkProps {
  kind: RecordKind;
  id: string;
  /** What the link reads; the record's reference when omitted. */
  children?: ReactNode;
  /** Runs before the record opens, e.g. to close the drawer the link sits in. */
  onOpen?: () => void;
  mono?: boolean;
  testId?: string;
}

/** A record reference that opens the record, written the same way on every screen. */
export function RecordLink({ kind, id, children, onOpen, mono = true, testId }: RecordLinkProps) {
  const openRecord = useOpenRecord();
  return (
    <button
      type="button"
      className={`record-link${mono ? " mono" : ""}`}
      data-testid={testId}
      title={`Open ${RECORD_KIND_LABELS[kind].toLowerCase()} ${id}`}
      onClick={(event) => {
        event.stopPropagation();
        onOpen?.();
        openRecord(kind, id);
      }}
    >
      {children ?? id}
    </button>
  );
}
