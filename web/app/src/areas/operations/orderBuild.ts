import type { QueryClient } from "@tanstack/react-query";
import { inBrowserSample } from "../../lib/browserSample";
import type { BomRecord, ItemRecord, SalesOrderRecord, StockMovementDto } from "../../types/domain";
import { round3 } from "../engineering/buildPlan";
import { buildMaterials } from "./buildMaterials";
export type { BuildPart } from "./buildMaterials";
import type { QuoteStudy } from "../engineering/quoteStudy";
import type { MultiPlantPartDto } from "./InventoryRemnantsView";
import { recordSampleMovement, sampleIssue } from "./InventorySample";

interface Master<T> { items: { data: T; archived?: boolean }[] }
interface Ledger { positions: { plant: string; storage_location: string }[] }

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
  if (!saved || saved.lines[0]?.item_id !== line.item_id ||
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
  if (!receipt && saved.status !== "confirmed") {
    throw new Error("Reopen this order to check its current status.");
  }
  const items = catalog.items.filter(r => !r.archived).map(r => r.data);
  const common = { tenant, company, plant, location, currency: order.currency, receipt: order.id };
  if (!receipt && catalog.items.some(row => row.data.id === line.item_id)) {
    throw new Error("This revision already has a stock record.");
  }
  const parts = receipt ? [] : buildMaterials(study, plant, items,
    boms.items.filter(r => !r.archived).map(r => r.data), stock.parts).plan(study.quantity).parts;
  return { common, source, study, line, receipt, parts, lot: order.id + "-" + (history.length + 1) };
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
