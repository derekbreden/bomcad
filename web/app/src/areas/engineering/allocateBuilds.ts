import type { BomRecord, ItemRecord } from "../../types/domain";
import { buildMaterials, type BuildPart } from "../operations/buildMaterials";
import type { MultiPlantPartDto } from "../operations/InventoryRemnantsView";
import { effectiveOn, materialQty, orderQuantity, standardCost } from "./buildPlan";

export type BuildRequest = { bomId: string; name: string; quantity: number };
export interface QueueSource {
  company: string;
  plant: string;
  date: string;
  items: ItemRecord[];
  boms: BomRecord[];
  stock: MultiPlantPartDto[];
}
export type Receipts = Record<string, number>;

export function queueBoms({ company, plant, date, boms }: QueueSource) {
  return boms.filter(b => b.company === company && b.plant_id === plant && effectiveOn(b, date));
}

// Each batch keeps its setup quantities. An unfinished kit consumes nothing that
// could go into the next job. Another pass covers every request for purchasing.
export function planQueue(source: QueueSource, requests: BuildRequest[], receipts: Receipts, split: boolean) {
  const { plant, date, items, stock } = source;
  const choices = queueBoms(source);
  const shelf = new Map<string, number>();
  for (const [id, amount] of Object.entries(receipts)) {
    if (!Number.isFinite(amount) || amount < 0 || amount > 1e9) throw new Error("Check the receipt for " + id + ".");
    shelf.set(id, materialQty(amount));
  }
  const complete = new Map(shelf);
  const gaps = new Map<string, { item: ItemRecord; short: number; orders: string[] }>();
  const usage = new Map<string, { item: ItemRecord; free: number; taken: number; jobs: string[]; inbound: number }>();
  const byPart = new Map(stock.map(p => [p.part_id, p.by_plant.find(b => b.plant_id === plant)]));
  function consume(bank: Map<string, number>, parts: BuildPart[]) {
    for (const p of parts) {
      const id = p.item.id;
      const used = materialQty(p.required - p.make);
      bank.set(id, materialQty((bank.get(id) ?? 0) - used));
    }
  }
  const rows = requests.map(({ bomId, name, quantity }, index) => {
    const bom = choices.find(b => b.id === bomId);
    const label = name.trim() || "Batch " + (index + 1);
    if (!bom) throw new Error("Choose an effective bill of materials for " + label + ".");
    if (!Number.isInteger(quantity) || quantity < 1 || quantity > 1e6) throw new Error("Enter 1 to 1,000,000 units for " + label + ".");
    const model = buildMaterials({ bom, quantity, effectiveDate: date }, plant, items, choices, stock);
    const requested = model.plan(quantity, shelf).parts;
    const missing = requested.filter(p => p.replenish > 0);
    const possible = missing.length ? model.capacity(quantity, false, shelf) ?? 0 : quantity;
    const ready = split || possible === quantity ? possible : 0;
    const used = ready === 0 ? [] : ready === quantity ? requested : model.plan(ready, shelf).parts;
    for (const p of requested) {
      const id = p.item.id;
      const position = byPart.get(id);
      const inbound = Number(position?.open_po_qty ?? 0) + Number(position?.in_transit_in ?? 0) + Number(position?.open_wo_qty ?? 0);
      if (![p.available, p.earlier, p.reserve, p.required, p.replenish, inbound].every(Number.isFinite)) {
        throw new Error("Check the stock quantities for " + id + ".");
      }
      const free = materialQty(Math.max(0, p.available - p.earlier - p.reserve));
      const u = usage.get(id) ?? { item: p.item, free, taken: 0, jobs: [], inbound: materialQty(inbound) };
      u.jobs.push(label);
      usage.set(id, u);
    }
    for (const p of used) {
      const u = usage.get(p.item.id);
      if (u) u.taken = materialQty(u.taken + p.required - p.make);
    }
    consume(shelf, used);
    const entire = model.plan(quantity, complete).parts;
    for (const p of entire) {
      if (!p.replenish) continue;
      const id = p.item.id;
      const gap = gaps.get(id) ?? { item: p.item, short: 0, orders: [] };
      gap.short = materialQty(gap.short + p.replenish);
      gap.orders.push(label);
      gaps.set(id, gap);
      complete.set(id, materialQty((complete.get(id) ?? 0) + p.replenish));
    }
    consume(complete, entire);
    return { bom, label, quantity, ready, possible, missing, used };
  });
  const shortages = Array.from(gaps.values(), gap => {
    const { item, short } = gap;
    const order = orderQuantity(short, item, plant);
    const buy = item.kind === "purchased" || item.kind === "raw_bar_stock";
    const standard = standardCost(item.standard_unit_cost_6dp);
    const estimate = buy && standard != null && standard > 0 ? Math.round(order * standard * 100) : null;
    return { ...gap, buy, order, estimate };
  });
  return { rows, shortages, usage: [...usage.values()] };
}
