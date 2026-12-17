import { QueryClient } from "@tanstack/react-query";
import { describe, expect, it } from "vitest";
import { loadBrowserRecords } from "../../data/browserRecords";
import { sampleCompanies } from "../../lib/studios";
import type { CustomerRecord, StockMovementDto } from "../../types/domain";
import { recordSampleMovement } from "./InventorySample";
import { parseStockCopy, readStockCopyRecords, restoreStockCopyRecords } from "./inventoryCopyRecords";
import { checkSampleStock, saveSampleOrder } from "./SalesSampleOrders";

const { slug: tenant, code: company } = sampleCompanies.enterprise_mfg;
const part = "T27", name = "27 x 1 1/4 tube";
const movement = {
  tenant, company, name, part, plant: "P100", location: "Bin B", lot: "", unit: "ea", currency: "USD",
  price: "4", reason: "Opening stock at Bin B",
};

function sample() {
  const client = new QueryClient();
  loadBrowserRecords(client);
  return client;
}

function prepared() {
  const client = sample();
  const customer = client.getQueryDefaults(["master-customers-cpq", tenant]).initialData as { items: { data: CustomerRecord }[] };
  recordSampleMovement(client, {
    ...movement, difference: "12", opening: true,
    newItem: { id: part, sku: part, name, company, kind: "purchased", base_unit: "ea", standard_unit_cost_6dp: "4", default_sell_price: "9" },
  });
  saveSampleOrder(client, tenant, {
    id: "SO-T27", company, plant_id: "P100", customer_id: customer.items[0].data.id,
    order_date: "2026-12-16", requested_date: "2026-12-17", currency: "USD", status: "confirmed",
    lines: [{ line_no: 1, item_id: part, description: name, qty_ordered: "7", qty_shipped: "0", unit: "ea", unit_price: "9" }],
  });
  recordSampleMovement(client, { ...movement, reason: "Received at Bin B", difference: "6", receipt: "PB-016" });
  recordSampleMovement(client, { ...movement, plant: "P200", location: "Crate", reason: "Separate delivery", difference: "4", receipt: "PB-017" });
  return client;
}

describe("Browser stock copy", () => {
  it("restores the real order, per-plant stock and receipt over the untouched example records", () => {
    const original = prepared();
    const saved = parseStockCopy(JSON.stringify(readStockCopyRecords(original)));
    expect(saved.items.map(row => row.id)).toEqual([part]);
    expect(saved.orders.map(row => row.id)).toEqual(["SO-T27"]);
    expect(saved.customers).toEqual([]);
    expect(saved.positions).toHaveLength(2);
    expect(saved.movements.map(row => row.reference)).toEqual(["PB-017", "PB-016", "OPENING"]);
    expect(Object.keys(saved).sort()).toEqual(["customers", "format", "items", "movements", "orders", "positions"]);

    const restored = sample();
    restoreStockCopyRecords(restored, saved);
    const promise = checkSampleStock(restored, tenant, { company, part_id: part, requested_plant: "P100", qty_requested: "12" });
    expect(promise.local_available).toBe("11");
    expect(promise.plant_stocks).toEqual([
      { plant: "P100", on_hand: "18", available: "11", earlier_demand: "7" },
      { plant: "P200", on_hand: "4", available: "4", earlier_demand: "0" },
    ]);
    const order = restored.getQueryData(["sales-order-diagnostics", tenant, "SO-T27", company]);
    expect(order).toMatchObject({ order: { id: "SO-T27", lines: [{ qty_ordered: "7" }] } });
    const ledger = restored.getQueryData<{ movements: StockMovementDto[] }>(["ledger-movements", tenant, ""]);
    expect(ledger?.movements).toEqual(saved.movements);
    const catalog = restored.getQueryData<{ items: { id: string }[] }>(["master", tenant, "items"]);
    expect(catalog?.items.some(entry => entry.id === "MHC-SOL-01")).toBe(true);
    expect(readStockCopyRecords(restored)).toEqual(saved);
    original.clear();
    restored.clear();
  });

  it("rejects a damaged snapshot or records from another plant before touching the demo", () => {
    const writer = prepared();
    const saved = readStockCopyRecords(writer);
    expect(() => parseStockCopy(JSON.stringify({ ...saved, format: "other" }))).toThrow();
    expect(() => parseStockCopy(JSON.stringify({
      ...saved, positions: [{ ...saved.positions[0], available: "999" }],
    }))).toThrow();
    expect(() => parseStockCopy(JSON.stringify({
      ...saved, movements: [saved.movements[0], saved.movements[0]],
    }))).toThrow();
    const reader = sample();
    expect(() => restoreStockCopyRecords(reader, {
      ...saved, positions: [{ ...saved.positions[0], plant: "OTHER" }],
    })).toThrow();
    expect(readStockCopyRecords(reader)).toMatchObject({ items: [], customers: [], orders: [], positions: [], movements: [] });
    writer.clear();
    reader.clear();
  });
});

