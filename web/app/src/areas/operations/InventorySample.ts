import { notifyManager, type QueryClient } from "@tanstack/react-query";
import type { MultiPlantPartDto } from "./InventoryRemnantsView";
import type { ItemRecord, StockMovementDto } from "../../types/domain";
import { refreshSampleSupply } from "./SalesSampleOrders";
import { todayIsoDate } from "../../lib/format";
import { saveStockCopy, stockCopyStatus } from "../../lib/stockCopy";

export interface SamplePosition {
  part_id: string;
  plant: string;
  storage_location: string;
  lot_id?: string | null;
  serial_no?: string | null;
  base_unit: string;
  available: string;
  bucket: {kind: string};
  layers?: { remaining_qty: string; remaining_value: string; unit_cost: string }[];
  on_hand: string;
  total_value: string;
}

export interface SampleLedger {
  positions: SamplePosition[];
  total_value: string;
  unrestricted_value: string;
}

interface SampleStock {
  plants: { name: string; plant_id: string }[];
  parts: MultiPlantPartDto[];
}

type PlantStock = MultiPlantPartDto["by_plant"][number];

function emptyPlantStock(plant_id: string, plant_name: string): PlantStock {
  return {
    plant_id, plant_name, unrestricted: "0", available: "0", net_atp: "0",
    transferable_qty: "0", quarantined: "0", reserved: "0", in_transit_in: "0",
    in_transit_out: "0", open_po_qty: "0", open_wo_qty: "0", open_demand_qty: "0", safety_stock: "0",
  };
}

function changePlantStock(plant: PlantStock, unrestricted: number, quarantine: number) {
  const add = (qty: string, change: number) => change ? String(roundQty(Number(qty) + change)) : qty;
  return {
    ...plant,
    unrestricted: add(plant.unrestricted, unrestricted),
    available: add(plant.available, unrestricted),
    net_atp: add(plant.net_atp, unrestricted),
    transferable_qty: add(plant.transferable_qty, unrestricted),
    quarantined: add(plant.quarantined, quarantine),
  };
}

export function samplePositionKey(position: SamplePosition) {
  return JSON.stringify([
    position.part_id, position.plant, position.storage_location, position.bucket.kind,
    position.lot_id ?? "", position.serial_no ?? "",
  ]);
}

function read<T>(client: QueryClient, key: string[]) {
  return client.getQueryData<T>(key) ?? client.getQueryDefaults(key).initialData as T;
}

export function initialSampleParts(client: QueryClient, tenant: string) {
  const original = client.getQueryDefaults(["master", tenant, "items"]).initialData as { items: { id: string }[] } | undefined;
  return new Set(original?.items.map(row => row.id));
}

export function restoreSamplePositions(client: QueryClient, tenant: string, company: string, changes: SamplePosition[]) {
  if (!changes.length) return;
  const ledgerKey = ["ledger-stock", tenant];
  const stockKey = ["ops-multi-plant-stock", tenant, company];
  const ledger = read<SampleLedger>(client, ledgerKey);
  const stock = read<SampleStock>(client, stockKey);
  const catalog = read<{ items: { data: ItemRecord }[] }>(client, ["master", tenant, "items"]);
  const original = new Map(ledger.positions.map(position => [samplePositionKey(position), position]));
  const changedKeys = new Set(changes.map(samplePositionKey));
  const balances = new Map<string, Map<string, { unrestricted: number; quarantine: number }>>();
  let value = cents(Number(ledger.total_value));
  let unrestrictedValue = cents(Number(ledger.unrestricted_value));

  for (const position of changes) {
    const before = original.get(samplePositionKey(position));
    const quantity = Number(position.on_hand) - Number(before?.on_hand ?? 0);
    const cost = cents(Number(position.total_value)) - cents(Number(before?.total_value ?? 0));
    const byPlant = balances.get(position.part_id) ?? new Map<string, { unrestricted: number; quarantine: number }>();
    const delta = byPlant.get(position.plant) ?? { unrestricted: 0, quarantine: 0 };
    if (position.bucket.kind === "unrestricted") {
      delta.unrestricted += quantity;
      unrestrictedValue += cost;
    } else if (position.bucket.kind === "quarantine") delta.quarantine += quantity;
    value += cost;
    byPlant.set(position.plant, delta);
    balances.set(position.part_id, byPlant);
  }

  const positions = [...ledger.positions.filter(position => !changedKeys.has(samplePositionKey(position))), ...changes];
  const parts = stock.parts.filter(part => !balances.has(part.part_id));
  for (const [id, byPlant] of balances) {
    const original = stock.parts.find(part => part.part_id === id);
    const name = catalog.items.find(({ data }) => data.id === id)?.data.name ?? id;
    const by_plant = stock.plants.map(plant => {
      const current = original?.by_plant.find(row => row.plant_id === plant.plant_id)
        ?? emptyPlantStock(plant.plant_id, plant.name);
      const delta = byPlant.get(plant.plant_id);
      return delta ? changePlantStock(current, delta.unrestricted, delta.quarantine) : current;
    });
    parts.push({
      total_in_transit: "0", transfer_recommendations: [], ...original, part_id: id, name, by_plant,
      total_unrestricted: String(roundQty(by_plant.reduce((sum, plant) => sum + Number(plant.unrestricted), 0))),
      total_quarantined: String(roundQty(by_plant.reduce((sum, plant) => sum + Number(plant.quarantined), 0))),
    });
  }
  client.setQueryData(ledgerKey, {
    ...ledger, positions, unified_positions: positions, position_count: positions.length,
    total_value: (value / 100).toFixed(2), unrestricted_value: (unrestrictedValue / 100).toFixed(2),
  });
  client.setQueryData(stockKey, { ...stock, parts });
}

