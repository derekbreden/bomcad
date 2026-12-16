import type { Gap } from "./clearance";
import { type Bounds, type Geometry, type GeometryEngine, type ModelInfo, type Pair, type Vector } from "./geometryEngine";

export type RevisionChange = "same" | "remeshed" | "moved" | "changed" | "added" | "removed";
interface Measurement {
  name: string;
  change: RevisionChange;
  moved_mm?: number | null;
  mesh_mm?: number | null;
  moved_by?: Vector | null;
  added_mm3?: number | null;
  removed_mm3?: number | null;
  precision_mm3?: number | null;
  closed?: boolean;
  large?: boolean;
}

export interface Body extends Measurement {
  a?: number;
  b?: number;
  label: string;
}

export interface Review {
  earlier: ModelInfo;
  later: ModelInfo;
  pairs: Pair[];
  bodies: Body[];
  preview: ArrayBuffer;
  layers: string[];
  floor: number;
}

export interface Fit {
  part: string;
  neighbor: string;
  earlier?: Gap;
  later?: Gap;
}

export type ReviewRequest =
  | { open: [Geometry, Geometry] }
  | { pairs: Pair[] }
  | { part: string; neighbor: string };

export type ReviewReply =
  | { review: Review }
  | { fit: Fit }
  | { error: string; measuring: boolean };

export function autoPairs(earlier: ModelInfo, later: ModelInfo): Pair[] {
  if (earlier.solids.length === 1 && later.solids.length === 1) return [[0, 0]];
  // The STEP importer numbers duplicate assembly instances as e.g. Fastener, Fastener/2.
  const names = (model: ModelInfo) => {
    const unique = new Map<string, number | null>();
    model.solids.forEach(({ name }, index) => {
      const base = name.replace(/\/\d+$/, "");
      if (unique.has(base) || base !== name || /^(?:(?:solid|mesh|shape|unnamed|part)[-_ ]*)?\d*$/i.test(base)) {
        unique.set(base, null);
      } else unique.set(name, index);
    });
    return unique;
  };
  const left = names(earlier), right = names(later);
  const pairs: Pair[] = [];
  for (const [name, a] of left) {
    const b = right.get(name);
    if (a != null && b != null) pairs.push([a, b]);
  }
  return pairs;
}

export function pairSolid(previous: Pair[], earlier: number, later: number): Pair[] {
  const pairs = previous.filter(([a, b]) => a !== earlier && b !== later);
  if (earlier >= 0 && later >= 0) pairs.push([earlier, later]);
  return pairs;
}

export function bodyLabels({ solids }: ModelInfo) {
  const names = solids.map(({ name }) => {
    if (name === "stl" && solids.length === 1) return "STL body";
    return name.trim() || "Unnamed";
  });
  const counts = new Map<string, number>();
  for (const name of names) counts.set(name, (counts.get(name) ?? 0) + 1);
  return names.map((name, i) => counts.get(name) === 1 ? name : name + " · #" + (i + 1));
}

const priority: Record<RevisionChange, number> = { moved: 0, changed: 1, added: 2, removed: 3, remeshed: 4, same: 5 };

export function openRevisions(engine: GeometryEngine, a: Geometry, b: Geometry) {
  const left = engine.open(a), right = engine.open(b);
  const earlier = engine.info(left), later = engine.info(right);
  if (a.format === "stl" && a.label) earlier.solids[0].name = a.label;
  if (b.format === "stl" && b.label) later.solids[0].name = b.label;
  const beforeLabels = bodyLabels(earlier), afterLabels = bodyLabels(later);
  let current = new Map<string, Body>();
  function compare(pairs = autoPairs(earlier, later)): Review {
    const preview = engine.compare(left, right, pairs);
    const size = new DataView(preview).getUint32(0, true);
    const header: { meshes: { name: string }[]; comparison: { solids: Measurement[] }; floor_mm: number } =
      JSON.parse(new TextDecoder().decode(new Uint8Array(preview, 4, size)));
    const changes = new Map(header.comparison.solids.map(item => [item.name, item]));
    const pairedA = new Set(pairs.map(([a]) => a));
    const pairedB = new Map(pairs.map(([a, b]) => [b, a]));
    const bodies: Body[] = [];
    function add(name: string, a?: number, b?: number) {
      const before = a == null ? "" : beforeLabels[a];
      const after = b == null ? "" : afterLabels[b];
      const label = before && after && before !== after ? before + " → " + after : after || before;
      bodies.push({ ...(changes.get(name) ?? { name, change: "same" }), a, b, label });
    }
    later.solids.forEach((_, index) => add("b" + index, pairedB.get(index), index));
    earlier.solids.forEach((_, index) => { if (!pairedA.has(index)) add("a" + index, index); });
    bodies.sort((a, b) => priority[a.change] - priority[b.change] || (b.moved_mm ?? 0) - (a.moved_mm ?? 0));
    current = new Map(bodies.map(body => [body.name, body]));
    return { earlier, later, pairs, bodies, preview, floor: header.floor_mm, layers: header.meshes.map(m => m.name) };
  }
  function measure(part: string, neighbor: string): Fit {
    const selected = current.get(part), other = current.get(neighbor);
    if (!selected || !other || selected === other) throw Error("Choose two different solids.");
    return {
      part, neighbor,
      earlier: selected.a != null && other.a != null ? engine.gap(left, selected.a, other.a) : undefined,
      later: selected.b != null && other.b != null ? engine.gap(right, selected.b, other.b) : undefined,
    };
  }
  return { compare, measure };
}

