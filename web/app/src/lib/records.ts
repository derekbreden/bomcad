import type { DestinationId } from "../types/domain";

/** Every kind of record a screen can point at by its reference. */
export type RecordKind =
  | "part"
  | "drawing"
  | "cad_file"
  | "eco"
  | "ncr"
  | "capa"
  | "service_visit"
  | "issue"
  | "work_order"
  | "sales_order"
  | "quote"
  | "customer"
  | "purchase_order"
  | "escalation"
  | "journal_entry";

export const RECORD_KIND_LABELS: Record<RecordKind, string> = {
  part: "Part",
  drawing: "Drawing",
  cad_file: "CAD file",
  eco: "ECO",
  ncr: "NCR",
  capa: "CAPA",
  service_visit: "Job",
  issue: "Issue",
  work_order: "Work order",
  sales_order: "Sales order",
  quote: "Quote",
  customer: "Customer",
  purchase_order: "Purchase order",
  escalation: "Escalation",
  journal_entry: "Journal entry",
};

export interface RecordRoute {
  destination: DestinationId;
  hints: Record<string, string>;
}

/**
 * Where a record of each kind opens, and the navigation hints that open it there. The
 * destination's view consumes the hints on mount, or at once when it is already showing.
 */
export function recordRoute(kind: RecordKind, rawId: string): RecordRoute | null {
  const id = rawId.trim();
  if (!id) return null;
  switch (kind) {
    case "part":
      return { destination: "eng.parts", hints: { "bomcad.parts.focusPartId": id } };
    case "drawing":
    case "cad_file":
      return { destination: "eng.parts", hints: { "bomcad.parts.focusFileId": id } };
    case "eco":
      return { destination: "eng.eco", hints: { "bomcad.eco.focusEcoId": id } };
    case "ncr":
      return {
        destination: "ops.quality",
        hints: { "bomcad.quality.tab": "ncrs", "bomcad.quality.focusNcrId": id },
      };
    case "capa":
      return {
        destination: "ops.quality",
        hints: { "bomcad.quality.tab": "capas", "bomcad.quality.focusCapaId": id },
      };
    case "service_visit":
      return { destination: "work.jobs", hints: { "bomcad.work.focusVisitId": id } };
    case "issue":
      return { destination: "work.issues", hints: { "bomcad.issues.focusIssueKey": id } };
    case "work_order":
      return {
        destination: "ops.mes",
        hints: { "bomcad.mes.focusWorkOrderId": id, "bomcad.mes.viewMode": "table" },
      };
    case "sales_order":
      return {
        destination: "ops.sales",
        hints: { "bomcad.sales.tab": "orders", "bomcad.sales.focusOrderId": id },
      };
    case "quote":
      return {
        destination: "ops.quotes",
        hints: { "bomcad.sales.tab": "quotes", "bomcad.sales.focusQuoteId": id },
      };
    case "customer":
      return {
        destination: "ops.sales",
        hints: { "bomcad.sales.tab": "customers", "bomcad.sales.focusCustomerId": id },
      };
    case "purchase_order":
      return { destination: "ops.purchasing", hints: { "bomcad.purchasing.focusPoId": id } };
    case "escalation":
      return { destination: "ops.escalations", hints: { "bomcad.escalations.focusId": id } };
    case "journal_entry":
      return { destination: "books.reports", hints: { "bomcad.books.reportsTab": "general-ledger" } };
  }
}
