import { QueryClient, type QueryKey } from "@tanstack/react-query";
import { declareKind, newWork, type KeptWork } from "../../kept/work";
import { personalStockCompany } from "../../lib/browserSample";
import { validDate } from "../../lib/format";
import type { CustomerRecord, ItemRecord, SalesOrderLineRecord, SalesOrderRecord, StockMovementDto } from "../../types/domain";
import { restoreSamplePositions, samplePositionKey, type SampleLedger, type SamplePosition } from "./InventorySample";
import { refreshSampleSupply } from "./SalesSampleOrders";

/**
 * A person's own stock as kept work: the items they count, the shelves they keep them on, the
 * customers they hold stock for, the holds and every movement. It lives in the browser sample's
 * "Your stock" company, and this module reads it from that company's records and puts it back.
 */

interface Entry<T> { id: string; data: T; version: number; archived?: boolean }
interface Entries<T> { items: Entry<T>[]; total?: number; count?: number }
interface Movements { company: string; count: number; movements: StockMovementDto[] }

export interface StockFields {
  items: Entry<ItemRecord>[];
  customers: Entry<CustomerRecord>[];
  orders: Entry<SalesOrderRecord>[];
  positions: SamplePosition[];
  movements: StockMovementDto[];
}

export type StockCount = KeptWork<StockFields>;

const { slug: tenant, code: company } = personalStockCompany;
const keys = {
  items: ["master", tenant, "items"],
  customers: ["master-customers-cpq", tenant],
  orders: ["master-sales-orders", tenant],
  ledger: ["ledger-stock", tenant],
  movements: ["ledger-movements", tenant, ""],
  stock: ["ops-multi-plant-stock", tenant, company],
} as const;

const object = (value: unknown): value is Record<string, unknown> =>
  value !== null && typeof value === "object" && !Array.isArray(value);
const text = (value: unknown): value is string => typeof value === "string";
const name = (value: unknown): value is string => text(value) && !!value.trim();
const number = (value: unknown): value is string => text(value) && /^[+-]?(?:\d+\.?\d*|\.\d+)(?:e[+-]?\d+)?$/i.test(value)
  && Number.isFinite(Number(value));
const nonnegative = (value: unknown): value is string => number(value) && Number(value) >= 0;
const integer = (value: unknown): value is number => typeof value === "number" && Number.isSafeInteger(value) && value > 0;
const optional = (value: unknown, test: (value: unknown) => boolean) => value == null || test(value);
const objects = (value: unknown) => Array.isArray(value) && value.every(object);
const ours = (value: unknown): value is Record<string, unknown> & { id: string; company: string } =>
  object(value) && value.company === company && name(value.id);

function item(value: unknown): value is ItemRecord {
  return ours(value) && name(value.sku) && name(value.name) && name(value.base_unit)
    && ["purchased", "manufactured", "raw_bar_stock", "service", "non_inventory", "phantom"].includes(String(value.kind))
    && nonnegative(value.standard_unit_cost_6dp) && nonnegative(value.default_sell_price)
    && optional(value.uom_conversions, objects)
    && optional(value.plant_mrp, settings => object(settings) && Object.values(settings).every(object));
}

function customer(value: unknown): value is CustomerRecord {
  return ours(value) && name(value.name) && name(value.code)
    && optional(value.email, text) && optional(value.phone, text)
    && optional(value.billing_address, object) && optional(value.shipping_address, object)
    && optional(value.properties, objects) && optional(value.contacts, objects);
}

function line(value: unknown): value is SalesOrderLineRecord {
  return object(value) && integer(value.line_no) && name(value.item_id) && text(value.description)
    && name(value.unit) && nonnegative(value.qty_ordered) && Number(value.qty_ordered) > 0 && nonnegative(value.unit_price)
    && optional(value.qty_shipped, nonnegative) && Number(value.qty_shipped ?? 0) <= Number(value.qty_ordered)
    && optional(value.requested_date, validDate) && optional(value.configuration_json, object)
    && optional(value.configured_bom_json, object) && optional(value.configured_routing_json, object);
}

