import { expect, it } from "vitest";
import type { BomRecord, ItemRecord } from "../../types/domain";
import type { MultiPlantPartDto } from "../operations/InventoryRemnantsView";
import { revisionLine } from "../operations/SalesStudy";
import { batchPlan, initialSizes } from "./batchOptions";
import { batchPrice, batchSize, type QuoteStudy } from "./quoteStudy";

const company = "US01", plant = "A1", date = "2026-12-15";
const proposal: QuoteStudy = {
  tenant: "factory", company, plant, effectiveDate: date, bomId: "BOM-1", partId: "UNIT", partName: "Meter",
  fromRevision: "A", toRevision: "B", unit: "ea", change: "Use two clips", quantity: 20, description: "Meter with two clips",
  materialCost: 60, currentMaterialCost: 40, unitPrice: "8.00", targetMargin: 25, additionalBatchCost: "60.00",
  components: [{part_id: "CLIP", qty_required: "40", unit: "ea"}, {part_id: "CRATE", qty_required: "1", qty_fixed: "1", unit: "ea"}],
  evidence: {
    effectiveDate: date, currentPart: "CLIP", proposedPart: "CLIP", currentQty: "1", proposedQty: "2",
    unit: "ea", basis: "per assembly", reason: "", measurement: "", shortages: "", orderImpact: "",
    workOrders: [], salesOrders: [],
  },
};

function fixtures() {
  const item = (id: string, cost: string): ItemRecord => ({
    id, company, sku: id, kind: "purchased", name: id, base_unit: "ea", standard_unit_cost_6dp: cost, default_sell_price: "",
  });
  const stock = (part_id: string, qty: string, demand = "0", safety = "0"): MultiPlantPartDto => ({
    part_id, name: part_id, total_unrestricted: qty, total_in_transit: "0", total_quarantined: "0", transfer_recommendations: [],
    by_plant: [{ plant_id: plant, plant_name: plant, open_demand_qty: demand, safety_stock: safety, available: qty,
      unrestricted: qty, quarantined: "0", reserved: "0", open_po_qty: "200", net_atp: "200",
      transferable_qty: "0", in_transit_in: "0", in_transit_out: "0" }],
  });
  const root: BomRecord = { id: "BOM-1", company, parent_item_id: "UNIT", revision: "A", plant_id: plant, base_qty: "1",
    lines: [
      { component_item_id: "CLIP", qty_per: "1", unit: "ea" },
      { component_item_id: "CRATE", qty_per: "1", unit: "ea", fixed_qty: true },
    ] };
  return {
    items: [item("UNIT", "17"), item("CLIP", "1"), item("CRATE", "20")], boms: [root],
    stock: [stock("CLIP", "38", "4", "10"), stock("CRATE", "1")],
  };
}

it("rebuilds each candidate from the proposed BOM and preserves the one crate, earlier demand and reserve", () => {
  const sources = fixtures();
  const result = batchPlan(proposal, sources).compare(["12", "20", "50"]);
  expect(result).toMatchObject({ capacity: 12, usingReserve: 17, limit: ["CLIP"] });
  expect(result.options.map(o => o?.materials)).toEqual([44, 60, 120]);
  expect(result.options.map(o => o?.parts?.get("CRATE")?.required)).toEqual([1, 1, 1]);
  expect(result.options[1]?.parts?.get("CLIP")).toMatchObject({ required: 40, shortage: 6, replenish: 16 });
  const terms = result.options.map(o => batchPrice(o!.materials, o!.quantity, "60", "99", {by: "margin", value: "25"}));
  expect(terms.map(p => p.unitPrice)).toEqual(["11.56", "8.00", "4.80"]);
  expect(terms[1]).toMatchObject({ total: 160, margin: 25, cost: 120, extra: 60 });
  sources.stock[1].by_plant[0].available = "0";
  expect(batchPlan(proposal, sources).compare(["12", "20", "50"])).toMatchObject({ capacity: 0, limit: ["CRATE"] });
});

it("requires a matching plan and distinguishes unknown stock from real zero stock and missing material prices", () => {
  const sources = fixtures();
  const sizes = ["12", "20", "50"];
  sources.stock.pop();
  sources.items[2].standard_unit_cost_6dp = "";
  const result = batchPlan(proposal, sources).compare(sizes);
  expect(result.capacity).toBeUndefined();
  expect(result.problem).toContain("CRATE");
  expect(result.options[2]).toMatchObject({ materials: null, missing: ["CRATE"] });
  expect(batchPrice(null, 50, "60", "99", {by: "margin", value: "25"})).toMatchObject({ total: null, margin: null });
  expect(batchPrice(null, 50, "60", "99")).toMatchObject({ total: 4950, margin: null });
  expect(batchPlan(proposal, { ...sources, stock: undefined }).compare(sizes).problem).toMatch(/unavailable/);
  sources.boms[0].lines[0].qty_per = "20";
  expect(batchPlan(proposal, sources).compare(sizes).options).toEqual([undefined, undefined, undefined]);
});

it("keeps a single authoritative allowance when Sales changes a price before saving", () => {
  const saved = revisionLine(proposal, "40", "").configuration_json;
  expect(saved).toMatchObject({ additional_batch_cost: "40.00", estimated_unit_cost: "5.000000" });
  expect(saved?.study).not.toHaveProperty("additionalBatchCost");
  expect(proposal.additionalBatchCost).toEqual("60.00");
});

it("keeps fractional prices, invalid sizes and incomplete setup costs out of estimates", () => {
  for (const n of [1, 2, 3, 4, 20, 100000]) {
    const values = initialSizes(n).map(batchSize);
    expect(values).not.toContain(undefined);
    expect(values).toContain(n);
    expect(new Set(values).size).toBe(3);
  }
  for (const text of ["", "0", "-1", "12.5", "100001", "1e3", "NaN"]) expect(batchSize(text)).toBeUndefined();
  for (const text of ["-2", "0.005", "1e3", " ", "NaN"]) {
    expect(batchPrice(60, 20, text, "10", { by: "margin", value: "25" })).toMatchObject({ extra: null, total: null });
  }
});