interface ShelfTransfer {
  tenant: string;
  company: string;
  currency: string;
  part: string;
  plant: string;
  shelf: string;
  bench: string;
  quantity: string;
  release: boolean;
}

export function activeShelfHold(movements: StockMovementDto[], part: string, plant: string, shelf: string) {
  const last = movements.find(row => row.part_id === part && row.plant === plant && !row.reversed
    && row.movement_type === "StorageTransfer" && row.shelf_hold_from === shelf);
  return last?.reason === "Set aside" && last.reference ? { bench: last.reference, quantity: last.qty } : undefined;
}

export function transferSampleShelfStock(client: QueryClient, move: ShelfTransfer) {
  const { tenant, company, currency, part, plant, shelf, release } = move;
  const bench = move.bench.trim();
  const quantity = Number(move.quantity);
  if (!/^\d+$/.test(move.quantity) || !Number.isSafeInteger(quantity) || quantity <= 0 || !bench || bench.length > 80) {
    throw new Error("Check the quantity and where the stock is set aside.");
  }
  if (stockCopyStatus() !== "ready") throw new Error("Reopen your stock copy to try again.");
  const ledgerKey = ["ledger-stock", tenant];
  const stockKey = ["ops-multi-plant-stock", tenant, company];
  const historyKey = ["ledger-movements", tenant, ""];
  const ledger = read<SampleLedger>(client, ledgerKey);
  const stock = read<SampleStock>(client, stockKey);
  const currentHistory = read<{ company: string; movements: StockMovementDto[]; count: number }>(client, historyKey);
  const history = currentHistory?.movements ?? [];
  const hold = activeShelfHold(history, part, plant, shelf);
  const matches = hold?.bench === bench && hold.quantity === move.quantity;
  if (release ? !matches : hold) {
    throw new Error("The hold changed. Close this and check the current count.");
  }
  const supply = stock.parts.find(row => row.part_id === part)?.by_plant.find(row => row.plant_id === plant);
  const rows = ledger.positions.filter(row => row.part_id === part && row.plant === plant
    && row.base_unit === "ea" && !row.lot_id && !row.serial_no && !row.layers?.length);
  const free = rows.find(row => row.storage_location === shelf && row.bucket.kind === "unrestricted");
  const kept = rows.find(row => row.storage_location === bench && row.bucket.kind === "blocked");
  const source = release ? kept : free;
  const limit = release ? Number(source?.on_hand) :
    Math.min(Number(source?.available), Number(supply?.transferable_qty ?? source?.available));
  if (!release && kept && Number(kept.on_hand) > 0) {
    throw new Error("Stock is already blocked at that location. Choose where you’re putting these units.");
  }
  if (!source || release && Number(source.on_hand) !== quantity || !Number.isFinite(limit) || quantity > limit) {
    throw new Error("The shelf balance changed. Close this and check the current count.");
  }
  const destination = release ? free : kept;
  const cost = Math.round(cents(Number(source.total_value)) * quantity / Number(source.on_hand));
  const sourceValue = cents(Number(source.total_value)) - cost;
  const destinationValue = cents(Number(destination?.total_value ?? 0)) + cost;
  const sourceCount = Number(source.on_hand) - quantity;
  const destinationCount = Number(destination?.on_hand ?? 0) + quantity;
  const sourceRow = {
    ...source, on_hand: String(sourceCount), total_value: (sourceValue / 100).toFixed(2),
    available: release ? "0" : String(Number(source.available) - quantity),
  };
  const destinationRow = {
    ...(destination ?? source), storage_location: release ? shelf : bench,
    bucket: { kind: release ? "unrestricted" : "blocked" },
    on_hand: String(destinationCount), total_value: (destinationValue / 100).toFixed(2),
    available: release ? String(Number(destination?.available ?? 0) + quantity) : "0",
  };
  const seq = history.reduce((greatest, row) => Math.max(greatest, row.seq), 0) + 1;
  const movement: StockMovementDto = {
    id: "TRANSFER-" + crypto.randomUUID(), seq, date: todayIsoDate(), recorded_at: new Date().toISOString(),
    movement_type: "StorageTransfer", sap_code: "311", part_id: part, plant, sloc: destinationRow.storage_location,
    qty: move.quantity, unit: "ea", unit_cost: (cost / quantity / 100).toFixed(6), total_value: (cost / 100).toFixed(2),
    currency, reference: bench, reason: release ? "Put back on the shelf" : "Set aside",
    actor: "Stock copy", shelf_hold_from: shelf, reversed: false,
  };
  notifyManager.batch(() => {
    try {
      restoreSamplePositions(client, tenant, company, [sourceRow, destinationRow]);
      client.setQueryData(historyKey, { company, movements: [movement, ...history], count: history.length + 1 });
      if (!saveStockCopy(client)) throw new Error("Couldn’t save this change. Reopen your stock copy to try again.");
    } catch (error) {
      client.setQueryData(ledgerKey, ledger);
      client.setQueryData(stockKey, stock);
      if (currentHistory) client.setQueryData(historyKey, currentHistory);
      else client.removeQueries({ queryKey: historyKey, exact: true });
      throw error;
    }
  });
  refreshSampleSupply(client, tenant, company);
}