function order(value: unknown): value is SalesOrderRecord {
  return ours(value) && name(value.plant_id) && name(value.customer_id) && validDate(value.order_date)
    && /^[A-Z]{3}$/.test(String(value.currency)) && optional(value.requested_date, validDate)
    && optional(value.status, status => ["draft", "confirmed", "in_production", "partially_shipped", "shipped", "invoiced", "closed", "cancelled"].includes(String(status)))
    && optional(value.bill_to, object) && optional(value.ship_to, object) && optional(value.notes, objects)
    && Array.isArray(value.lines) && value.lines.length > 0 && value.lines.every(line)
    && new Set(value.lines.map(row => row.line_no)).size === value.lines.length;
}

function position(value: unknown): value is SamplePosition {
  return object(value) && value.company === company && name(value.part_id) && name(value.plant) && name(value.storage_location)
    && name(value.base_unit) && object(value.bucket) && ["unrestricted", "quarantine", "blocked"].includes(String(value.bucket.kind))
    && nonnegative(value.on_hand) && nonnegative(value.available) && Number(value.available) <= Number(value.on_hand)
    && (value.bucket.kind !== "blocked" || Number(value.available) === 0)
    && nonnegative(value.total_value) && optional(value.unit_cost, nonnegative) && optional(value.reserved, nonnegative)
    && optional(value.lot_id, text) && optional(value.serial_no, text)
    && optional(value.layers, layers => Array.isArray(layers) && layers.every(layer => object(layer)
      && nonnegative(layer.remaining_qty) && nonnegative(layer.remaining_value) && nonnegative(layer.unit_cost)));
}

function movement(value: unknown): value is StockMovementDto {
  return object(value) && name(value.id) && integer(value.seq) && validDate(value.date)
    && name(value.recorded_at) && Number.isFinite(Date.parse(value.recorded_at))
    && name(value.movement_type) && name(value.sap_code) && name(value.part_id) && name(value.plant)
    && name(value.sloc) && name(value.unit) && number(value.qty) && nonnegative(value.unit_cost)
    && nonnegative(value.total_value) && /^[A-Z]{3}$/.test(String(value.currency)) && text(value.actor)
    && typeof value.reversed === "boolean" && optional(value.reference, text) && optional(value.reason, text)
    && optional(value.order_id, text) && optional(value.lot_id, text) && optional(value.serial_no, text)
    && optional(value.shelf_hold_from, from => name(from) && value.movement_type === "StorageTransfer"
      && value.sap_code === "311" && name(value.reference) && ["Set aside", "Put back on the shelf"].includes(String(value.reason)))
    && optional(value.counter_receipt, receipt => object(receipt) && name(receipt.id) && validDate(receipt.date)
      && optional(receipt.order_id, text));
}

function entries<T extends { id: string }>(value: unknown, test: (value: unknown) => value is T): value is Entry<T>[] {
  return Array.isArray(value) && value.every(row => object(row) && test(row.data)
    && row.id === row.data.id && integer(row.version) && optional(row.archived, archived => typeof archived === "boolean"))
    && new Set(value.map(row => row.id)).size === value.length;
}

/** The stock a stored or carried value holds, or undefined when any part of it doesn't fit. */
export function stockFields(value: unknown): StockFields | undefined {
  if (!object(value)) return;
  const { items, customers, orders, positions, movements } = value;
  if (!entries(items, item) || !entries(customers, customer) || !entries(orders, order)
    || !Array.isArray(positions) || !positions.every(position)
    || new Set(positions.map(samplePositionKey)).size !== positions.length
    || !Array.isArray(movements) || !movements.every(movement)
    || new Set(movements.map(row => row.id)).size !== movements.length
    || new Set(movements.map(row => row.seq)).size !== movements.length) return;
  const known = new Set(items.map(row => row.id));
  const people = new Set(customers.map(row => row.id));
  if (positions.some(row => !known.has(row.part_id)) || movements.some(row => !known.has(row.part_id))
    || orders.some(({ data }) => !people.has(data.customer_id) || data.lines.some(row => !known.has(row.item_id)))) return;
  return { items, customers, orders, positions, movements };
}

