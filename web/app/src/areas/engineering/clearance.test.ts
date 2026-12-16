import { beforeAll, expect, it, vi } from "vitest";
import { recordModel } from "./layoutRecord";
import { measureWith, openModel } from "./clearance";
import { board, firstCore, housing, secondCore } from "./monitorLayout";
import sunpulse from "../../data/sunpulse.json";

let model: ReturnType<typeof openModel>;
let scene: ArrayBuffer;
let monitor: ArrayBuffer;
let measure: Awaited<ReturnType<typeof measureWith>>;

beforeAll(async () => {
  const { readFileSync } = await vi.importActual<{ readFileSync: (path: string) => Uint8Array }>("node:fs");
  const read = (path: string) => new Uint8Array(readFileSync(path)).buffer;
  measure = await measureWith(read("src/areas/engineering/bomcad.wasm"));
  scene = read("../../examples/pump-mount/cad/pump-mount.mesh");
  monitor = read("../../examples/ranch-monitor/cad/ranch-monitor.mesh");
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

it("links the sample parts to the actual model and measures the mainboard inside the housing", async () => {
  const [file] = sunpulse.files.files;
  const { webcrypto } = await vi.importActual<{ webcrypto: Crypto }>("node:crypto");
  const digest = new Uint8Array(await webcrypto.subtle.digest("SHA-256", monitor));
  expect(file.sha256).toBe(Array.from(digest, byte => byte.toString(16).padStart(2, "0")).join(""));
  expect(file.size_bytes).toBe(monitor.byteLength);
  const monitorParts = sunpulse.items.items.filter(({ data }) => data.cad_file === file.file_id);
  expect(new Set(monitorParts.map(({ code }) => code))).toEqual(new Set([
    "SP-UNIT-01", "SP-CORE-01", "SP-CLAMP-01", "SP-PCBA-01", "SP-ENC-01",
  ]));
  for (const { code, data } of monitorParts) {
    expect(data.cad_digest).toBe(file.sha256);
    expect(data.cad_part_id).toBe(code);
  }
  const { layout, compare } = openModel(monitor, measure);
  expect(layout.names).toHaveLength(15);
  expect(layout.names[layout.move.moving]).toBe(board);
  expect(layout.names[layout.move.fixed]).toBe(housing);
  expect(compare(layout.move).after.clearance_mm).toBeCloseTo(5);
});

it("keeps one clamp and measures the gap, contact and overlap between two complete cores", () => {
  const original = new Uint8Array(monitor.slice(0));
  const { layout: { names, move }, compare } = openModel(monitor, measure, true);
  expect(names).toHaveLength(29);
  expect(names[move.moving]).toBe(secondCore + housing);
  expect(names[move.fixed]).toBe(firstCore + housing);
  const atSeats = compare(move);
  expect(atSeats.after.clearance_mm).toBeCloseTo(4);
  expect(atSeats.after.intersection_volume_mm3).toBe(0);
  const contact = compare({ ...move, distance: -4 });
  expect(contact.after.clearance_mm).toBe(0);
  expect(contact.after.intersection_volume_mm3).toBe(0);
  const overlap = compare({ ...move, distance: -6 });
  expect(overlap.after.intersection_volume_mm3).toBeGreaterThan(0);
  const apart = compare({ ...move, distance: 10 });
  expect(apart.after.clearance_mm).toBeCloseTo(14);
  const saved = openModel(apart.preview, measure);
  for (const prefix of [firstCore, secondCore]) {
    const internal = saved.compare({
      ...move, moving: names.indexOf(prefix + board), fixed: names.indexOf(prefix + housing),
    });
    expect(internal.after.clearance_mm).toBeCloseTo(5);
  }
  expect(compare(move).after).toEqual(atSeats.after);
  expect(new Uint8Array(monitor).every((byte, i) => byte === original[i])).toBe(true);
  expect(() => compare({ ...move, distance: -80 })).toThrow(/spacing/);
  expect(() => openModel(scene, measure, true)).toThrow(/Sunpulse/);
});

it("reproduces the exact approved pair, checking the source, result and measured geometry", async () => {
  const measured = await recordModel(monitor, measure, "FILE-1", true);
  const { record } = await measured.read({ ...measured.layout.move, distance: 1.25 });
  const restored = await recordModel(monitor.slice(0), measure, "FILE-1", true);
  expect((await restored.reproduce(record)).after.clearance_mm).toBeCloseTo(5.25);
  await expect(restored.reproduce({ ...record, sourceDigest: "stale" })).rejects.toThrow(/source model/);
  await expect(restored.reproduce({ ...record, resultDigest: "wrong" })).rejects.toThrow(/reproduce/);
  await expect(restored.reproduce({ ...record, gap: { ...record.gap, clearance_mm: 9 } })).rejects.toThrow(/reproduce/);
  await expect(restored.reproduce({ ...record, move: { ...record.move, distance: -4 } })).rejects.toThrow(/reproduce/);
});

it("reproduces a custom offset on a user's assembly without assuming the monitor layout", async () => {
  const measured = await recordModel(scene, measure, "MY-ASSEMBLY", false);
  const { record } = await measured.read({ ...measured.layout.move, distance: -1 });
  expect((await measured.reproduce(record)).after.clearance_mm).toBeCloseTo(1.2);
  const differentFile = await recordModel(scene, measure, "OTHER", false);
  await expect(differentFile.reproduce(record)).rejects.toThrow(/reproduce/);
});