function boxDistance([min, max]: Bounds, [lo, hi]: Bounds) {
  return Math.hypot(...min.map((value, i) => Math.max(0, value - hi[i], lo[i] - max[i])));
}

// Sort by the smaller separation, then the larger, so a swapped pair has the same first check.
// Overlapping boxes are candidates only. All measurements use the exported surfaces.
export function neighbors({ bodies, earlier, later }: Review, body: Body) {
  const nearest = bodies.flatMap(candidate => {
    if (candidate === body) return [];
    const before = candidate.a != null && body.a != null
      ? boxDistance(earlier.solids[candidate.a].bounds, earlier.solids[body.a].bounds) : undefined;
    const after = candidate.b != null && body.b != null
      ? boxDistance(later.solids[candidate.b].bounds, later.solids[body.b].bounds) : undefined;
    if (before == null && after == null) return [];
    const gap = Math.min(before ?? Infinity, after ?? Infinity);
    const far = Math.max(before ?? Infinity, after ?? Infinity);
    return [{ candidate, gap, far }];
  });
  nearest.sort((a, b) => a.gap - b.gap || a.far - b.far);
  return nearest.map(({ candidate, gap }) => ({ ...candidate, possibleContact: gap === 0 }));
}

export function length(mm: number, signed = false) {
  return (mm < 0 ? "−" : signed && mm > 0 ? "+" : "") +
    (Math.abs(mm) > 0 && Math.abs(mm) < 0.001 ? "<0.001" : String(Number(Math.abs(mm).toFixed(3)))) + " mm";
}

export function vector(by: Vector) {
  return by.map((d, i) => Math.abs(d) < .0005 ? "" : "XYZ"[i] + " " + length(d, true)).filter(Boolean).join(" · ");
}

export function volume(mm3: number) {
  return mm3 < .1 ? "<0.1 mm³" : mm3.toLocaleString("en-US", { maximumFractionDigits: 1 }) + " mm³";
}

export function gapText(gap?: Gap) {
  if (!gap) return "No pair";
  if (gap.intersection_volume_mm3 != null && gap.intersection_volume_mm3 > 0)
    return volume(gap.intersection_volume_mm3) + " overlap";
  if (gap.clearance_mm == null || gap.intersection_volume_mm3 == null)
    return length(gap.surface_distance_mm) + " between surfaces";
  return gap.clearance_mm === 0 ? "Contact" : length(gap.clearance_mm) + " gap";
}

export function checkText({ earlier: a, later: b }: Fit) {
  if (!b) return "Check whether a part was renamed or removed.";
  if ((b.intersection_volume_mm3 ?? 0) > 0) return "Check the overlap before releasing this fit.";
  if (b.clearance_mm == null || b.intersection_volume_mm3 == null)
    return "Check for open surfaces. Solid overlap couldn’t be verified.";
  if (b.clearance_mm === 0) return "Check whether these faces should touch.";
  if (a?.clearance_mm != null && a.clearance_mm - b.clearance_mm >= .001)
    return length(a.clearance_mm - b.clearance_mm) + " less room. Check the minimum clearance.";
  if (a?.clearance_mm != null && b.clearance_mm - a.clearance_mm >= .001)
    return length(b.clearance_mm - a.clearance_mm) + " more room. Check the seating and travel.";
  return "Check this gap against the fit tolerance.";
}
