import type { BomRecord, ItemRecord, QuoteLineRecord, SalesOrderRecord } from "../../types/domain";
import type { QuoteStudy } from "../engineering/quoteStudy";
import { studyOf } from "./SalesStudy";
import { buildMaterials } from "./buildMaterials";
import type { MultiPlantPartDto } from "./InventoryRemnantsView";
import type { QuoteEntry } from "./SalesQuoteInput";
import { normalizeOrderUnit, type SalesItem } from "./SalesQuoteModel";

export const repeatOrderKey = (tenant: string, company: string) => ["repeat-order", tenant, company] as const;

export function repeatEntries(order: SalesOrderRecord): QuoteEntry[] {
  return order.lines.map((line, index) => {
    const study = index === 0 ? studyOf(order) : undefined;
    return {
      previousLine: line.line_no, part: study?.partId ?? line.item_id,
      unit: study?.unit ?? line.unit, quantity: line.qty_ordered, price: null,
      description: study?.description || line.description || line.item_id,
    };
  });
}

export function repeatProblem(order: SalesOrderRecord, entries: QuoteEntry[], catalog: SalesItem[]) {
  if (order.currency !== "USD") return "Start a new quote in dollars to price this " + order.currency + " order.";
  for (const [i, entry] of entries.entries()) {
    const old = order.lines.find(l => l.line_no === entry.previousLine);
    if (!old) continue;
    const item = catalog.find(it => it.id === entry.part);
    const label = "Line " + (i + 1) + " · " + entry.part + ". ";
    if (!item) return label + "Choose a current catalog item or remove this line.";
    if (entry.unit !== item.base_unit || entry.unit !== normalizeOrderUnit(entry.unit)) {
      return label + "Check the unit against the current catalog.";
    }
    if ((old.is_configured_mto || old.configured_sku) && !(i === 0 && studyOf(order))) {
      return label + "Review this configuration before quoting. Choose a current item or remove this line.";
    }
  }
}

export function repeatStudy(
  tenant: string, order: SalesOrderRecord, quantity: number, effectiveDate: string, repeatRequest: string,
  items: ItemRecord[], boms: BomRecord[],
): QuoteStudy {
  return repriceStudy(tenant, studyOf(order), order.company, order.plant_id, "order " + order.id,
    quantity, effectiveDate, repeatRequest, items, boms);
}

export function repriceStudy(
  tenant: string, source: QuoteStudy | undefined, company: string, plant: string, from: string,
  quantity: number, effectiveDate: string, repeatRequest: string, items: ItemRecord[], boms: BomRecord[],
): QuoteStudy {
  if (!Number.isSafeInteger(quantity) || quantity < 1 || quantity > 100000) {
    throw new Error("Use 1 to 100,000 whole units for the new batch.");
  }
  if (!source?.evidence || source.company !== company || source.tenant !== tenant ||
    (source.plant && source.plant !== plant)) {
    throw new Error("Reopen the change in BOM to check this design and plant.");
  }
  const basis = { ...source, effectiveDate };
  const materials = buildMaterials(basis, plant, items, boms, []);
  const revised = materials.reprice(quantity);
  if (!revised) {
    throw new Error("The active bill of materials no longer matches this revision. Check the design in BOM before quoting.");
  }
  const { ticketId: _ticketId, ...study } = basis;
  return {
    ...study, ...revised, unitPrice: "",
    evidence: {
      ...source.evidence, repeatRequest, effectiveDate, revisionOf: undefined,
      reason: "New batch of " + source.partId + " revision " + source.toRevision + " from " + from + ".",
      workOrders: [], salesOrders: [], shortages: "", orderImpact: "",
    },
  };
}

export function repeatStock(
  order: SalesOrderRecord, entries: QuoteEntry[], entry: QuoteEntry, parts: MultiPlantPartDto[],
) {
  const original = order.lines.find(l => l.line_no === entry.previousLine);
  if (!original || original.is_configured_mto) return;
  const plantFor = (line: QuoteEntry) => {
    const cfg = order.lines.find(l => l.line_no === line.previousLine)?.configuration_json;
    return String(cfg?.fulfillment_plant_id || order.plant_id);
  };
  const plant = plantFor(entry);
  const shelf = parts.find(p => p.part_id === entry.part)?.by_plant.find(b => b.plant_id === plant);
  if (!shelf) return;
  const available = Number(shelf.available);
  const demand = Number(shelf.open_demand_qty);
  const reserve = Number(shelf.safety_stock);
  const free = Math.max(0, Number((available - demand - reserve).toFixed(6)));
  const required = entries.filter(e => e.part === entry.part && plantFor(e) === plant)
    .reduce((sum, e) => sum + Number(e.quantity), 0);
  if (![free, required].every(Number.isFinite) || required <= 0) return;
  return { plant, free, demand, reserve, required, short: Math.max(0, Number((required - free).toFixed(6))) };
}

export function repeatReference(lines: QuoteLineRecord[], entries: QuoteEntry[], order: SalesOrderRecord, extra: string) {
  for (const [i, line] of lines.entries()) {
    if (i && !entries[i].previousLine) continue;
    line.configuration_json = {
      ...line.configuration_json,
      repeat_order_id: order.id,
      ...(entries[i].recorded && { repeat_cost: entries[i].recorded }),
      ...(i === 0 && extra && { additional_batch_cost: Number(extra).toFixed(2) }),
      ...(entries[i].previousLine != null && { repeat_line_no: entries[i].previousLine }),
    };
  }
}