interface Movement {
  tenant: string;
  company: string;
  currency: string;
  name: string;
  part: string;
  plant: string;
  location: string;
  lot: string;
  unit: string;
  price: string;
  difference: string;
  reason: string;
  newItem?: ItemRecord;
  opening?: boolean;
  date?: string;
  value?: string;
  receipt?: string;
  returned?: {
    creditId: string;
    sale: NonNullable<StockMovementDto["counter_receipt"]>;
    totalCost: string;
    quarantine: boolean;
    serial?: string;
  };
}

export function recordSampleMovement(client: QueryClient, input: Movement | Movement[]) {
  const counts = Array.isArray(input) ? input : [input];
  if (!counts.length) return;
  const { tenant, company } = counts[0];
  const catalogKey = ["master", tenant, "items"];
  const stockKey = ["ops-multi-plant-stock", tenant, company];
  const ledgerKey = ["ledger-stock", tenant];
  const historyKey = ["ledger-movements", tenant, ""];
  const catalog = read<{ items: { id: string; data: ItemRecord }[] }>(client, catalogKey);
  const ledger = read<SampleLedger>(client, ledgerKey);
  const stock = read<SampleStock>(client, stockKey);
  const history = client.getQueryData<{ movements: StockMovementDto[] }>(historyKey)?.movements ?? [];
  if (!catalog || !ledger || !stock) throw new Error("Open Inventory again to load the sample company.");
  const existing = new Set(catalog.items.map(row => row.id));
  const used = new Set(catalog.items.flatMap(row => [row.id, row.data.sku].map(id => id.toLowerCase())));
  const original = initialSampleParts(client, tenant);
  const added = new Set(history.map(row => row.part_id));
  const changed = new Set<string>();
  const updates = counts.map((count, i) => {
    const { part, newItem, receipt } = count;
    if (count.company !== company || count.tenant !== tenant || (newItem && newItem.company !== company)) {
      throw new Error("Choose items from the same company.");
    }
    if (newItem) {
      if (used.has(part.toLowerCase()) || used.has(newItem.sku.toLowerCase())) {
        throw new Error("Row " + (i + 1) + " (" + part + ") · Already in the catalog.");
      }
      used.add(part.toLowerCase());
      used.add(newItem.sku.toLowerCase());
    } else if (!existing.has(part) || (!receipt && !count.returned && original.has(part) && !added.has(part))) {
      throw new Error("Choose a part number of your own for the sample count.");
    }
    if (changed.has(part)) throw new Error("Use one row per item.");
    changed.add(part);
    return stockUpdate(count, ledger, stock, history.length + i + 1);
  });
  const replaced = new Set(updates.map(u => u.prior));
  const positions = [...ledger.positions.filter(p => !replaced.has(p)), ...updates.map(u => u.position)];
  const parts = [...stock.parts.filter(p => !changed.has(p.part_id)), ...updates.map(u => u.summary)];
  const movements = [...updates.map(u => u.movement).reverse(), ...history];
  const delta = updates.reduce((sum, u) => sum + cents(u.change), 0);
  const unrestricted = updates.reduce((sum, u) => sum + (u.position.bucket.kind === "unrestricted" ? cents(u.change) : 0), 0);
  const items = counts.flatMap(({ newItem }) => newItem ? [{ id: newItem.id, data: newItem, version: 1, archived: false }] : []);
  if (items.length) {
    client.setQueryData(catalogKey, { ...catalog, items: [...catalog.items, ...items], total: catalog.items.length + items.length });
  }
  client.setQueryData(ledgerKey, {
    ...ledger, positions, unified_positions: positions, position_count: positions.length,
    total_value: ((cents(Number(ledger.total_value)) + delta) / 100).toFixed(2),
    unrestricted_value: ((cents(Number(ledger.unrestricted_value)) + unrestricted) / 100).toFixed(2),
  });
  client.setQueryData(stockKey, { ...stock, parts });
  client.setQueryData(historyKey, { company, movements, count: movements.length });
  refreshSampleSupply(client, tenant, company);
}

