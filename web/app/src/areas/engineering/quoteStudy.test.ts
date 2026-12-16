import { expect, it } from "vitest";
import type { BomRecord } from "../../types/domain";
import { buildPlan, componentUsage, coveredAssemblies } from "./buildPlan";
import { machineCost } from "./machineTime";
import { batchPrice, priceStudy } from "./quoteStudy";

it("carries the assembly's list price and the amount left after buying materials", () => {
  expect(priceStudy(2055, 20, "189.00")).toMatchObject({
    unitPrice: "189.00", targetMargin: null, total: 3780, remainder: 1725,
    margin: expect.closeTo(45.63492, 4),
  });
});

it("prices each unit up to the cent needed to meet the margin, including fractional batches of material", () => {
  const target = { by: "margin" as const, value: "30" };
  expect(priceStudy(2055, 20, "189.00", target)).toMatchObject({
    targetMargin: 30, total: 2935.8, unitPrice: "146.79", remainder: expect.closeTo(880.8),
  });
  expect(priceStudy(8.4, 3, "", target)).toMatchObject({ unitPrice: "4.00" });
  expect(priceStudy(3.000001, 3, "", { ...target, value: "0" })).toMatchObject({ unitPrice: "1.01" });
});

it("lets Sales choose a price while costs are pending without showing a made-up margin", () => {
  expect(priceStudy(null, 20, undefined)).toMatchObject({
    unitPrice: "", total: null, targetMargin: null, margin: null, remainder: null,
  });
  expect(priceStudy(null, 20, "", { by: "margin", value: "35" })).toMatchObject({
    unitPrice: "", total: null, margin: null, remainder: null,
  });
  expect(priceStudy(null, 20, "", { by: "unit", value: "140" })).toMatchObject({
    unitPrice: "140.00", total: 2800, margin: null, remainder: null,
  });
  expect(priceStudy(100, 2, "", { by: "unit", value: "40" })).toMatchObject({
    unitPrice: "40.00", total: 80, margin: -25, remainder: -20,
  });
});

it.each(["", "foo", "0", "-1.50", "0.001", "1e4", "1000000000000000"])(
  "keeps an invalid unit price of '%s' out of a quote", value => {
    expect(priceStudy(11.22, 10, "100", { by: "unit", value }).unitPrice).toBe("");
  },
);

it.each(["", "foo", "-1", "100", "100.01", "1e4"])(
  "keeps an invalid target margin of '%s' out of a quote", value => {
    expect(priceStudy(11.22, 10, "100", { by: "margin", value }).unitPrice).toBe("");
  },
);

it("carries exact batch requirements once, including fixed lines, scrap and released child assemblies", () => {
  const line = (component_item_id: string, qty_per: string) => ({ component_item_id, qty_per, unit: "ea" });
  const root: BomRecord = {
    id: "BOM", company: "US01", plant_id: "A", parent_item_id: "UNIT", revision: "A", base_qty: "2",
    lines: [
      { ...line("CLIP", "2"), component_scrap_pct: "10" },
      line("HOUSING", "4"),
      line("CLIP", "1"),
      { ...line("CRATE", "2"), fixed_qty: true },
      { ...line("PLATE", "4"), is_by_product: true },
      { ...line("OLD", "1"), valid_to: "2025-01-01" },
    ],
  };
  const housing = { ...root, parent_item_id: "HOUSING", lines: [line("INSERT", "2")] };
  const plan = buildPlan(root, 3, {
    date: "2026-01-01", itemById: new Map(), stockByPart: new Map(), bomByParent: new Map([["HOUSING", housing]]),
  });
  expect(plan.components).toEqual([
    { part_id: "CLIP", qty_required: "4.8", unit: "ea" },
    { part_id: "HOUSING", qty_required: "6", unit: "ea" },
    { part_id: "CRATE", qty_required: "2", qty_fixed: "2", unit: "ea" },
  ]);
  expect(plan.lines.find(row => row.id === "CLIP")?.requiredQty).toEqual(4.8);
  expect(plan.lines.find(row => row.id === "INSERT")?.requiredQty).toEqual(6);
});

it("uses one fixed total across repeated phantom paths and counts it again in a separate run", () => {
  const side = { component_item_id: "FORMAT", qty_per: "10", unit: "ea", is_phantom: true };
  const root: BomRecord = { id: "PANEL-A", company: "A", plant_id: "MAIN", parent_item_id: "PANEL",
    revision: "A", base_qty: "10", lines: [side, { ...side }] };
  const format = { ...root, id: "FORMAT-B", parent_item_id: "FORMAT", lines: [
    { component_item_id: "MASK", qty_per: "2.0001", unit: "ea", fixed_qty: true },
    { component_item_id: "MASK", qty_per: "10", unit: "ea" },
  ] };
  for (const count of [1, 500]) {
    const plan = buildPlan(root, count, {
      date: "2026-12-15", itemById: new Map(), stockByPart: new Map(), bomByParent: new Map([["FORMAT", format]]),
    });
    expect(plan.components).toEqual([{part_id: "MASK", unit: "ea", qty_fixed: "2.0001", qty_required: String(2 * count + 2.0001)}]);
    const [need] = plan.lines;
    expect(componentUsage(need)).toBe("2 ea each + 2.0001 ea per batch");
    expect(coveredAssemblies({ ...need, usableQty: 12 })).toBe(4);
    expect(coveredAssemblies({ ...need, usableQty: 12.0001 })).toBe(5);
    expect(coveredAssemblies({ ...need, usableQty: 2, qtyPerAssembly: 0 })).toBe(0);
  }
});

it("prices one setup and every machining cycle before rounding the run and applying a minimum margin", () => {
  const time = { setupMinutes: "30", cycleMinutes: "2.5", hourlyRate: "96" };
  const target = { by: "margin", value: "30" } as const;
  const quote = (qty: number) => batchPrice(10 * qty, qty, "12", undefined, target, time);
  expect(quote(1)).toMatchObject({ extra:64, cost:74, unitPrice:"105.72", machine:{ minutes:32.5, charge:52 } });
  expect(quote(12)).toMatchObject({ extra:108, cost:228, unitPrice:"27.15", machine:{ minutes:60, charge:96 } });
  expect(quote(50)).toMatchObject({ extra:260, cost:760, unitPrice:"21.72", machine:{ minutes:155, charge:248 } });
  expect(quote(100000).margin).toBeGreaterThanOrEqual(30);
  expect(machineCost(5, "0", {setupMinutes:"",cycleMinutes:".06",hourlyRate:"1"})).toMatchObject({ charge:.01 });
  expect(machineCost(4, "0", {setupMinutes:"",cycleMinutes:".06",hourlyRate:"1"})).toMatchObject({ charge:0 });
  for (const bad of [{cycleMinutes:"3.1111"}, {hourlyRate:"-2"}, {hourlyRate:"1.234"}, {hourlyRate:""}, {setupMinutes:"x"}]) {
    expect(batchPrice(12, 5, "", undefined, target, { ...time, ...bad })).toMatchObject({ unitPrice:"", extra:null });
  }
  expect(batchPrice(null, 5, "", undefined, target, time)).toMatchObject({ unitPrice:"", extra:68, cost:null });
});
