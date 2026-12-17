import { QueryClient, type QueryKey } from "@tanstack/react-query";
import { validDate } from "../../lib/format";
import { sampleCompanies } from "../../lib/studios";
import type { CustomerRecord, ItemRecord, SalesOrderLineRecord, SalesOrderRecord, StockMovementDto } from "../../types/domain";
import { restoreSamplePositions, samplePositionKey, type SampleLedger, type SamplePosition } from "./InventorySample";
import { refreshSampleSupply } from "./SalesSampleOrders";

const defaultCompany = sampleCompanies.enterprise_mfg;
interface StockCompany { slug: string; code: string }
const keysFor = ({ slug: tenant, code: company }: StockCompany) => ({
  items: ["master", tenant, "items"],
  customers: ["master-customers-cpq", tenant],
  orders: ["master-sales-orders", tenant],
  ledger: ["ledger-stock", tenant],
  movements: ["ledger-movements", tenant, ""],
  stock: ["ops-multi-plant-stock", tenant, company],
} as const);

interface Entry<T> { id: string; data: T; version: number; archived?: boolean }
interface Entries<T> { items: Entry<T>[]; total?: number; count?: number }
interface Movements { company: string; count: number; movements: StockMovementDto[] }
export interface StockCopyRecords {
  format: "bomcad-stock-copy";
  items: Entry<ItemRecord>[];
  customers: Entry<CustomerRecord>[];
  orders: Entry<SalesOrderRecord>[];
  positions: SamplePosition[];
  movements: StockMovementDto[];
}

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

function record(value: unknown, company: string): value is Record<string, unknown> & { id: string; company: string } {
  return object(value) && value.company === company && name(value.id);
}

function item(value: unknown, company: string): value is ItemRecord {
  return record(value, company) && name(value.sku) && name(value.name) && name(value.base_unit)
    && ["purchased", "manufactured", "raw_bar_stock", "service", "non_inventory", "phantom"].includes(String(value.kind))
    && nonnegative(value.standard_unit_cost_6dp) && nonnegative(value.default_sell_price)
    && optional(value.uom_conversions, objects)
    && optional(value.plant_mrp, settings => object(settings) && Object.values(settings).every(object));
}