function stockUpdate(count: Movement, ledger: SampleLedger, stock: SampleStock, seq: number) {
  const { company, part, plant, location, lot, name, unit, price, difference, newItem, receipt, returned } = count;
  const bucket = returned?.quarantine ? "quarantine" : "unrestricted";
  const serial = returned?.serial;
  if (serial && ledger.positions.some(p => p.serial_no === serial && Number(p.on_hand) > 0)) {
    throw new Error("Serial " + serial + " is already in stock.");
  }
  const matches = (p: SamplePosition) => p.part_id === part && p.plant === plant
    && p.storage_location === location && (p.lot_id ?? "") === lot
    && p.bucket.kind === bucket && (p.serial_no || undefined) === serial;
  const prior = newItem ? undefined : ledger.positions.find(matches);
  const quantity = String(Number((Number(prior?.on_hand ?? 0) + Number(difference)).toFixed(6)));
  const received = returned ? Number(returned.totalCost) : Number(difference) * Number(price);
  const total = count.value ?? (receipt || returned ? Number(prior?.total_value ?? 0) + received
    : Number(quantity) * Number(price)).toFixed(2);
  const cost = (receipt || returned) && Number(quantity) > 0 ? (Number(total) / Number(quantity)).toFixed(6) : price;
  const change = Number(total) - Number(prior?.total_value ?? 0);
  const position = {
    kind: "standard", company, plant, part_id: part, storage_location: location,
    bucket: { kind: bucket }, lot_id: lot || null, base_unit: unit, serial_no: serial ?? null,
    on_hand: quantity, reserved: "0", available: returned?.quarantine ? "0" : quantity, unit_cost: cost, total_value: total,
    ...((receipt || returned) && prior?.layers && { layers: [
      ...prior.layers, { remaining_qty: difference, remaining_value: received.toFixed(2), unit_cost: price },
    ] }),
  };
  const available = newItem ? undefined : stock.parts.find(s => s.part_id === part);
  if (returned && !available?.by_plant.some(p => p.plant_id === plant)) {
    throw new Error("Check the original stock location for " + part + ".");
  }
  const byPlant = stock.plants.map(({ plant_id, name }) => {
    const prev = available?.by_plant.find(p => p.plant_id === plant_id);
    if (prev) {
      if (plant_id !== plant) return prev;
      return returned?.quarantine
        ? changePlantStock(prev, 0, Number(difference))
        : changePlantStock(prev, Number(difference), 0);
    }
    const elsewhere = newItem ? 0 : ledger.positions.reduce((sum, p) =>
      p !== prior && p.part_id === part && p.plant === plant_id && p.bucket.kind === "unrestricted" ? sum + Number(p.on_hand) : sum, 0);
    const onHand = elsewhere + (plant === plant_id ? Number(quantity) : 0);
    return changePlantStock(emptyPlantStock(plant_id, name), onHand, 0);
  });
  const summary = {
    total_in_transit: "0", transfer_recommendations: [], ...available,
    part_id: part, name, by_plant: byPlant,
    total_quarantined: String(roundQty(byPlant.reduce((sum, p) => sum + Number(p.quarantined), 0))),
    total_unrestricted: byPlant.reduce((sum, p) => sum + Number(p.unrestricted), 0).toString(),
  };
  const reference = returned?.creditId || receipt || (count.opening ? "OPENING" : "COUNT");
  const prefix = returned ? "RMA" : receipt ? "RCV" : reference;
  const movement: StockMovementDto = {
    id: `${prefix}-${seq}`, seq, date: count.date ?? todayIsoDate(), recorded_at: new Date().toISOString(),
    movement_type: returned ? "Customer return" : receipt ? "GoodsReceipt" : count.opening ? "OpeningStock" : "CycleCountAdjustment",
    counter_receipt: returned?.sale,
    sap_code: returned ? "651" : receipt ? "101" : count.opening ? "561" : Number(difference) > 0 ? "701" : "702", part_id: part,
    serial_no: serial, bucket,
    plant, sloc: location, lot_id: lot || null, qty: difference, unit, unit_cost: price, total_value: Math.abs(change).toFixed(2),
    currency: count.currency, reference, reason: count.reason, actor: "Sample", reversed: false,
  };
  return { prior, position, summary, movement, change };
}

