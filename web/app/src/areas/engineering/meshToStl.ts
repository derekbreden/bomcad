import { decodeSceneFile, sceneBounds, type DecodeSceneOptions, type Solid } from "../../../../viewer/scene-file.js";

export type StlUnit = "mm" | "in";

export interface StlSummary {
  triangleCount: number;
  solidNames: string[];
  boundsMm: [number, number, number] | null;
}

export interface StlExportResult {
  bytes: Uint8Array<ArrayBuffer>;
  triangleCount: number;
  bounds: [number, number, number] | null;
  unit: StlUnit;
  solidCount: number;
}

const MM_PER_INCH = 25.4;

function selectSolids(solids: Solid[], solidName?: string | null): Solid[] {
  if (!solidName) return solids;
  const matched = solids.filter(solid => solid.name === solidName);
  return matched.length > 0 ? matched : solids;
}

function measureBoundsMm(solids: Solid[]): [number, number, number] | null {
  if (solids.length === 0) return null;
  const { min, max } = sceneBounds(solids);
  const dx = Math.abs(max[0] - min[0]);
  const dy = Math.abs(max[1] - min[1]);
  const dz = Math.abs(max[2] - min[2]);
  if (![dx, dy, dz].every(Number.isFinite)) return null;
  return [dx, dy, dz];
}

function countTriangles(solids: Solid[]): number {
  let total = 0;
  for (const solid of solids) {
    total += Math.floor(solid.indices.length / 3);
  }
  return total;
}

/** Reads triangle count, solid names and millimetre extents for a decoded scene file. */
export function stlSummary(
  bytes: Uint8Array | ArrayBuffer,
  options?: DecodeSceneOptions & { solidName?: string | null },
): StlSummary {
  const scene = decodeSceneFile(bytes, options);
  const chosen = selectSolids(scene.solids, options?.solidName);
  return {
    triangleCount: countTriangles(chosen),
    solidNames: scene.solids.map(solid => solid.name),
    boundsMm: measureBoundsMm(chosen),
  };
}

/** Writes a binary STL directly from loaded scene geometry in millimetres or inches. */
export function exportMeshToStl(
  bytes: Uint8Array | ArrayBuffer,
  options: DecodeSceneOptions & { unit: StlUnit; solidName?: string | null },
): StlExportResult {
  const scene = decodeSceneFile(bytes, options);
  const chosen = selectSolids(scene.solids, options.solidName);
  const triangleCount = countTriangles(chosen);
  if (triangleCount === 0) {
    throw new Error("This model has no triangles to export.");
  }

  const scale = options.unit === "in" ? 1 / MM_PER_INCH : 1;
  const buffer = new ArrayBuffer(84 + triangleCount * 50);
  const out = new Uint8Array(buffer);
  const view = new DataView(buffer);

  const headerText = `Bomcad binary STL (${options.unit})`;
  const encoded = new TextEncoder().encode(headerText);
  out.set(encoded.subarray(0, 80), 0);
  view.setUint32(80, triangleCount, true);

  let offset = 84;
  for (const solid of chosen) {
    const pos = solid.positions;
    const idx = solid.indices;
    const limit = Math.floor(idx.length / 3) * 3;
    for (let i = 0; i < limit; i += 3) {
      const a = idx[i] * 3;
      const b = idx[i + 1] * 3;
      const c = idx[i + 2] * 3;

      const ax = pos[a] * scale;
      const ay = pos[a + 1] * scale;
      const az = pos[a + 2] * scale;
      const bx = pos[b] * scale;
      const by = pos[b + 1] * scale;
      const bz = pos[b + 2] * scale;
      const cx = pos[c] * scale;
      const cy = pos[c + 1] * scale;
      const cz = pos[c + 2] * scale;

      const ux = bx - ax;
      const uy = by - ay;
      const uz = bz - az;
      const vx = cx - ax;
      const vy = cy - ay;
      const vz = cz - az;
      let nx = uy * vz - uz * vy;
      let ny = uz * vx - ux * vz;
      let nz = ux * vy - uy * vx;
      const length = Math.hypot(nx, ny, nz);
      if (length > 0) {
        nx /= length;
        ny /= length;
        nz /= length;
      } else {
        nx = 0;
        ny = 0;
        nz = 0;
      }

      view.setFloat32(offset, nx, true);
      view.setFloat32(offset + 4, ny, true);
      view.setFloat32(offset + 8, nz, true);
      view.setFloat32(offset + 12, ax, true);
      view.setFloat32(offset + 16, ay, true);
      view.setFloat32(offset + 20, az, true);
      view.setFloat32(offset + 24, bx, true);
      view.setFloat32(offset + 28, by, true);
      view.setFloat32(offset + 32, bz, true);
      view.setFloat32(offset + 36, cx, true);
      view.setFloat32(offset + 40, cy, true);
      view.setFloat32(offset + 44, cz, true);
      view.setUint16(offset + 48, 0, true);
      offset += 50;
    }
  }

  const boundsMm = measureBoundsMm(chosen);
  const bounds: [number, number, number] | null = boundsMm
    ? [boundsMm[0] * scale, boundsMm[1] * scale, boundsMm[2] * scale]
    : null;

  return {
    bytes: out,
    triangleCount,
    bounds,
    unit: options.unit,
    solidCount: chosen.length,
  };
}

/** Builds a clean download filename carrying the part stem, optional solid name and unit. */
export function stlFileName(sourceName: string, unit: StlUnit, solidName?: string | null): string {
  const stem = sourceName
    .replace(/\.(?:step|stp|mesh|glb|stl)$/i, "")
    .replace(/[^\p{L}\p{N} ._+-]+/gu, "-")
    .trim() || "model";
  const part = solidName
    ? solidName.replace(/[^\p{L}\p{N} ._+-]+/gu, "-").trim()
    : "";
  const base = part && part.toLowerCase() !== stem.toLowerCase() ? `${stem} - ${part}` : stem;
  return `${base} (${unit}).stl`;
}
