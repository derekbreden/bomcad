import type { OpenApiSchemas } from "../../api/client";
import type { PostalAddress } from "../../lib/postalAddress";
import type { CustomerRecord, ItemRecord, SalesOrderRecord } from "../../types/domain";
import type { MasterContactItem } from "../books/components/ContactsBookPanel";
import { contactKey, personKey } from "../books/customerMatch";
import type { StockFields } from "./stockCounts";

/**
 * How a person's own stock becomes a company's records: each new item opens with everything it
 * has on hand at its main shelf, and what sits on another shelf moves there after; customers
 * the company already has are matched by name and address; open holds become orders.
 */

export type OpeningRow = OpenApiSchemas["OpeningStockRow"];

export interface ShelfMove { part: string; from: string; to: string; qty: string; unit: string }

export interface StockArrival {
  opening: OpeningRow[];
  moves: ShelfMove[];
  /** Items the company already has. Their counts stay as the company keeps them. */
  existing: ItemRecord[];
  /** Items with nothing on hand: added to the catalog. */
  empty: ItemRecord[];
  customers: { customer: CustomerRecord; match?: MasterContactItem }[];
  holds: SalesOrderRecord[];
}

const open = new Set(["draft", "confirmed", "in_production", "partially_shipped"]);

/** Where a customer gets mail, as Books compares it. */
export function customerAddress(customer: CustomerRecord): PostalAddress {
  const address = (customer.billing_address ?? customer.shipping_address ?? {}) as Record<string, unknown>;
  const text = (key: string) => typeof address[key] === "string" ? address[key] as string : "";
  return {
    street: [text("street"), text("street2")].filter(Boolean).join("\n"),
    city: text("city"), state: text("state"), postalCode: text("postal_code"),
  };
}

export function stockArrival(fields: StockFields, company: { items: Iterable<string>; customers: MasterContactItem[] }): StockArrival {
  const taken = new Set([...company.items].map(id => id.toLowerCase()));
  const arrival: StockArrival = { opening: [], moves: [], existing: [], empty: [], customers: [], holds: [] };
  for (const { data: item } of fields.items) {
    if (taken.has(item.id.toLowerCase()) || taken.has(item.sku.toLowerCase())) {
      arrival.existing.push(item);
      continue;
    }
    const shelves = fields.positions.filter(position => position.part_id === item.id && Number(position.on_hand) > 0)
      .sort((a, b) => Number(a.bucket.kind !== "unrestricted") - Number(b.bucket.kind !== "unrestricted")
        || Number(b.on_hand) - Number(a.on_hand));
    const [main, ...others] = shelves;
    if (!main) {
      arrival.empty.push(item);
      continue;
    }
    const total = shelves.reduce((sum, position) => sum + Number(position.on_hand), 0);
    const price = Number(item.default_sell_price) > 0 ? { sell_price: Number(item.default_sell_price).toFixed(2) } : {};
    arrival.opening.push({
      part_id: item.id, name: item.name, storage_location: main.storage_location, qty: String(Number(total.toFixed(6))),
      unit: item.base_unit, unit_cost: String(Number(Number(item.standard_unit_cost_6dp).toFixed(6))), ...price,
    });
    for (const shelf of others) {
      arrival.moves.push({ part: item.id, from: main.storage_location, to: shelf.storage_location, qty: shelf.on_hand, unit: item.base_unit });
    }
  }
  const known = new Map(company.customers.map(contact => [contactKey(contact), contact]));
  arrival.customers = fields.customers.map(({ data: customer }) => ({
    customer, match: known.get(personKey(customer.name, customerAddress(customer))),
  }));
  arrival.holds = fields.orders.filter(({ data, archived }) => !archived && open.has(data.status ?? "confirmed")
    && data.lines.some(line => Number(line.qty_ordered) > Number(line.qty_shipped ?? 0))).map(({ data }) => data);
  return arrival;
}

/** A hold as the company takes it: its customer, plant and company there, the rest as it was set aside. */
export function holdFor(order: SalesOrderRecord, company: string, plant: string, customers: Map<string, string>): SalesOrderRecord {
  return {
    ...order, company, plant_id: plant, customer_id: customers.get(order.customer_id) ?? order.customer_id,
    lines: order.lines.map(line => ({ ...line, qty_shipped: "0" })),
  };
}
