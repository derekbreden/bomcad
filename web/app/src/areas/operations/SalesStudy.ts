import type { QuoteStudy } from "../engineering/quoteStudy";
import { savedMachine } from "../engineering/machineTime";
import type { QuoteLineRecord, SalesOrderRecord } from "../../types/domain";
import type { UnifiedQuoteRow } from "./SalesQuoteModel";

export function studyOf(quote: UnifiedQuoteRow | SalesOrderRecord | null | undefined) {
  const study = quote?.lines[0]?.configuration_json?.study as QuoteStudy | undefined;
  return study?.partId && study.toRevision && study.quantity > 0 && Array.isArray(study.components) ? study : undefined;
}

export function quoteStudyWithCosts(study: QuoteStudy, configuration?: Record<string, unknown> | null): QuoteStudy {
  const extra = configuration?.additional_batch_cost;
  const additionalBatchCost = typeof extra === "string" || typeof extra === "number" && Number.isFinite(extra)
    ? String(extra) : study.additionalBatchCost;
  return { ...study, additionalBatchCost, machineTime: savedMachine(configuration) ?? study.machineTime };
}

export function requestedShipDate(quote: UnifiedQuoteRow) {
  const date = (quote.lines[0] ?? quote.qtyOptions[0]?.batch)?.configuration_json?.requested_ship_date;
  return typeof date === "string" && /^\d{4}-\d\d-\d\d$/.test(date) ? date : undefined;
}

export function acceptedShipDate(quote: UnifiedQuoteRow) {
  return ["approved","accepted"].includes(quote.status) ? requestedShipDate(quote) : undefined;
}

export function revisionLine(study: QuoteStudy, extra: string, shipDate: string): Partial<QuoteLineRecord> {
  const { additionalBatchCost: _allowance, machineTime, ...revision } = study;
  const fullCost = study.materialCost === null ? null : study.materialCost + Number(extra);
  return {
    is_configured_mto: true,
    configured_routing_json: study.plant ? { plant: study.plant } : undefined,
    configured_bom_json: { lines: study.components },
    configuration_json: {
      study: revision,
      ...(machineTime && { machine_time: machineTime }),
      ...(shipDate && { requested_ship_date: shipDate }),
      ...(extra && { additional_batch_cost: Number(extra).toFixed(2) }),
      ...(fullCost !== null && { estimated_unit_cost: (fullCost / study.quantity).toFixed(6) }),
    },
  };
}

export function requiredParts(quote: UnifiedQuoteRow) {
  const parts = new Map<string, number>();
  function add(part: string, quantity: number) {
    parts.set(part, (parts.get(part) ?? 0) + quantity);
  }
  for (const line of quote.lines) {
    if (line.item_id && !line.is_configured_mto && line.item_id !== "SERVICE") add(line.item_id, Number(line.qty));
  }
  return parts;
}
