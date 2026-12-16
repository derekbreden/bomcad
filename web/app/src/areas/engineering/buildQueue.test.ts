import { describe, expect, it } from "vitest";
import example from "../../data/sunpulse.json";
import type { QueueSource } from "./allocateBuilds";
import { planQueue } from "./allocateBuilds";

const boards = "SP-PCBA-01";
const core = "SP-CORE-01";
const unit = "SP-UNIT-01";
const job = (part: string, quantity: number, name: string) => ({ bomId: "BOM-" + part, name, quantity });

function factory() {
  return structuredClone({
    company: "SP01", plant: "SP-US01", date: "2026-12-15",
    items: example.items.items.map(i => i.data),
    boms: example.boms.items.map(b => b.data),
    stock: example.stock.parts,
  }) as unknown as QueueSource;
}

describe("sharing parts across proposed builds", () => {
  it("shares only three uncommitted boards across finished units and spare cores", () => {
    const source = factory();
    const requests = [job(unit, 3, "Main order"), job(core, 2, "Repairs")];
    const initial = planQueue(source, requests, {}, true);
    expect(initial.rows.map(r => r.ready)).toEqual([3, 0]);
    expect(initial.shortages).toMatchObject([{ item: { id: boards }, short: 2, estimate: 5700 }]);
    const rush = planQueue(source, [...requests].reverse(), {}, true);
    expect(rush.rows.map(r => r.ready)).toEqual([2, 1]);
    expect(rush.usage.find(p => p.item.id === boards)).toMatchObject({ taken: 3, free: 3 });
    expect(rush.rows[1].used.find(p => p.item.id === core)?.make).toBe(1);
    expect(planQueue(source, requests, { [boards]: 2 }, true).rows.map(r => r.ready)).toEqual([3, 2]);
    expect(source).toEqual(factory());
  });

  it("lets a smaller complete job use the stock a larger job would strand", () => {
    const requests = [job(unit, 5, "Backlog"), job(core, 2, "Repairs")];
    const result = planQueue(factory(), requests, {}, false);
    expect(result.rows.map(r => r.ready)).toEqual([0, 2]);
    expect(result.shortages).toMatchObject([{ short: 4, orders: ["Backlog", "Repairs"] }]);
    expect(planQueue(factory(), requests, {}, true).rows.map(r => r.ready)).toEqual([3, 0]);
  });

  it("spends subassemblies before expanding them, then rounds a shared shortage only once", () => {
    const source = factory();
    const part = source.items.find(i => i.id === boards)!;
    const policy = part.plant_mrp?.[source.plant];
    part.plant_mrp = { [source.plant]: { ...policy, min_lot_size: "3", rounding_value: "4" } } as typeof part.plant_mrp;
    const requests = [job(unit, 5, "North"), job(unit, 3, "South")];
    const result = planQueue(source, requests, { [core]: 1 }, true);
    expect(result.rows.map(r => r.ready)).toEqual([4, 0]);
    expect(result.shortages).toMatchObject([{ short: 4, order: 4, estimate: 11400 }]);
    expect(result.usage.find(p => p.item.id === core)?.taken).toBe(1);
  });

  it("charges a fixed component per started batch and ignores a delivery until explicitly tried", () => {
    const source = factory();
    const line = source.boms.find(b => b.parent_item_id === core)!.lines.find(l => l.component_item_id === boards)!;
    line.fixed_qty = true;
    line.qty_per = "2";
    source.stock.find(p => p.part_id === boards)!.by_plant[0].open_po_qty = "12";
    const requests = [job(core, 5, "A"), job(core, 5, "B")];
    const result = planQueue(source, requests, {}, true);
    expect(result.rows.map(r => r.ready)).toEqual([5, 0]);
    expect(result.shortages).toMatchObject([{ short: 1 }]);
    expect(planQueue(source, requests, { [boards]: 1 }, true).shortages).toEqual([]);
  });

  it("rejects another plant, an invalid receipt, a blank quantity and a cyclic assembly", () => {
    const source = factory();
    const requests = [job(unit, 3, "Rush")];
    expect(() => planQueue({ ...source, plant: "P200" }, requests, {}, true)).toThrow(/effective/);
    expect(() => planQueue(source, requests, { [boards]: -1 }, true)).toThrow(/receipt/);
    expect(() => planQueue(source, [job(core, 0, "New")], {}, true)).toThrow(/units/);
    source.boms.find(b => b.parent_item_id === core)!.lines[0].component_item_id = unit;
    expect(() => planQueue(source, requests, {}, true)).toThrow(/loop/);
  });
});