interface SampleIssue {
  shelf?: { storage_location: string; lot_id?: string; serial_no?: string; receipt_id?: string; date?: string };
  part: string;
  quantity: number;
  unit: string;
}

const roundQty = (n: number) => Number(n.toFixed(6));
const cents = (value: number) => Math.round(value * 100);

function issueCost(position: SamplePosition, take: number) {
  const total = cents(Number(position.total_value));
  if (take === Number(position.on_hand)) {
    if (position.layers) position.layers = [];
    return total;
  }
  if (!position.layers?.length) return Math.round(total * take / Number(position.on_hand));
  let needed = take;
  let cost = 0;
  for (const layer of position.layers) {
    if (needed <= 0) break;
    const qty = Number(layer.remaining_qty);
    const used = Math.min(needed, qty);
    const value = cents(Number(layer.remaining_value));
    const amount = used === qty ? value : Math.round(used * value / qty);
    layer.remaining_value = ((value - amount) / 100).toFixed(2);
    layer.remaining_qty = String(roundQty(qty - used));
    cost += amount;
    needed = roundQty(needed - used);
  }
  if (needed > 0) throw new Error("Check the stock layers for " + position.part_id + ".");
  position.layers = position.layers.filter(layer => Number(layer.remaining_qty) > 0);
  return cost;
}