export const stockCounts = declareKind<StockFields>({
  name: "stock-count", noun: "stock count", prefix: "STK", page: "try/", arena: "inventory",
  title: fields => "Your stock · " + (fields.items.length === 1 ? "1 part" : fields.items.length + " parts"),
  fields: stockFields, problem: () => "", revised: fields => fields,
});

export const emptyStock = (): StockFields => ({ items: [], customers: [], orders: [], positions: [], movements: [] });

export const newStockCount = () => newWork(stockCounts, emptyStock());

function initial<T>(client: QueryClient, key: QueryKey) {
  return client.getQueryDefaults(key).initialData as T;
}
function current<T>(client: QueryClient, key: QueryKey) {
  return client.getQueryData<T>(key) ?? initial<T>(client, key);
}

/** The stock as the "Your stock" company holds it now. */
export function stockOf(client: QueryClient): StockFields {
  return {
    items: current<Entries<ItemRecord>>(client, keys.items).items,
    customers: current<Entries<CustomerRecord>>(client, keys.customers).items,
    orders: current<Entries<SalesOrderRecord>>(client, keys.orders).items,
    positions: current<SampleLedger>(client, keys.ledger).positions,
    movements: current<Movements>(client, keys.movements).movements,
  };
}

/** Whether a change to this record set can change the stock. */
export function isStockKey(key: QueryKey) {
  return [keys.items, keys.customers, keys.orders, keys.ledger, keys.movements]
    .some(part => part.length === key.length && part.every((value, index) => value === key[index]));
}

const listed = <T>(baseline: Entries<T>, items: Entry<T>[]): Entries<T> => ({ ...baseline, items,
  ...(typeof baseline.total === "number" && { total: items.length }),
  ...(typeof baseline.count === "number" && { count: items.length }),
});

/** Puts a kept stock into the empty "Your stock" company, with availability worked out again. */
export function restoreStock(client: QueryClient, saved: StockFields) {
  const staging = new QueryClient({ defaultOptions: { queries: { gcTime: Infinity } } });
  for (const key of [...Object.values(keys), ["master", tenant, "boms"], ["sales-orders-readiness", tenant, company]]) {
    staging.setQueryDefaults(key, client.getQueryDefaults(key));
  }
  try {
    const plants = new Set(initial<{ plants: { plant_id: string }[] }>(client, keys.stock).plants.map(plant => plant.plant_id));
    if (saved.positions.some(row => !plants.has(row.plant)) || saved.movements.some(row => !plants.has(row.plant))
      || saved.orders.some(({ data }) => !plants.has(data.plant_id))) {
      throw new Error("This stock count uses a shop this browser doesn’t have.");
    }
    const orders = { ...initial<Entries<SalesOrderRecord>>(client, keys.orders),
      items: saved.orders.map(row => ({ ...row, archived: row.archived ?? false })) };
    staging.setQueryData(keys.items, listed(initial<Entries<ItemRecord>>(client, keys.items), saved.items));
    staging.setQueryData(keys.customers, listed(initial<Entries<CustomerRecord>>(client, keys.customers), saved.customers));
    staging.setQueryData(keys.orders, orders);
    staging.setQueryData(keys.movements, { ...initial<Movements>(client, keys.movements),
      movements: saved.movements, count: saved.movements.length });
    restoreSamplePositions(staging, tenant, company, saved.positions);
    refreshSampleSupply(staging, tenant, company, orders);
    for (const [key, data] of staging.getQueriesData({})) client.setQueryData(key, data);
  } finally {
    staging.clear();
  }
}
