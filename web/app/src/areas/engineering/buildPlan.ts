import { parseDecimal } from "../../lib/format";
import type { BomLineRecord, BomRecord, ItemRecord } from "../../types/domain";

export interface PlantStock {
  onHand: number | null;
  projected: number;
  transferable: number;
  details: [string, number][];
}

export interface PartStock {
  byPlant: Map<string, PlantStock>;
  suggestedTransfers: Map<string, { from: string; qty: number }>;
}

export interface BuildData {
  bomByParent: ReadonlyMap<string, BomRecord>;
  itemById: ReadonlyMap<string, ItemRecord>;
  stockByPart: ReadonlyMap<string, PartStock>;
  date: string;
}

interface Requirement {
  key: string;
  id: string;
  plantId: string;
  name: string;
  level: number;
  makeOrBuy: "Make" | "Buy" | null;
  unit: string;
  qtyPerAssembly: number;
  qtyPerBatch?: number;
  scrapPct: number;
  requiredQty: number;
  unitCost: number | null;
  /** Only occurrences not already priced by a parent assembly. */
  rollupQty: number;
}

export interface BomExplosionLine extends Requirement {
  stock: PlantStock | null;
  suggestedTransfer: { from: string; qty: number } | null;
  elsewhere: { plant: string; qty: number } | null;
  usableQty: number;
  shortageQty: number;
  moqRoundedOrderQty: number;
}

export const materialQty = (n: number) => Math.round(n * 10000) / 10000;

export function coveredAssemblies(line: BomExplosionLine) {
  const available = materialQty(line.usableQty - (line.qtyPerBatch ?? 0));
  if (available < 0) return 0;
  if (line.qtyPerAssembly <= 0) return Infinity;
  return Math.floor(available / line.qtyPerAssembly + 1e-9);
}

export function componentUsage(line: BomExplosionLine) {
  if (!line.qtyPerBatch) return line.qtyPerAssembly + " " + line.unit;
  const each = line.qtyPerAssembly ? line.qtyPerAssembly + " " + line.unit + " each + " : "";
  return each + line.qtyPerBatch + " " + line.unit + " per batch";
}

export function standardCost(value: string | number | null | undefined): number | null {
  if (value == null || String(value).trim() === "") return null;
  const cost = Number(value);
  return Number.isFinite(cost) && cost >= 0 ? cost : null;
}

export function materialCost(lines: BomExplosionLine[]): number | null {
  let total = 0;
  for (const { rollupQty, unitCost } of lines) {
    if (rollupQty === 0) continue;
    if (unitCost === null) return null;
    total += rollupQty * unitCost;
  }
  return Number.isFinite(total) ? total : null;
}

export function materialBasis(lines: BomExplosionLine[]) {
  return lines.map(({ id, name, unit, rollupQty, unitCost }) => ({
    id, name, unit, quotedQty: rollupQty, unitCost,
  }));
}

type Validity = Pick<BomLineRecord, "valid_from" | "valid_to"> & { effective_from?: string; effective_to?: string };

export function stillValid(line: Validity, date: string) {
  const to = (line.effective_to ?? line.valid_to ?? "").trim();
  return !to || date <= to;
}

export function effectiveOn(line: Validity, date: string) {
  const from = (line.effective_from ?? line.valid_from ?? "").trim();
  return (!from || from <= date) && stillValid(line, date);
}

function source(item?: ItemRecord): Requirement["makeOrBuy"] {
  if (!item) return null;
  return ["purchased", "raw_bar_stock", "service"].includes(item.kind) ? "Buy" : "Make";
}

export function orderQuantity(shortage: number, item: ItemRecord | undefined, plant: string) {
  if (shortage <= 0) return 0;
  const planning = item?.plant_mrp?.[plant];
  const lot = parseDecimal(planning?.min_lot_size);
  const multiple = parseDecimal(planning?.rounding_value);
  const order = Math.max(shortage, lot);
  return materialQty(multiple > 0 ? Math.ceil(materialQty(order) / multiple - 1e-9) * multiple : order);
}

