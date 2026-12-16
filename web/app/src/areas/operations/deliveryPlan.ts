import type { ItemRecord, PurchaseOrderRecord, WorkOrderRecord } from "../../types/domain";
import { round3 } from "../engineering/buildPlan";
import { plantCalendar } from "./plantCalendar";
import type { buildMaterials, BuildPart, PlantBalance } from "./buildMaterials";

type Materials = ReturnType<typeof buildMaterials>;
type Channel = "open_po_qty" | "open_wo_qty" | "in_transit_in";
export type Transfer = {
  sto_id: string; to_plant_id: string; part_id: string; qty_in_transit: string; due_date?: string;
  linked_sales_order_id?: string; linked_work_order_id?: string;
};

export interface Arrival {
  id: string;
  part: string;
  quantity: number;
  date: string;
  available: string;
  channel: Channel;
  basis: "Vendor confirmed" | "Expected" | "In production" | "In transit";
}

function receiptDays(item: ItemRecord | undefined, plant: string) {
  return Math.max(0, item?.plant_mrp?.[plant]?.gr_processing_days ?? 0);
}

function scheduled(balance?: PlantBalance) {
  return Number(balance?.open_po_qty ?? 0) + Number(balance?.open_wo_qty ?? 0) + Number(balance?.in_transit_in ?? 0);
}

/** Use the dated, remaining quantity only. Plant projected ATP already includes incoming orders. */
export function incomingMaterials(
  materials: Materials, company: string, plant: string, today: string,
  purchases: PurchaseOrderRecord[], work: WorkOrderRecord[], transfers: Transfer[], calendar = plantCalendar(),
) {
  const arrivals: Arrival[] = [];
  const totals = new Map<string, number>();
  function add(channel: Channel, part: string, id: string, quantity: number, date: string | undefined, basis: Arrival["basis"]) {
    if (!date || date < today || !/^\d{4}-\d\d-\d\d$/.test(date) || !(quantity > 0)) return;
    const cap = Number(materials.balances.get(part)?.[channel] ?? 0);
    const key = part + "|" + channel;
    const total = round3((totals.get(key) ?? 0) + quantity);
    totals.set(key, total);
    if (total > cap) {
      // The ledger and the documents disagree. Don't guess which receipt is still open.
      for (let i = arrivals.length - 1; i >= 0; i--) {
        const a = arrivals[i];
        if (a.channel === channel && a.part === part) arrivals.splice(i, 1);
      }
      return;
    }
    const delay = channel === "open_wo_qty" ? 0 : receiptDays(materials.items.get(part), plant);
    arrivals.push({ id, part, quantity, date, available: calendar.shift(date, delay), basis, channel });
  }
  for (const po of purchases) {
    if (po.company !== company || po.plant_id !== plant || po.parent_wo_id || po.vendor_ack_status === "at_risk" ||
      (po.status !== "issued" && po.status !== "partially_received")) continue;
    for (const line of po.lines) {
      if (line.work_order_id || line.wbs_id || (line.item_category && line.item_category !== "stock") ||
        materials.items.get(line.item_id)?.base_unit !== line.unit) continue;
      const confirmed = line.vendor_confirmed_date || po.vendor_confirmed_date;
      add("open_po_qty", line.item_id, po.id, round3(Number(line.qty_ordered) - Number(line.qty_received ?? 0)),
        confirmed || line.vendor_promise_date || po.expected_date, confirmed ? "Vendor confirmed" : "Expected");
    }
  }
  for (const job of work) {
    if (job.company !== company || job.plant_id !== plant || job.sales_order_id || job.wbs_id ||
      (job.status !== "released" && job.status !== "in_progress")) continue;
    add("open_wo_qty", job.item_id, job.id, round3(Number(job.qty_ordered) - Number(job.qty_completed ?? 0)
      - Number(job.qty_scrapped ?? 0)), job.due_date, "In production");
  }
  for (const transfer of transfers) {
    if (transfer.to_plant_id !== plant || transfer.linked_sales_order_id || transfer.linked_work_order_id) continue;
    add("in_transit_in", transfer.part_id, transfer.sto_id, Number(transfer.qty_in_transit), transfer.due_date, "In transit");
  }
  return arrivals.sort((a, b) => a.available.localeCompare(b.available));
}

export interface Scenario {
  today: string;
  plant: string;
  quantity: number;
  shipDate: string;
  shopDays?: number;
  useReserve: boolean;
  calendar?: ReturnType<typeof plantCalendar>;
}

