import { expect, it } from "vitest";
import type { StockMovementDto } from "../../types/domain";
import { traceMaterials } from "./traceMaterials";

const study = {
  materialCost: 80, materialBasis: [
    { id: "core", unit: "ea", quotedQty: 2, unitCost: 40, name: "Core" },
    { id: "board", unit: "ea", quotedQty: 0, unitCost: 30, name: "Board" },
  ],
};
const child = { id: "W2", item_id: "core", plant_id: "A", qty_completed: "2", actual_material_cost: "62" };
const core = { id: "1", order_id: "W1", part_id: "core", plant: "A", sap_code: "261", qty: "-2", unit: "ea",
  total_value: "-62", lot_id: "W2", currency: "USD", reversed: false } as StockMovementDto;
const board = { ...core, id: "2", order_id: "W2", part_id: "board", lot_id: "supplier" };

it("uses the inputs of the exact consumed lot once and keeps unrelated stock out", () => {
  const result = traceMaterials(study, "USD", 62, "W1", "A", [core, board, { ...core, reversed: true },
    { ...core, order_id: "other" }, { ...core, plant: "B" }, { ...core, sap_code: "601" }], [child]);
  expect(result.rows.map(row => row.name)).toEqual(["Board"]);
  expect(result.difference).toEqual({mix: -20, prices: 2});
});

it("keeps the assembly charge if its lot or posted value cannot be traced to the child", () => {
  for (const entry of [{ ...core, lot_id: "old" }, core]) {
    const result = traceMaterials(study, "USD", 62, "W1", "A",
      [entry, entry === core ? { ...board, total_value: "60" } : board], [child]);
    expect(result.rows.map(row => row.name)).toEqual(["Core"]);
    expect(result.difference).toEqual({mix: 0, prices: -18});
  }
});

it("does not assign a variance to missing movements, another currency, a mismatched estimate or a missing rate", () => {
  expect(traceMaterials(study, "USD", 60, "W1", "A", [core]).difference).toBeUndefined();
  expect(traceMaterials(study, "EUR", 62, "W1", "A", [core]).difference).toBeUndefined();
  expect(traceMaterials({ ...study, materialCost: 90 }, "USD", 62, "W1", "A", [core]).difference).toBeUndefined();
  expect(traceMaterials(study, "USD", 62, "W1", "A", [{...core, unit: "g"}]).difference).toBeUndefined();
});
