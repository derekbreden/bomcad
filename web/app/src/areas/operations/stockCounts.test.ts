import { QueryClient } from "@tanstack/react-query";
import { beforeAll, describe, expect, it } from "vitest";
import { loadBrowserRecords } from "../../data/browserRecords";
import { readWorkLink, workLink } from "../../kept/link";
import { readWorkInput } from "../../kept/open";
import { workFile } from "../../kept/work";
import { personalStockCompany } from "../../lib/browserSample";
import type { StockMovementDto } from "../../types/domain";
import { countSheetPdf, countSheetRows, heldRows } from "./countSheet";
import { recordSampleMovement } from "./InventorySample";
import { checkSampleStock, saveSampleOrder } from "./SalesSampleOrders";
import { newStockCount, restoreStock, stockCounts, stockFields, stockOf, type StockCount } from "./stockCounts";

const { slug: tenant, code: company } = personalStockCompany;
const plant = "US01-01";
const tube = { tenant, company, plant, part: "TUBE-700", name: "700x25c tube, Presta", lot: "", unit: "ea", currency: "USD", price: "4.20" };

beforeAll(async () => {
  const worker = "pdfjs-dist/legacy/build/pdf.worker.mjs";
  Object.assign(globalThis, { pdfjsWorker: await import(/* @vite-ignore */ worker) });
});

function shop() {
  const client = new QueryClient();
  loadBrowserRecords(client);
  return client;
}

/** Jo's shelf: twelve tubes counted in bin A, six more received, and seven held for Leah. */
function counted() {
  const client = shop();
  recordSampleMovement(client, {
    ...tube, location: "Tube bin A", difference: "12", reason: "Owned at the start", opening: true,
    newItem: { id: tube.part, sku: tube.part, name: tube.name, company, kind: "purchased", base_unit: "ea",
      standard_unit_cost_6dp: "4.20", default_sell_price: "9.99" },
  });
  client.setQueryData(["master-customers-cpq", tenant], { items: [{ id: "C-LEAH", version: 1,
    data: { id: "C-LEAH", company, code: "C-LEAH", name: "Leah Ortiz", payment_terms_days: 0 } }] });
  saveSampleOrder(client, tenant, {
    id: "SO-LEAH", company, plant_id: plant, customer_id: "C-LEAH", order_date: "2026-12-17", requested_date: "2026-12-18",
    currency: "USD", status: "confirmed",
    lines: [{ line_no: 1, item_id: tube.part, description: tube.name, qty_ordered: "7", qty_shipped: "0", unit: "ea", unit_price: "9.99" }],
  });
  recordSampleMovement(client, { ...tube, location: "Tube bin A", difference: "6", reason: "Received", receipt: "PB-016" });
  return client;
}

function kept(client: QueryClient): StockCount {
  return { ...newStockCount(), draft: stockOf(client) };
}

describe("your own stock", () => {
  it("comes back on another visit with its holds and receipts", () => {
    const record = kept(counted());
    expect(stockFields(JSON.parse(workFile(record)).draft)).toEqual(record.draft);
    expect(record.draft.movements.map(row => row.reference)).toEqual(["PB-016", "OPENING"]);

    const later = shop();
    restoreStock(later, record.draft);
    const promise = checkSampleStock(later, tenant, { company, part_id: tube.part, requested_plant: plant, qty_requested: "12" });
    expect(promise.plant_stocks).toEqual([{ plant, on_hand: "18", available: "11", earlier_demand: "7" }]);
    expect(later.getQueryData(["sales-order-diagnostics", tenant, "SO-LEAH", company]))
      .toMatchObject({ order: { id: "SO-LEAH", lines: [{ qty_ordered: "7" }] } });
    expect(later.getQueryData<{ movements: StockMovementDto[] }>(["ledger-movements", tenant, ""])?.movements)
      .toEqual(record.draft.movements);
    expect(stockOf(later)).toEqual(record.draft);
  });

  it("opens nothing from a damaged stock count", () => {
    const { draft } = kept(counted());
    expect(stockFields({ ...draft, positions: [{ ...draft.positions[0], available: "999" }] })).toBeUndefined();
    expect(stockFields({ ...draft, movements: [draft.movements[0], draft.movements[0]] })).toBeUndefined();
    expect(stockFields({ ...draft, customers: [] })).toBeUndefined();
    expect(stockFields({ ...draft, items: [{ ...draft.items[0], data: { ...draft.items[0].data, company: "OTHER" } }] })).toBeUndefined();
    const elsewhere = shop();
    expect(() => restoreStock(elsewhere, { ...draft, positions: [{ ...draft.positions[0], plant: "OTHER" }] })).toThrow();
    expect(stockOf(elsewhere)).toEqual({ items: [], customers: [], orders: [], positions: [], movements: [] });
  });

  it("goes to the other clerk in a link and comes back whole", async () => {
    const record = kept(counted());
    const link = await workLink(stockCounts, record);
    expect(link).toMatch(/^https:\/\/bomcad\.com\/try\/#work=[A-Za-z0-9_-]+$/);
    expect(await readWorkLink(link, [stockCounts])).toEqual(record);
    expect(await readWorkInput(new File([workFile(record)], record.id + ".bomcad.json"), [stockCounts])).toEqual(record);
  });

  it("prints a count sheet that opens the same stock again", async () => {
    const record = kept(counted());
    expect(countSheetRows(record)).toEqual([{ location: "Tube bin A", name: tube.name, sku: tube.part, onHand: "18", unit: "ea" }]);
    expect(heldRows(record)).toEqual([{ customer: "Leah Ortiz", order: "SO-LEAH", date: "2026-12-18", quantity: "7 ea", name: tube.name }]);
    const { blob, filename } = await countSheetPdf(record, await workLink(stockCounts, record));
    expect(filename).toMatch(new RegExp(`^Stock count \\d{4}-\\d{2}-\\d{2} ${record.id}\\.pdf$`));
    const bytes = new Uint8Array(await new File([blob], filename).arrayBuffer());
    expect(new TextDecoder().decode(bytes.subarray(0, 5))).toBe("%PDF-");
    expect(await readWorkInput(new File([bytes], filename, { type: "application/pdf" }), [stockCounts])).toEqual(record);
  }, 30_000);
});
