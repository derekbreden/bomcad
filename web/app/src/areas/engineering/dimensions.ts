import type { BomcadViewerBounds } from "../../components/BomcadViewer3D";

export function formatStudioDims(dimsMm: [number, number, number] | null, unit: "in" | "mm"): string {
  if (!dimsMm) return "—";
  if (unit === "mm") {
    return `${dimsMm[0].toFixed(1)} × ${dimsMm[1].toFixed(1)} × ${dimsMm[2].toFixed(1)}`;
  }
  return `${(dimsMm[0] / 25.4).toFixed(2)} × ${(dimsMm[1] / 25.4).toFixed(2)} × ${(dimsMm[2] / 25.4).toFixed(2)}`;
}

export function boundsDimensionsMm(bounds?: BomcadViewerBounds): [number, number, number] | null {
  if (!bounds) return null;
  const dx = Math.abs(bounds.max[0] - bounds.min[0]);
  const dy = Math.abs(bounds.max[1] - bounds.min[1]);
  const dz = Math.abs(bounds.max[2] - bounds.min[2]);
  if (![dx, dy, dz].every(Number.isFinite)) return null;
  if (dx === 0 && dy === 0 && dz === 0) return null;
  return [dx, dy, dz];
}