function supply(need: Requirement, { stockByPart, itemById }: BuildData): BomExplosionLine {
  const { id, plantId } = need;
  const part = stockByPart.get(id);
  const stock = part?.byPlant.get(plantId) ?? null;
  let elsewhere: BomExplosionLine["elsewhere"] = null;
  for (const [plant, position] of part?.byPlant ?? []) {
    if (plant !== plantId && position.transferable > (elsewhere?.qty ?? 0)) {
      elsewhere = { plant, qty: position.transferable };
    }
  }
  const usable = Math.max(0, stock?.projected ?? 0);
  const shortage = Math.max(0, materialQty(need.requiredQty - usable));
  return {
    ...need,
    stock,
    suggestedTransfer: part?.suggestedTransfers.get(plantId) ?? null,
    elsewhere,
    usableQty: materialQty(usable),
    shortageQty: materialQty(shortage),
    moqRoundedOrderQty: orderQuantity(shortage, itemById.get(id), plantId),
  };
}

/** Both the released assembly and the proposed revision use this same plant and cost basis. */
export function buildPlan(root: BomRecord, quantity: number, data: BuildData) {
  const needs = new Map<string, Requirement>();
  const direct = new Map<string, { part_id: string; unit: string; amount: number; fixedAmount: number }>();
  const path = new Set<string>();
  const fixedLines = new Set<BomLineRecord>();
  let inactiveDatuvCount = 0;
  const expand = (bom: BomRecord, perAssembly: number, included: boolean, fixedBatch = false, issued = true) => {
    path.add(bom.parent_item_id);
    const plantId = bom.plant_id?.trim() || root.plant_id?.trim() || "";
    const base = Math.max(0.0001, parseDecimal(bom.base_qty) || 1);
    for (const line of bom.lines) {
      if (line.is_by_product || line.is_optional) continue;
      if (!effectiveOn(line, data.date)) {
        inactiveDatuvCount++;
        continue;
      }
      if (line.fixed_qty) {
        if (fixedLines.has(line)) continue;
        fixedLines.add(line);
      }
      const raw = parseDecimal(line.qty_per);
      if (raw <= 0) continue;
      const id = line.component_item_id;
      const scrapPct = parseDecimal(line.component_scrap_pct);
      const per = line.fixed_qty ? raw : raw / base * (1 + scrapPct / 100) * perAssembly;
      const fixed = fixedBatch || !!line.fixed_qty;
      const child = path.has(id) || path.size >= 6 ? undefined : data.bomByParent.get(id);
      const item = data.itemById.get(id);
      if ((line.is_phantom || item?.kind === "phantom" || item?.plant_mrp?.[plantId]?.special_procurement === "phantom50") && child) {
        expand(child, per, included, fixed, issued);
        continue;
      }
      const unitCost = standardCost(item?.standard_unit_cost_6dp);
      const pricedParent = unitCost !== null && unitCost > 0;
      const contributes = !included && (!child || pricedParent || unitCost === null);
      const demand = materialQty(fixed ? per : per * quantity);
      const unit = (line.unit || item?.base_unit || "ea").trim().toLowerCase();
      if (issued) {
        const issueKey = id + "|" + unit;
        const amount = materialQty((direct.get(issueKey)?.amount ?? 0) + demand);
        const fixedAmount = materialQty((direct.get(issueKey)?.fixedAmount ?? 0) + (fixed ? demand : 0));
        direct.set(issueKey, { part_id: id, unit, amount, fixedAmount });
      }
      const key = plantId + "|" + id;
      const prior = needs.get(key);
      needs.set(key, {
        key, plantId, id, unitCost, scrapPct,
        name: item?.name || id,
        makeOrBuy: source(item),
        unit,
        level: Math.min(prior?.level ?? path.size, path.size),
        qtyPerAssembly: materialQty((prior?.qtyPerAssembly ?? 0) + (fixed ? 0 : per)),
        qtyPerBatch: materialQty((prior?.qtyPerBatch ?? 0) + (fixed ? per : 0)),
        requiredQty: materialQty((prior?.requiredQty ?? 0) + demand),
        rollupQty: materialQty((prior?.rollupQty ?? 0) + (contributes ? demand : 0)),
      });
      if (child) expand(child, per, included || pricedParent, fixed, false);
    }
    path.delete(bom.parent_item_id);
  };
  expand(root, 1, false);
  const components = Array.from(direct.values(), ({ part_id, unit, amount, fixedAmount }) => ({
    part_id, unit, qty_required: String(amount), ...(fixedAmount ? { qty_fixed: String(fixedAmount) } : {}),
  }));
  return { lines: Array.from(needs.values(), need => supply(need, data)), inactiveDatuvCount, components };
}
