import { declareKind } from "../../kept/work";
import type { Gap } from "./clearance";
import { dimensionLabels, type ModelSize } from "./dimensions";
import type { LayoutRecord } from "./layoutRecord";

/**
 * A model someone opened in the STEP viewer and the move they checked in it. The record names
 * the model by its SHA-256 and doesn't carry it: the device keeps the model beside the record,
 * and anyone else opens their own copy, which the fingerprint confirms is the same one.
 */
export interface FitCheck {
  model: { name: string; size: number; digest: string };
  size?: ModelSize;
  /** The solid moved, the one checked against, the move, and the clearance after it. */
  layout?: LayoutRecord;
  /** The clearance before the move. */
  before?: Gap;
}

export const axes = ["X", "Y", "Z"];

const finite = (value: unknown): value is number => typeof value === "number" && Number.isFinite(value);
const reading = (value: unknown): value is number | null => value === null || finite(value);

function readGap(value: unknown): Gap | undefined {
  const gap = value as Gap | null;
  return gap && reading(gap.clearance_mm) && reading(gap.intersection_volume_mm3) && finite(gap.surface_distance_mm)
    ? { clearance_mm: gap.clearance_mm, intersection_volume_mm3: gap.intersection_volume_mm3, surface_distance_mm: gap.surface_distance_mm }
    : undefined;
}

function readLayout(value: unknown): LayoutRecord | undefined {
  const layout = value as LayoutRecord | null;
  const move = layout?.move;
  const gap = readGap(layout?.gap);
  if (!layout || !move || !gap || typeof layout.moving !== "string" || typeof layout.fixed !== "string"
    || typeof layout.sourceDigest !== "string" || typeof layout.resultDigest !== "string" || typeof layout.pair !== "boolean"
    || ![move.moving, move.fixed, move.axis, move.distance].every(finite) || !axes[move.axis]) return;
  return {
    fileId: typeof layout.fileId === "string" ? layout.fileId : "", sourceDigest: layout.sourceDigest,
    resultDigest: layout.resultDigest, pair: layout.pair, moving: layout.moving, fixed: layout.fixed,
    move: { moving: move.moving, fixed: move.fixed, axis: move.axis, distance: move.distance }, gap,
  };
}

function readFitCheck(value: unknown): FitCheck | undefined {
  const check = value as Partial<FitCheck> | null;
  const model = check?.model;
  if (!model || typeof model.name !== "string" || model.name.length > 260 || !finite(model.size) || model.size < 0
    || typeof model.digest !== "string" || !/^(?:[0-9a-f]{64})?$/.test(model.digest)) return;
  const layout = check.layout === undefined ? undefined : readLayout(check.layout);
  const before = check.before === undefined ? undefined : readGap(check.before);
  const size = check.size;
  const dimension = size?.dimension;
  if (dimension !== undefined && (!dimension || typeof dimension.kind !== "string" || !Object.hasOwn(dimensionLabels, dimension.kind)
    || typeof dimension.solid !== "string" || !dimension.solid || !finite(dimension.mm) || dimension.mm <= 0
    || !Array.isArray(dimension.points) || dimension.points.length !== 2
    || !dimension.points.every(p => Array.isArray(p) && p.length === 3 && p.every(finite)))) return;
  if (dimension) {
    const [a, b] = dimension.points;
    const length = Math.hypot(a[0] - b[0], a[1] - b[1], a[2] - b[2]);
    if (!length || Math.abs(length - dimension.mm) > 0.001) return;
  }
  if (size !== undefined && (!size || !(size.unit === "in" || size.unit === "mm")
    || !(size.solid === null || (typeof size.solid === "string" && size.solid.length))
    || typeof size.isolated !== "boolean" || (size.isolated && !size.solid)
    || !Array.isArray(size.mm) || size.mm.length !== 3 || !size.mm.every(n => finite(n) && n >= 0))) return;
  if ((check.layout !== undefined && !layout) || (check.before !== undefined && !before)) return;
  return { model: { name: model.name, size: model.size, digest: model.digest },
    ...(size && { size: { unit: size.unit, solid: size.solid, isolated: size.isolated, mm: size.mm,
      ...(dimension && { dimension: { kind: dimension.kind, solid: dimension.solid, points: dimension.points, mm: dimension.mm } }) } }),
    ...(layout && { layout }), ...(before && { before }) };
}

export const fitChecks = declareKind<FitCheck>({
  name: "fit-check", noun: "fit check", prefix: "FIT", page: "step-viewer/", arena: "cad",
  title: check => check.layout ? `${check.layout.moving} against ${check.layout.fixed}`
    : check.size?.solid || check.model.name.replace(/\.(?:step|stp)$/i, "") || "Fit check",
  fields: readFitCheck, problem: () => "", revised: check => check,
});

/** The move as a person reads it: the solid, the axis and the distance. */
export const moveText = (layout: LayoutRecord) =>
  `${layout.moving} ${axes[layout.move.axis]} ${layout.move.distance > 0 ? "+" : ""}${layout.move.distance} mm`;
