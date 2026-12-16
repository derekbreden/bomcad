import type { QueryClient } from "@tanstack/react-query";
import { inBrowserSample } from "../../lib/browserSample";
import type { BomRecord, ItemRecord, SalesOrderRecord, StockMovementDto } from "../../types/domain";
import { buildPlan, effectiveOn, round3 } from "../engineering/buildPlan";
import type { QuoteStudy } from "../engineering/quoteStudy";
import type { MultiPlantPartDto } from "./InventoryRemnantsView";
import { recordSampleMovement, sampleIssue } from "./InventorySample";

interface Master<T> { items: { data: T; archived?: boolean }[] }
interface Ledger { positions: { plant: string; storage_location: string }[] }

export interface BuildPart {
  item: ItemRecord;
  nested: boolean;
  required: number;
  available: number;
  earlier: number;
  reserve: number;
  make: number;
  shortage: number;
  replenish: number;
}

function read<T>(client: QueryClient, key: string[]) {
  return client.getQueryData<T>(key) ?? client.getQueryDefaults(key).initialData as T;
}

export function orderBuild(client: QueryClient, tenant: string, order: SalesOrderRecord) {
  const line = order.lines[0];
  const { company, plant_id: plant } = order;
  const study = line?.configuration_json?.study as QuoteStudy | undefined;
  if (!inBrowserSample || !study || study.tenant !== tenant || study.company !== company ||
      !line.configured_sku || line.configured_sku !== line.item_id || line.item_id === study.partId ||
      (study.plant && study.plant !== plant) || study.quantity !== Number(line.qty_ordered) ||
      !study.components.length || !Number.isSafeInteger(study.quantity) || study.quantity <= 0) {
    throw new Error("Check the plant, quantity and revision on the order.");
  }
  const saved = read<Master<SalesOrderRecord>>(client, ["master-sales-orders", tenant]).items
    .find(row => !row.archived && row.data.company === company && row.data.id === order.id)?.data;
  if (!saved || saved.status !== "confirmed" || saved.lines[0]?.item_id !== line.item_id ||
      saved.plant_id !== plant || saved.lines[0]?.qty_ordered !== line.qty_ordered) {
    throw new Error("Reopen this order to check its current status.");
  }
  const catalog = read<Master<ItemRecord>>(client, ["master", tenant, "items"]);
  const boms = read<Master<BomRecord>>(client, ["master", tenant, "boms"]);
  const stock = read<{parts: MultiPlantPartDto[]}>(client, ["ops-multi-plant-stock", tenant, company]);
  const ledger = read<Ledger>(client, ["ledger-stock", tenant]);
  const history = read<{movements: StockMovementDto[]}>(client, ["ledger-movements", tenant, ""]).movements;
  const location = ledger.positions.find(p => p.plant === plant)?.storage_location;
  const source = catalog.items.find(({data}) => data.id === study.partId && data.company === company)?.data;
  if (!source || !location) throw new Error("Check this assembly and its stock location.");
  const receipt = history.find(m => m.reference === order.id && m.part_id === line.item_id &&
    m.movement_type === "GoodsReceipt" && !m.reversed);
  const items = new Map(catalog.items.filter(r => !r.archived && r.data.company === company).map(({data}) => [data.id, data]));
  const common = { tenant, company, plant, location, currency: order.currency, receipt: order.id };
  const parts = new Map<string, BuildPart>();
  if (!receipt) {
    if (catalog.items.some(row => row.data.id === line.item_id)) throw new Error("This revision already has a stock record.");
    const date = study.effectiveDate;
    const children = new Map(boms.items.filter(r => !r.archived && r.data.company === company &&
      r.data.plant_id === plant && effectiveOn(r.data, date)).map(({data}) => [data.parent_item_id, data]));
    const path = new Set<string>();
    function plan(bom: BomRecord, batch: number) {
      if (path.has(bom.parent_item_id)) throw new Error("Check the component loop on " + bom.parent_item_id + ".");
      path.add(bom.parent_item_id);
      // Expand only the missing portion of each subassembly. A core on the shelf already contains its board.
      const { components } = buildPlan(bom, batch, {
        bomByParent: new Map(), itemById: items, stockByPart: new Map(), date,
      });
      if (!components.length) throw new Error("Check the materials for " + bom.parent_item_id + ".");
      for (const { part_id: id, qty_required: amount, unit } of components) {
        const item = items.get(id);
        const qty = Number(amount);
        if (!item || unit !== item.base_unit || !(qty > 0) || !Number.isFinite(qty)) {
          throw new Error("Check the unit and quantity for " + id + ".");
        }
        const local = stock.parts.find(p => p.part_id === id)?.by_plant.find(p => p.plant_id === plant);
        const part = parts.get(id) ?? {
          item, nested: path.size > 1, required: 0, make: 0, available: Number(local?.available ?? 0), earlier: Number(local?.open_demand_qty ?? 0),
          reserve: Number(local?.safety_stock ?? 0), shortage: 0, replenish: 0,
        };
        parts.set(id, part);
        part.required = round3(part.required + qty);
        const needed = round3(part.required + part.earlier - part.available);
        const child = children.get(id);
        if (child && needed > part.make) {
          const total = Math.min(part.required, needed);
          const additional = round3(total - part.make);
          part.make = total;
          if (additional > 0) plan(child, additional);
        } else if (!child) {
          part.shortage = Math.max(0, needed);
          part.replenish = Math.max(0, round3(needed + part.reserve));
        }
      }
      path.delete(bom.parent_item_id);
    }
    plan({
      id: study.bomId, parent_item_id: line.item_id, company, plant_id: plant, revision: study.toRevision, base_qty: "1",
      lines: study.components.map(c => ({ component_item_id: c.part_id, qty_per: c.qty_required, unit: c.unit, fixed_qty: true })),
    }, study.quantity);
  }
  return { common, source, study, line, receipt, parts: Array.from(parts.values()), lot: order.id + "-" + (history.length + 1) };
}