function customer(value: unknown, company: string): value is CustomerRecord {
  return record(value, company) && name(value.name) && name(value.code)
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

function order(value: unknown, company: string): value is SalesOrderRecord {
  return record(value, company) && name(value.plant_id) && name(value.customer_id) && validDate(value.order_date)
    && /^[A-Z]{3}$/.test(String(value.currency)) && optional(value.requested_date, validDate)
    && optional(value.status, status => ["draft", "confirmed", "in_production", "partially_shipped", "shipped", "invoiced", "closed", "cancelled"].includes(String(status)))
    && optional(value.bill_to, object) && optional(value.ship_to, object) && optional(value.notes, objects)
    && Array.isArray(value.lines) && value.lines.length > 0 && value.lines.every(line)
    && new Set(value.lines.map(row => row.line_no)).size === value.lines.length;
}

function position(value: unknown, company: string): value is SamplePosition {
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

export function parseStockCopy(raw: string, { code }: StockCompany = defaultCompany): StockCopyRecords {
  const saved: unknown = JSON.parse(raw);
  if (object(saved) && saved.format === "bomcad-stock-copy"
    && entries(saved.items, (value): value is ItemRecord => item(value, code))
    && entries(saved.customers, (value): value is CustomerRecord => customer(value, code))
    && entries(saved.orders, (value): value is SalesOrderRecord => order(value, code))
    && Array.isArray(saved.positions) && saved.positions.every(value => position(value, code))
    && new Set(saved.positions.map(samplePositionKey)).size === saved.positions.length
    && Array.isArray(saved.movements) && saved.movements.every(movement)
    && new Set(saved.movements.map(row => row.id)).size === saved.movements.length
    && new Set(saved.movements.map(row => row.seq)).size === saved.movements.length) {
    const { format, items, customers, orders, positions, movements } = saved;
    return { format, items, customers, orders, positions, movements };
  }
  throw new Error("Invalid stock copy");
}

function initial<T>(client: QueryClient, key: QueryKey) {
  return client.getQueryDefaults(key).initialData as T;
}
function current<T>(client: QueryClient, key: QueryKey) {
  return client.getQueryData<T>(key) ?? initial<T>(client, key);
}

function changed<T>(baseline: T[], currentRows: T[], key: (row: T) => string) {
  const original = new Map(baseline.map(row => [key(row), row]));
  return currentRows.filter(row => {
    const before = original.get(key(row));
    return row !== before && (!before || JSON.stringify(row) !== JSON.stringify(before));
  });
}

function changedEntries<T>(client: QueryClient, key: QueryKey) {
  return changed(initial<Entries<T>>(client, key).items, current<Entries<T>>(client, key).items, row => row.id);
}

export function readStockCopyRecords(client: QueryClient, company: StockCompany = defaultCompany): StockCopyRecords {
  const keys = keysFor(company);
  return {
    format: "bomcad-stock-copy",
    items: changedEntries<ItemRecord>(client, keys.items),
    customers: changedEntries<CustomerRecord>(client, keys.customers),
    orders: changedEntries<SalesOrderRecord>(client, keys.orders),
    positions: changed(initial<SampleLedger>(client, keys.ledger).positions, current<SampleLedger>(client, keys.ledger).positions, samplePositionKey),
    movements: changed(initial<Movements>(client, keys.movements).movements,
      current<Movements>(client, keys.movements).movements, row => row.id),
  };
}

export function isStockCopyRecordKey(key: QueryKey, company: StockCompany = defaultCompany) {
  const keys = keysFor(company);
  return [keys.items, keys.customers, keys.orders, keys.ledger, keys.movements]
    .some(part => part.length === key.length && part.every((value, index) => value === key[index]));
}

function merge<T>(baseline: Entries<T>, saved: Entry<T>[], newestFirst = false): Entries<T> {
  const replaced = new Map(saved.map(row => [row.id, row]));
  const prior = baseline.items.map(row => replaced.get(row.id) ?? row);
  const existing = new Set(baseline.items.map(row => row.id));
  const added = saved.filter(row => !existing.has(row.id));
  const items = newestFirst ? [...added, ...prior] : [...prior, ...added];
  return { ...baseline, items,
    ...(typeof baseline.total === "number" && { total: items.length }),
    ...(typeof baseline.count === "number" && { count: items.length }),
  };
}

export function restoreStockCopyRecords(client: QueryClient, saved: StockCopyRecords, scope: StockCompany = defaultCompany) {
  const keys = keysFor(scope);
  const { slug: tenant, code: company } = scope;
  const staging = new QueryClient({ defaultOptions: { queries: { gcTime: Infinity } } });
  for (const key of [...Object.values(keys), ["master", tenant, "boms"], ["sales-orders-readiness", tenant, company]]) {
    staging.setQueryDefaults(key, client.getQueryDefaults(key));
  }
  try {
    const items = merge(initial<Entries<ItemRecord>>(client, keys.items), saved.items);
    const customers = merge(initial<Entries<CustomerRecord>>(client, keys.customers), saved.customers);
    const savedOrders = merge(initial<Entries<SalesOrderRecord>>(client, keys.orders), saved.orders, true);
    const orders = { ...savedOrders, items: savedOrders.items.map(row => ({ ...row, archived: row.archived ?? false })) };
    const knownItems = new Set(items.items.map(row => row.id));
    const knownCustomers = new Set(customers.items.map(row => row.id));
    const plants = new Set(initial<{ plants: { plant_id: string }[] }>(client, keys.stock).plants.map(plant => plant.plant_id));
    if (saved.positions.some(row => !knownItems.has(row.part_id) || !plants.has(row.plant))
      || saved.movements.some(row => !knownItems.has(row.part_id) || !plants.has(row.plant))
      || saved.orders.some(({ data }) => !knownCustomers.has(data.customer_id) || !plants.has(data.plant_id))) {
      throw new Error("The stock copy uses records outside this example");
    }
    staging.setQueryData(keys.items, items);
    staging.setQueryData(keys.customers, customers);
    staging.setQueryData(keys.orders, orders);
    const original = initial<Movements>(client, keys.movements);
    const movementIds = new Set(saved.movements.map(row => row.id));
    const movements = [...saved.movements, ...original.movements.filter(row => !movementIds.has(row.id))];
    staging.setQueryData(keys.movements, { ...original, movements, count: movements.length });
    restoreSamplePositions(staging, tenant, company, saved.positions);
    refreshSampleSupply(staging, tenant, company, orders);
    for (const [key, data] of staging.getQueriesData({})) {
      client.setQueryData(key, data);
    }
  } finally {
    staging.clear();
  }
}

