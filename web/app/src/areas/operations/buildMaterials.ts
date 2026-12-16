import type { BomRecord, ItemRecord } from "../../types/domain";
import { buildPlan, effectiveOn, materialBasis, materialCost, materialQty } from "../engineering/buildPlan";
import type { QuoteStudy } from "../engineering/quoteStudy";
import type { MultiPlantPartDto } from "./InventoryRemnantsView";

type Components = QuoteStudy["components"];
export type BatchRequirements = Pick<QuoteStudy, "company" | "plant" | "bomId" | "effectiveDate" |
  "partId" | "quantity" | "components" | "fromRevision"> & {
  evidence?: Pick<NonNullable<QuoteStudy["evidence"]>, "currentPart" | "proposedPart" | "currentQty" | "proposedQty" | "unit"> & { basis?: string };
};
export type PlantBalance = MultiPlantPartDto["by_plant"][number];

export interface BuildPart {
  item: ItemRecord;
  nested: boolean;
  required: number;
  available: number;
  earlier: number;
  earlierBuild: number;
  reserve: number;
  make: number;
  shortage: number;
  replenish: number;
  inbound: number;
}

function shopTime(item: ItemRecord | undefined, plant: string) {
  const policy = item?.plant_mrp?.[plant];
  const days = policy?.in_house_production_days ?? policy?.lead_time_days;
  return days != null && Number.isSafeInteger(days) && days > 0 ? days : null;
}

export function materialCatalog(company: string, plant: string, date: string, catalog: ItemRecord[], boms: BomRecord[]) {
  const items = new Map(catalog.filter(i => i.company === company).map(i => [i.id, i]));
  const children = new Map<string, BomRecord>();
  const ambiguous = new Set<string>();
  for (const bom of boms) {
    if (bom.company !== company || bom.plant_id !== plant || !effectiveOn(bom, date)) continue;
    if (children.has(bom.parent_item_id)) ambiguous.add(bom.parent_item_id);
    children.set(bom.parent_item_id, bom);
  }
  return { items, children, ambiguous };
}

type CatalogBatch = { bom: BomRecord; effectiveDate: string; quantity: number };