function purchase(part: BuildPart, needed: number, plant: string, today: string, calendar: ReturnType<typeof plantCalendar>) {
  if (!needed || !["purchased", "raw_bar_stock"].includes(part.item.kind)) return;
  const planning = part.item.plant_mrp?.[plant];
  if (planning?.source_plant || planning?.special_procurement === "sto_transfer40") return;
  const multiple = Number(planning?.lot_sizing === "FX" ? planning.fixed_lot_size :
    planning?.rounding_value ?? (planning?.lot_sizing === "PK" ? planning.fixed_lot_size : 0));
  const lot = Math.max(needed, Number(planning?.min_lot_size ?? 0));
  const quantity = multiple > 0 ? round3(Math.ceil(lot / multiple) * multiple) : lot;
  const lead = planning?.planned_delivery_days ?? planning?.lead_time_days;
  const delay = receiptDays(part.item, plant);
  const arrival = lead && lead > 0 ? calendar.shift(today, lead + delay) : undefined;
  return { quantity, lead, delay, arrival };
}

export function deliveryPlan(materials: Materials, arrivals: Arrival[], scenario: Scenario) {
  const { today, plant, quantity, shipDate, useReserve, calendar = plantCalendar() } = scenario;
  if (!Number.isSafeInteger(quantity) || quantity <= 0 || quantity > 100000) throw new Error("Try 1 to 100,000 whole units.");
  const stock = materials.plan(quantity, undefined, useReserve);
  const shopDays = scenario.shopDays ?? stock.shopDays;
  if (shopDays !== null && (!Number.isSafeInteger(shopDays) || shopDays < 0 || shopDays > 3650)) {
    throw new Error("Use whole workdays for the build.");
  }
  const days = shopDays ?? 0;
  const cutoff = shipDate ? calendar.shift(shipDate, days, -1) : today;
  const relevant = arrivals.filter(a => stock.parts.some(p => p.item.id === a.part));
  function incoming(day: string) {
    const quantities = new Map<string, number>();
    for (const a of relevant) if (a.available <= day) {
      quantities.set(a.part, round3((quantities.get(a.part) ?? 0) + a.quantity));
    }
    return quantities;
  }
  const needed = (part: BuildPart) => useReserve ? part.shortage : part.replenish;
  const byCutoff = incoming(cutoff);
  const batch = materials.plan(quantity, byCutoff, useReserve);
  const lines = batch.parts.map(part => {
    const supply = relevant.filter(a => a.part === part.item.id);
    const undated = Math.max(0, round3(scheduled(materials.balances.get(part.item.id))
      - supply.reduce((sum, a) => sum + a.quantity, 0)));
    const shortage = needed(part);
    const usable = Math.max(0, round3(part.available + part.inbound - part.earlier));
    const taken = Math.min(usable, round3(part.required - part.make));
    const draw = Math.max(0, round3(taken - Math.max(0, usable - part.reserve)));
    let uncovered = shortage;
    const expedite = [];
    for (const receipt of supply) {
      if (receipt.available <= cutoff || uncovered <= 0) continue;
      const units = Math.min(uncovered, receipt.quantity);
      const processing = receipt.channel === "open_wo_qty" ? 0 : receiptDays(part.item, plant);
      expedite.push({ ...receipt, units, by: calendar.shift(cutoff, processing, -1) });
      uncovered = round3(uncovered - units);
    }
    return { ...part, shortage, supply, undated, draw, expedite, uncovered, buy: purchase(part, uncovered, plant, today, calendar) };
  });
  const shortages = lines.filter(line => line.shortage > 0);
  const covers = (parts: BuildPart[]) => !parts.some(part => needed(part) > 0);
  function capacity(withReserve: boolean) {
    const enough = (size: number) => materials.plan(size, byCutoff, withReserve).parts
      .every(p => (withReserve ? p.shortage : p.replenish) === 0);
    if (enough(quantity)) return quantity;
    if (!materials.canResize) return undefined;
    let low = 0, high = quantity;
    while (high - low > 1) {
      const count = Math.floor((low + high) / 2);
      if (enough(count)) low = count;
      else high = count;
    }
    return low;
  }
  const possible = shortages.length ? capacity(useReserve) : quantity;
  const withReserve = !useReserve && shortages.length ? capacity(true) : undefined;
  const dates = [...new Set([today, ...relevant.map(a => a.available)])];
  let low = -1, high = dates.length;
  while (high - low > 1) {
    const mid = Math.floor((low + high) / 2);
    if (covers(materials.plan(quantity, incoming(dates[mid]), useReserve).parts)) high = mid;
    else low = mid;
  }
  const ready = dates[high] as string | undefined;
  const missing = shortages.filter(s => s.uncovered > 0);
  const purchased = missing.length && missing.every(s => s.buy?.arrival) ? calendar.shift([
    ...lines.flatMap(p => p.supply.filter(a => p.inbound > 0 && a.available <= cutoff).map(a => a.available)),
    ...shortages.flatMap(s => s.expedite.map(a => a.available)),
    ...missing.map(s => s.buy!.arrival!),
  ].sort().at(-1)!, days) : undefined;
  const ship = ready && shopDays !== null ? calendar.shift(ready, days) : undefined;
  const reserveHelps = !useReserve && shortages.length > 0 &&
    ((withReserve ?? 0) > (possible ?? 0) || shortages.some(s => s.reserve > 0));
  return { lines, shortages, possible, ready, ship, purchased, shopDays, cutoff, reserveHelps, withReserve };
}
