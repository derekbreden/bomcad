import { beforeAll, expect, it, vi } from "vitest";
import { measureWith, openModel } from "./clearance";

let model: ReturnType<typeof openModel>;
let scene: ArrayBuffer;

beforeAll(async () => {
  const { readFileSync } = await vi.importActual<{ readFileSync: (path: string) => Uint8Array }>("node:fs");
  const read = (path: string) => new Uint8Array(readFileSync(path)).buffer;
  const measure = await measureWith(read("src/areas/engineering/bomcad.wasm"));
  scene = read("../../docs/viewer/pump-mount.mesh");
  model = openModel(scene, measure);
});

it("measures the nearest neighboring surfaces and a real collision on the linked assembly", () => {
  const { names, move } = model.layout;
  expect([names[move.moving], names[move.fixed], move.axis]).toEqual(["bracket", "pump", 0]);
  const report = model.compare({ ...move, distance: 1 });
  expect(report.before.clearance_mm).toBeCloseTo(.2, 3);
  expect(report.before.intersection_volume_mm3).toEqual(0);
  expect(report.after.clearance_mm).toEqual(0);
  expect(report.after.intersection_volume_mm3).toBeCloseTo(563.873, 2);
  expect(report.preview).not.toBe(scene);
});

it("starts every preview from the untouched model and recomputes when the other solid changes", () => {
  const { names, move } = model.layout;
  const separated = model.compare({ ...move, distance: -1 });
  expect(separated.before.clearance_mm).toBeCloseTo(.2, 3);
  expect(separated.after.clearance_mm).toBeCloseTo(1.2, 3);
  const lift = model.compare({ ...move, fixed: names.indexOf("base"), axis: 2, distance: 3 });
  expect(lift.before.clearance_mm).toBeCloseTo(0);
  expect(lift.after.clearance_mm).toBeCloseTo(3);
  expect(() => model.compare({ ...move, fixed: move.moving })).toThrow(/different solids/);
});
