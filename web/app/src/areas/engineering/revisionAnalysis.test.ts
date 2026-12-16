import { beforeAll, describe, expect, it, vi } from "vitest";
import { geometryEngine, type GeometryEngine, type Geometry, type ModelInfo, type Vector } from "./geometryEngine";
import { autoPairs, bodyLabels, checkText, gapText, neighbors, openRevisions, pairSolid } from "./revisionAnalysis";
import { revisionLayers } from "./revisionLayers";

let engine: GeometryEngine;
let bracket: Geometry;
let glb: Geometry;
let carriage: Geometry;

beforeAll(async () => {
  const fs = await vi.importActual<{ readFileSync: (path: string) => Uint8Array }>("node:fs");
  const bytes = (path: string) => new Uint8Array(fs.readFileSync(path)).buffer;
  engine = await geometryEngine(bytes("src/areas/engineering/bomcad.wasm"));
  bracket = { bytes: bytes("../../examples/bracket/bracket.mesh"), format: "mesh" };
  glb = { bytes: bytes("../../examples/bracket/bracket.glb"), format: "glb", unit: "mm" };
  carriage = { bytes: bytes("../../examples/bracket/stl/carriage.stl"), format: "stl", unit: "mm" };
});

function edit(solid: string, update: (p: Vector) => Vector): Geometry {
  const bytes = bracket.bytes.slice(0);
  const start = new DataView(bytes).getUint32(0, true) + 4;
  const header = JSON.parse(new TextDecoder().decode(new Uint8Array(bytes, 4, start - 4)));
  const mesh = header.meshes.find((m: { name: string }) => m.name === solid);
  const xyz = new Float32Array(bytes, start + mesh.pos[0], mesh.pos[1]);
  for (let i = 0; i < xyz.length; i += 3) xyz.set(update([xyz[i], xyz[i + 1], xyz[i + 2]]), i);
  return { ...bracket, bytes };
}

describe("revision comparison in the shipping WebAssembly engine", () => {
  it("retains the world origin, measures a shifted carriage against its neighbor and separates the view layers", () => {
    const changed = edit("carriage", ([x, y, z]) => [x + 14, y, z - 1.5]);
    const views = openRevisions(engine, bracket, changed);
    const result = views.compare();
    const body = result.bodies[0];
    expect(body).toMatchObject({ label: "carriage", change: "moved", moved_by: [14, 0, -1.5] });
    expect(body.moved_mm).toBeCloseTo(Math.hypot(14, 1.5));
    expect(result.bodies.filter(b => b.change === "same")).toHaveLength(9);
    const candidates = neighbors(result, body);
    expect(candidates.filter(pair => pair.possibleContact).map(pair => pair.label)).toEqual(["base_plate", "motor"]);
    const [plate] = candidates;
    expect(plate.label).toBe("base_plate");
    const fit = views.measure(body.name, plate.name);
    expect(fit.earlier?.clearance_mm).toBeCloseTo(1);
    expect(fit.later?.intersection_volume_mm3).toBeCloseTo(150);
    expect(fit.later?.clearance_mm).toBe(0);
    const reverse = openRevisions(engine, changed, bracket).compare();
    expect(neighbors(reverse, reverse.bodies[0])[0].label).toBe("base_plate");
    expect(revisionLayers(result, "Earlier", [body.name]).map(l => l.name)).toEqual(["was:" + body.name]);
    expect(revisionLayers(result, "Later", [body.name]).map(l => l.name)).toEqual([body.name]);
    expect(revisionLayers(result, "Overlay", [body.name, plate.name])).toHaveLength(3);
  });

  it("measures material added to a cover even when vertices and triangle counts agree", () => {
    const thick = edit("cover", ([x, y, z]) => [x, y, z > 59 ? z + 0.75 : z]);
    const result = openRevisions(engine, bracket, thick).compare();
    const part = result.bodies[0];
    expect(part).toMatchObject({ label: "cover", change: "changed", moved_by: null });
    expect(part.added_mm3).toBeCloseTo(50 * 70 * .75);
    expect(part.moved_mm).toBeCloseTo(.75);
    expect(revisionLayers(result, "Overlay", [part.name]).map(l => l.name)).toContain("tinted:" + part.name);
  });

  it("distinguishes same file bytes at different scales and requires explicit STL units", () => {
    expect(() => engine.open({ ...carriage, unit: undefined })).toThrow(/units/);
    const result = openRevisions(engine, carriage, { ...carriage, unit: "in" }).compare();
    expect(result.bodies[0].change).toBe("changed");
    expect(result.earlier.bounds[1][0]).toBeCloseTo(82);
    expect(result.later.bounds[1][0]).toBeCloseTo(82 * 25.4);
    const glbHandle = engine.open(glb);
    const flatHandle = engine.open(bracket);
    expect(engine.info(glbHandle).bounds).toEqual(engine.info(flatHandle).bounds);
    engine.close(glbHandle);
    engine.close(flatHandle);
  });

  it("keeps ambiguous instances separate and rejects duplicate or out-of-range assignments", () => {
    function model(names: string[]): ModelInfo {
      return { digest: "", bounds: [[0, 0, 0], [1, 1, 1]], solids: names.map(name => ({ name, bounds: [[0, 0, 0], [1, 1, 1]] })) };
    }
    const earlier = model(["bolt", "bolt/2", "part", "rib", "mesh-1", "A", "A"]);
    const later = model(["bolt", "new name", "rib", "mesh-1", "A"]);
    expect(autoPairs(earlier, later)).toEqual([[3, 2]]);
    expect(bodyLabels(earlier).slice(-2)).toEqual(["A · #6", "A · #7"]);
    expect(bodyLabels(model(["", ""]))).toEqual(["Unnamed · #1", "Unnamed · #2"]);
    expect(pairSolid([[1, 1], [3, 2]], 1, 0)).toEqual([[3, 2], [1, 0]]);
    const compare = openRevisions(engine, bracket, bracket).compare;
    const result = compare([]);
    expect(result.bodies.filter(body => body.change === "added")).toHaveLength(10);
    expect(result.bodies.filter(body => body.change === "removed")).toHaveLength(10);
    expect(() => compare([[2, 2], [3, 2]])).toThrow(/partner/);
    expect(() => compare([[2, 12]])).toThrow(/missing/);
    expect(compare().bodies.every(body => body.change === "same")).toBe(true);
  });

  it("does not infer contact or no interference from an open mesh", () => {
    expect(checkText({ part: "A", neighbor: "B", earlier: {
      clearance_mm: 5, surface_distance_mm: 5, intersection_volume_mm3: 0,
    } })).toContain("renamed or removed");
    expect(gapText({ clearance_mm: null, surface_distance_mm: 0, intersection_volume_mm3: null })).toBe("0 mm between surfaces");
  });
});