/** Stage every pick together. Two lines for the same item draw from the same remaining lot. */
export function sampleIssue(client: QueryClient, tenant: string, company: string, plant: string,
  lines: SampleIssue[], reference: string, kind: "build" | "shipment" | "pickup"): number[] {
  const ledgerKey = ["ledger-stock", tenant];
  const stockKey = ["ops-multi-plant-stock", tenant, company];
  const historyKey = ["ledger-movements", tenant, ""];
  const ledger = structuredClone(read<SampleLedger>(client, ledgerKey));
  const shelf = structuredClone(read<SampleStock>(client, stockKey));
  const movements = [...(read<{ movements: StockMovementDto[] }>(client, historyKey)?.movements ?? [])];
  if (!ledger || !shelf || !lines.length) throw new Error("Choose stock to issue.");
  const receipt = lines[0].shelf?.receipt_id;
  if (receipt && movements.some(movement => movement.counter_receipt?.id === receipt)) {
    throw new Error("This receipt already moved stock. Reopen it before selling more.");
  }
  let removed = 0;
  const costs = lines.map(({ part, quantity, unit, shelf: selected }) => {
    const row = shelf.parts.find(p => p.part_id === part);
    const local = row?.by_plant.find(p => p.plant_id === plant);
    if (!row || !local || !(quantity > 0) || !Number.isFinite(quantity) || quantity > Number(local.available)) {
      throw new Error("Check the quantity available for " + part + ".");
    }
    if (kind === "pickup") {
      const held = local.customer_orders?.find(o => o.order_id === reference);
      if (!held || !selected || Number(held.quantity) !== quantity) {
        throw new Error("Check the stock still held for this order.");
      }
    } else if (selected && !(quantity <= Number(local.transferable_qty))) {
      throw new Error("An order or a stock reserve needs some of those units.");
    }
    let needed = quantity;
    let cost = 0;
    for (const position of ledger.positions) {
      if (needed <= 0) break;
      if (position.part_id !== part || position.plant !== plant || position.bucket.kind !== "unrestricted" ||
          position.base_unit !== unit) continue;
      if (selected && (position.storage_location !== selected.storage_location ||
          (position.lot_id || "") !== (selected.lot_id || "") ||
          (position.serial_no || "") !== (selected.serial_no || ""))) continue;
      const take = Math.min(Number(position.available), Number(position.on_hand), needed);
      if (!(take > 0)) continue;
      if (selected && take !== quantity) throw new Error("Check the stock left on this shelf for " + part + ".");
      const amount = issueCost(position, take);
      position.on_hand = String(roundQty(Number(position.on_hand) - take));
      position.available = String(roundQty(Number(position.available) - take));
      position.total_value = ((cents(Number(position.total_value)) - amount) / 100).toFixed(2);
      cost += amount;
      needed = roundQty(needed - take);
      const shipment = kind !== "build";
      const seq = movements.length + 1;
      const date = selected?.date ?? todayIsoDate();
      const counter = selected?.receipt_id ? {
        id: selected.receipt_id, date, order_id: kind === "pickup" ? reference : undefined,
      } : undefined;
      movements.unshift({
        id: (shipment ? "SHIP-" : "BUILD-") + seq, seq, date, recorded_at: new Date().toISOString(),
        movement_type: shipment ? "OutboundDelivery" : "GoodsIssueToOrder", sap_code: shipment ? "601" : "261",
        part_id: part, plant, sloc: position.storage_location, lot_id: position.lot_id,
        serial_no: position.serial_no, qty: String(-take), unit,
        unit_cost: (amount / 100 / take).toFixed(6), total_value: (amount / 100).toFixed(2), currency: "USD",
        reference, order_id: counter ? counter.order_id : reference, counter_receipt: counter,
        actor: "Sample", reversed: false,
      });
    }
    if (needed > 0) throw new Error("Check the location and unit for " + part + ".");
    for (const key of ["unrestricted", "available", "net_atp", "transferable_qty"] as const) {
      const remaining = roundQty(Number(local[key]) - quantity);
      local[key] = String(key === "transferable_qty" ? Math.max(0, remaining) : remaining);
    }
    row.total_unrestricted = String(roundQty(Number(row.total_unrestricted) - quantity));
    removed += cost;
    return cost / 100;
  });
  client.setQueryData(ledgerKey, {
    ...ledger, unified_positions: ledger.positions,
    total_value: ((cents(Number(ledger.total_value)) - removed) / 100).toFixed(2),
    unrestricted_value: ((cents(Number(ledger.unrestricted_value)) - removed) / 100).toFixed(2),
  });
  client.setQueryData(stockKey, shelf);
  client.setQueryData(historyKey, { company, movements, count: movements.length });
  return costs;
}
