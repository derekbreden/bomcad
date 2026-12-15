import type { ReactNode } from "react";
import { countOf, formatShortDate } from "../../lib/format";
import { receiptUse, stockQty } from "./planningStock";

export type PlannedOrderKindNorm = "make" | "buy" | "subcontract" | "transfer";

export interface PlanningMd04Row {
  id: string;
  date: string;
  plant: string;
  partId: string;
  mrpElement: string;
  docRef: string;
  deltaQty: number;
  projectedAvail: number;
  safetyStock?: number;
  peggedTo: string;
  exception: string | null;
  plannedOrderKind?: PlannedOrderKindNorm;
  firmed?: boolean;
  sourcePlant?: string;
  vendorId?: string;
  segment?: string;
  mrpController?: string;
  exceptionCode?: string;
  recommendedDate?: string;
}

export interface PlannedOrderSummary {
  part?: string;
  plant?: string;
  id: string;
  kind?: PlannedOrderKindNorm;
  qty?: number;
  due?: string;
  start?: string;
  firmed?: boolean;
  sourcePlant?: string;
}

const kinds = [
  ["make", "Build"],
  ["buy", "Buy"],
  ["transfer", "Transfer"],
  ["subcontract", "Subcontract"],
] as const;

export function PlanningOrders({ rows, plans, partNameById, earliestByOrder, renderActions, onInspect }: {
  rows: PlanningMd04Row[];
  plans: Map<string, PlannedOrderSummary>;
  partNameById: Map<string, string>;
  earliestByOrder: Map<string, string>;
  renderActions: (row: PlanningMd04Row) => ReactNode;
  onInspect: (row: PlanningMd04Row) => void;
}) {
  return (
    <div className="table-wrap" data-testid="planning-orders">
      <table className="data-table stack-on-phone">
        <thead>
          <tr>
            <th>Part</th>
            <th>Plant</th>
            <th className="align-right">Qty</th>
            <th>Start</th>
            <th>Due</th>
            <th>Coverage</th>
            <th aria-label="Actions" />
          </tr>
        </thead>
        <tbody>
          {rows.length === 0 && (
            <tr><td colSpan={7}>No planned orders match this view.</td></tr>
          )}
          {kinds.flatMap(([kind, label]) => {
            const group = rows.filter((r) => (r.plannedOrderKind ?? "make") === kind)
              .sort((a, b) => a.date.localeCompare(b.date));
            if (!group.length) return [];
            return [
              <tr key={kind} className="planning-group-row">
                <td colSpan={7}>
                  <strong>{label}</strong>
                  <span className="cell-muted num"> · {countOf(group.length, "order")}</span>
                </td>
              </tr>,
              ...group.map((r) => {
                const plan = plans.get(r.docRef);
                const earliest = earliestByOrder.get(r.docRef);
                const use = receiptUse(r.deltaQty, r.projectedAvail, r.safetyStock);
                return (
                  <tr key={r.docRef} data-testid={`planned-order-${r.docRef}`}>
                    <td className="lead-on-phone">
                      <button type="button" className="record-link mono" title={`Show supply and demand for ${r.partId}`}
                        onClick={() => onInspect(r)}>{r.partId}</button>
                      <div className="cell-muted">{partNameById.get(r.partId)}</div>
                    </td>
                    <td data-label="Plant" className="nowrap">
                      {r.sourcePlant && `${r.sourcePlant} → `}{r.plant}
                      {r.segment && r.segment !== "Unrestricted" && <div className="cell-muted">{r.segment}</div>}
                    </td>
                    <td data-label="Qty" className="align-right num"><strong>{stockQty(r.deltaQty)}</strong></td>
                    <td data-label="Start" className="date-cell" title={plan?.start}>
                      {plan?.start ? formatShortDate(plan.start) : "—"}
                    </td>
                    <td data-label="Due" className="date-cell" title={r.date}>
                      {formatShortDate(r.date)}
                      {earliest && earliest > r.date && (
                        <div className="cell-muted" style={{ color: "var(--err-ink)" }}>Earliest {formatShortDate(earliest)}</div>
                      )}
                    </td>
                    <td data-label="Coverage" style={{ overflowWrap: "anywhere" }}>
                      {use ?? `Balance ${stockQty(r.projectedAvail)}`}
                      <div className="cell-muted">{r.firmed && "Firmed · "}{r.docRef}</div>
                    </td>
                    <td className="align-right row-actions">{renderActions(r)}</td>
                  </tr>
                );
              }),
            ];
          })}
        </tbody>
      </table>
    </div>
  );
}