export function buildMaterials(batch: BatchRequirements | CatalogBatch, plant: string, catalog: ItemRecord[], boms: BomRecord[], stock: MultiPlantPartDto[]) {
  const date = batch.effectiveDate;
  const company = "bom" in batch ? batch.bom.company : batch.company;
  const { items, children, ambiguous } = materialCatalog(company, plant, date, catalog, boms);
  const balances = new Map(stock.map(p => [p.part_id, p.by_plant.find(b => b.plant_id === plant)]));
  const data = { bomByParent: children, itemById: items, stockByPart: new Map(), date };
  const root = "bom" in batch ? batch.bom :
    boms.find(b => b.company === company && b.id === batch.bomId && b.parent_item_id === batch.partId &&
      (!b.plant_id || b.plant_id === plant) && b.revision === batch.fromRevision && effectiveOn(b, date));
  const partId = "bom" in batch ? batch.bom.parent_item_id : batch.partId;

  // Rebuild from the reviewed line so that fixed quantities, scrap and rounding survive a size change.
  function sizing() {
    if ("bom" in batch) return (qty: number) => buildPlan(batch.bom, qty, data);
    const e = batch.evidence;
    if (!root || !e) return;
    const lines = root.lines.filter(l => l.component_item_id === e.currentPart && effectiveOn(l, date) &&
      Number(l.qty_per) === Number(e.currentQty) && l.unit === e.unit);
    if (lines.length !== 1 || (e.basis && (e.basis === "per batch") !== !!lines[0].fixed_qty)) return;
    const revised = { ...root, lines: root.lines.map(l => l === lines[0]
      ? { ...l, component_item_id: e.proposedPart, qty_per: e.proposedQty } : l) };
    const size = (qty: number) => buildPlan(revised, qty, data);
    const saved = new Map(batch.components.map(c => [c.part_id + "|" + c.unit, c]));
    const evaluated = size(batch.quantity).components;
    if (evaluated.length === saved.size &&
      evaluated.every(c => {
        const reviewed = saved.get(c.part_id + "|" + c.unit);
        return reviewed && Number(reviewed.qty_required) === Number(c.qty_required)
          && Number(reviewed.qty_fixed ?? 0) === Number(c.qty_fixed ?? 0);
      })) return size;
  }
  const resize = sizing();

  function plan(quantity: number, incoming?: ReadonlyMap<string, number>, spendReserve = false) {
    const inputs = !("bom" in batch) && quantity === batch.quantity ? batch.components : resize?.(quantity).components;
    if (!inputs?.length) throw new Error("Reopen the engineering study to check quantities for another batch size.");
    const parts = new Map<string, BuildPart>();
    const dependent = new Map<string, Components>();
    const stack = new Set([partId]);

    // Gather a shared assembly's demand across every parent before expanding its missing units.
    function visit(id: string) {
      if (stack.has(id)) throw new Error("Check the component loop on " + id + ".");
      const bom = children.get(id);
      if (!bom || dependent.has(id)) return;
      stack.add(id);
      const { components } = buildPlan(bom, 1, data);
      for (const child of components) visit(child.part_id);
      stack.delete(id);
      dependent.set(id, components);
    }
    for (const component of inputs) visit(component.part_id);

    function add(components: Components, nested: boolean, earlierBuild = false) {
      for (const { part_id: id, qty_required, unit } of components) {
        const item = items.get(id);
        const qty = Number(qty_required);
        if (!item || unit !== item.base_unit || !(qty > 0) || !Number.isFinite(qty)) {
          throw new Error("Check the unit and quantity for " + id + ".");
        }
        const local = balances.get(id);
        const part = parts.get(id) ?? {
          item, nested, required: 0, make: 0, available: Number(local?.available ?? 0),
          earlier: Number(local?.open_demand_qty ?? 0), earlierBuild: 0, inbound: incoming?.get(id) ?? 0,
          reserve: Number(local?.safety_stock ?? item.plant_mrp?.[plant]?.safety_stock ?? 0), shortage: 0, replenish: 0,
        };
        parts.set(id, part);
        if (earlierBuild) {
          part.earlierBuild = materialQty(part.earlierBuild + qty);
          part.earlier = materialQty(part.earlier + qty);
        } else part.required = materialQty(part.required + qty);
        const needed = materialQty(part.required + part.earlier - part.available - part.inbound);
        part.shortage = Math.max(0, needed);
        part.replenish = Math.max(0, materialQty(needed + part.reserve));
      }
    }
    add(inputs, false);
    for (const id of [...dependent.keys()].reverse()) {
      const part = parts.get(id);
      if (!part) continue;
      part.make = Math.min(part.required, spendReserve ? part.shortage : part.replenish);
      part.shortage = part.replenish = 0;
      if (!part.make) continue;
      if (ambiguous.has(id)) throw new Error("Choose the active bill of materials for " + id + ".");
      const bom = children.get(id)!;
      const { components } = buildPlan(bom, part.make, data);
      if (!components.length) throw new Error("Check the materials for " + id + ".");
      add(components, true);
      // A released child order already claims its inputs. Only expand uncovered earlier demand.
      const inProduction = Number(balances.get(id)?.open_wo_qty ?? 0);
      const earlier = materialQty(part.earlier - Math.max(0, part.available) - Math.max(part.inbound, inProduction));
      if (earlier > 0) add(buildPlan(bom, earlier, data).components, true, true);
    }
    const durations = new Map<string, number | null>();
    function elapsed(id: string, components: Components) {
      let duration = shopTime(items.get(id), plant);
      if (duration == null) return null;
      let longest = 0;
      for (const { part_id } of components) {
        if (!parts.get(part_id)?.make) continue;
        const child = durations.get(part_id);
        if (child == null) return null;
        longest = Math.max(longest, child);
      }
      return duration + longest;
    }
    for (const [id, children] of dependent) durations.set(id, elapsed(id, children));
    return { parts: [...parts.values()], shopDays: elapsed(partId, inputs) };
  }
  function reprice(quantity: number) {
    if (!root || !resize) return;
    const revised = resize(quantity);
    return { quantity, components: revised.components, materialCost: materialCost(revised.lines),
      materialBasis: materialBasis(revised.lines),
      currentMaterialCost: materialCost(buildPlan(root, quantity, data).lines) };
  }
  function capacity(quantity: number, withReserve: boolean, incoming?: ReadonlyMap<string, number>) {
    const enough = (size: number) => plan(size, incoming, withReserve).parts
      .every(p => (withReserve ? p.shortage : p.replenish) === 0);
    if (enough(quantity)) return quantity;
    if (!resize) return undefined;
    let low = 0, high = quantity;
    while (high - low > 1) {
      const count = Math.floor((low + high) / 2);
      if (enough(count)) low = count;
      else high = count;
    }
    return low;
  }
  return { items, balances, plan, reprice, capacity, canResize: !!resize };
}
