import { describe, expect, it } from "vitest";
import { decodeSceneFile, sceneBounds } from "../../../../viewer/scene-file.js";
import { exportMeshToStl, stlFileName, stlSummary } from "./meshToStl";

function buildFlatMesh(solids: { name: string; pos: number[]; idx: number[] }[]): Uint8Array<ArrayBuffer> {
  let blobOffset = 0;
  const descriptors = solids.map(solid => {
    const posOffset = blobOffset;
    blobOffset += solid.pos.length * 4;
    const idxOffset = blobOffset;
    blobOffset += solid.idx.length * 4;
    return {
      name: solid.name,
      pos: [posOffset, solid.pos.length],
      idx: [idxOffset, solid.idx.length],
    };
  });

  const headerBytes = new TextEncoder().encode(JSON.stringify({ v: 3, meshes: descriptors }));
  const total = new ArrayBuffer(4 + headerBytes.length + blobOffset);
  const out = new Uint8Array(total);
  const view = new DataView(total);
  view.setUint32(0, headerBytes.length, true);
  out.set(headerBytes, 4);

  let write = 4 + headerBytes.length;
  for (const solid of solids) {
    for (const coord of solid.pos) {
      view.setFloat32(write, coord, true);
      write += 4;
    }
    for (const index of solid.idx) {
      view.setUint32(write, index, true);
      write += 4;
    }
  }
  return out;
}

const rightTriangle = {
  name: "Bracket",
  pos: [
    0, 0, 0,
    25.4, 0, 0,
    0, 50.8, 0,
    0, 0, 12.7,
  ],
  idx: [
    0, 1, 2,
    0, 2, 3,
  ],
};

const coverPlate = {
  name: "Cover",
  pos: [
    0, 0, 20,
    10, 0, 20,
    10, 10, 20,
    0, 10, 20,
  ],
  idx: [
    0, 1, 2,
    0, 2, 3,
  ],
};

describe("meshToStl", () => {
  it("writes a valid binary STL header, triangle count, normals and millimetre coordinates", () => {
    const mesh = buildFlatMesh([rightTriangle]);
    const result = exportMeshToStl(mesh, { unit: "mm", name: "Motor bracket.step.mesh" });

    expect(result.triangleCount).toBe(2);
    expect(result.solidCount).toBe(1);
    expect(result.bytes.byteLength).toBe(84 + 2 * 50);

    const header = new TextDecoder("ascii").decode(result.bytes.subarray(0, 80)).replace(/\0+$/, "");
    expect(header).toBe("Bomcad binary STL (mm)");
    expect(header.toLowerCase().startsWith("solid ")).toBe(false);

    const view = new DataView(result.bytes.buffer, result.bytes.byteOffset, result.bytes.byteLength);
    expect(view.getUint32(80, true)).toBe(2);

    // First triangle lies in XY plane (0,0,0) -> (25.4,0,0) -> (0,50.8,0), normal +Z.
    expect(view.getFloat32(84, true)).toBeCloseTo(0, 5);
    expect(view.getFloat32(88, true)).toBeCloseTo(0, 5);
    expect(view.getFloat32(92, true)).toBeCloseTo(1, 5);
    expect(view.getFloat32(96, true)).toBeCloseTo(0, 5);
    expect(view.getFloat32(108, true)).toBeCloseTo(25.4, 4);
    expect(view.getFloat32(124, true)).toBeCloseTo(50.8, 4);
    expect(view.getUint16(132, true)).toBe(0);
  });

  it("scales coordinates accurately when exporting inches and round-trips through decodeSceneFile", () => {
    const mesh = buildFlatMesh([rightTriangle]);
    const result = exportMeshToStl(mesh, { unit: "in", name: "Motor bracket.step.mesh" });

    expect(result.bounds?.[0]).toBeCloseTo(1, 4);
    expect(result.bounds?.[1]).toBeCloseTo(2, 4);
    expect(result.bounds?.[2]).toBeCloseTo(0.5, 4);

    const decoded = decodeSceneFile(result.bytes, { name: "Motor bracket (in).stl", inputUnit: "in" });
    expect(decoded.solids).toHaveLength(1);
    expect(decoded.solids[0].indices.length / 3).toBe(2);
    const bounds = sceneBounds(decoded.solids);
    expect(bounds.max[0] - bounds.min[0]).toBeCloseTo(25.4, 3);
    expect(bounds.max[1] - bounds.min[1]).toBeCloseTo(50.8, 3);
    expect(bounds.max[2] - bounds.min[2]).toBeCloseTo(12.7, 3);
  });

  it("supports exporting either the whole assembly or a single selected solid", () => {
    const mesh = buildFlatMesh([rightTriangle, coverPlate]);

    const wholeSummary = stlSummary(mesh, { name: "Assembly.step.mesh" });
    expect(wholeSummary.triangleCount).toBe(4);
    expect(wholeSummary.solidNames).toEqual(["Bracket", "Cover"]);

    const wholeStl = exportMeshToStl(mesh, { unit: "mm", name: "Assembly.step.mesh" });
    expect(wholeStl.triangleCount).toBe(4);
    expect(wholeStl.solidCount).toBe(2);
    expect(wholeStl.bytes.byteLength).toBe(84 + 4 * 50);

    const coverSummary = stlSummary(mesh, { name: "Assembly.step.mesh", solidName: "Cover" });
    expect(coverSummary.triangleCount).toBe(2);
    expect(coverSummary.boundsMm).toEqual([10, 10, 0]);

    const coverStl = exportMeshToStl(mesh, { unit: "mm", name: "Assembly.step.mesh", solidName: "Cover" });
    expect(coverStl.triangleCount).toBe(2);
    expect(coverStl.solidCount).toBe(1);
    expect(coverStl.bytes.byteLength).toBe(84 + 2 * 50);
  });

  it("formats clear filenames carrying the chosen unit and optional part name", () => {
    expect(stlFileName("Motor bracket.step", "mm")).toBe("Motor bracket (mm).stl");
    expect(stlFileName("Motor bracket.stp", "in", "Cover")).toBe("Motor bracket - Cover (in).stl");
    expect(stlFileName("Cover.step", "mm", "Cover")).toBe("Cover (mm).stl");
  });
});