export function receiveBuildPart(client: QueryClient, tenant: string, order: SalesOrderRecord, id: string, quantity: number, price: string) {
  const { common, parts, lot } = orderBuild(client, tenant, order);
  const part = parts.find(p => p.item.id === id);
  if (!part || !(quantity > 0) || (part.shortage !== quantity && part.replenish !== quantity))
    throw new Error("Stock changed. Check the required amount again.");
  if (!validCost(price)) throw new Error("Enter a positive unit cost.");
  recordSampleMovement(client, {
    ...common, part: id, lot, name: part.item.name, unit: part.item.base_unit,
    difference: String(quantity), price, reason: "Materials for " + order.id,
  });
}

export function validCost(price: string) {
  return /^\d*\.?\d{0,6}$/.test(price) && Number(price) > 0 && Number.isSafeInteger(Math.round(Number(price) * 1e6));
}

export function finishBuild(client: QueryClient, tenant: string, order: SalesOrderRecord, useReserve: ReadonlySet<string>) {
  const { common, study, parts, line, source, receipt, lot } = orderBuild(client, tenant, order);
  if (receipt) return;
  if (parts.some(p => p.shortage > 0 || (p.replenish > 0 && !useReserve.has(p.item.id)))) {
    throw new Error("Check the material shortages before building.");
  }
  const picks = parts.map(p => ({
    part: p.item.id, quantity: round3(p.required - p.make), unit: p.item.base_unit,
  })).filter(p => p.quantity > 0);
  const issued = sampleIssue(client, tenant, order.company, order.plant_id, picks, order.id, "build");
  const unitCost = issued.reduce((sum, cost) => sum + cost, 0) / study.quantity;
  const newItem: ItemRecord = {
    ...source, id: line.item_id, sku: line.item_id, name: study.partName + " · Rev " + study.toRevision,
    description: line.description, default_sell_price: line.unit_price, standard_unit_cost_6dp: unitCost.toFixed(6),
    plant_mrp: {}, cad_file: undefined, cad_digest: undefined, cad_part_id: undefined,
  };
  recordSampleMovement(client, {
    ...common, newItem, lot, part: newItem.id, name: newItem.name, unit: newItem.base_unit,
    difference: String(study.quantity), price: String(unitCost), reason: "Completed revision " + study.toRevision,
  });
}
