export interface Bore {
  id: string;
  x: number;
  y: number;
  diameter: number;
}

export interface Plate {
  units: "mm";
  name: string;
  revision: string;
  material: string;
  width: number;
  height: number;
  thickness: number;
  minWall: number;
  holes: Bore[];
  fixture?: {
    pins: Bore[];
    minClearance: number;
  };
}

export const plateKey = (tenant: string, company: string, bom: string) => ["plate", tenant, company, bom] as const;
export type PlateProposal = { plate: Plate; component: string; quantity: number };

export const roundMm = (n: number) => Number(n.toFixed(6));
export function mm(n: number, minimum?: number) {
  const rounded = Number(n.toFixed(2));
  if (minimum != null && n < minimum - eps && rounded >= minimum) return "<" + minimum + " mm";
  if (Math.abs(n) < eps) return "0 mm";
  if (rounded === 0) return n < 0 ? "−0.01 to 0 mm" : "<0.01 mm";
  return (Math.abs(rounded - n) > eps ? "≈" : "") + rounded + " mm";
}

function shortfall(gap: number, target: number) {
  const delta = target - gap;
  const short = delta < 0.000001 ? "less than 0.000001" : String(roundMm(delta));
  return "Needs " + target + " mm. Short by " + (delta < .01 ? short + " mm" : mm(delta)) + ".";
}
export const holeLimit = 48;
const eps = 1e-8;

export function mountPlate(blank = false): Plate {
  const mounting = [[16, 16], [144, 16], [144, 84], [16, 84]].map(([x, y], i) =>
    ({ id: "H" + (i + 1), x, y, diameter: 6.6 }));
  return {
    units: "mm", name: blank ? "New plate" : "Motor mount", revision: "A", material: blank ? "" : "6061-T6",
    width: 160, height: 100, thickness: 8, minWall: 5,
    holes: blank ? [] : [...mounting, { id: "H5", x: 80, y: 50, diameter: 36 }],
    ...(!blank && { fixture: {
      pins: mounting.map((p, i) => ({ ...p, id: "P" + (i + 1), diameter: 6 })),
      minClearance: 0.15,
    } }),
  };
}

export function nextId(points: Bore[], prefix = "H") {
  for (let i = 1; ; i++) if (!points.some(h => h.id.toUpperCase() === prefix + i)) return prefix + i;
}

function object(value: unknown, fields: string[]) {
  if (!value || typeof value !== "object" || Array.isArray(value)) throw Error("Expected a drawing object.");
  const extra = Object.keys(value).find(k => !fields.includes(k));
  if (extra) throw Error("Unsupported drawing field “" + extra.slice(0, 40) + "”. Remove it before opening.");
  return value as Record<string, unknown>;
}

function label(s: unknown, field: string, limit = 60) {
  if (typeof s !== "string" || s.length > limit || s.trim() !== s || /[\u0000-\u001f]/.test(s) || (!s && field !== "material"))
    throw Error("Check the " + field + " on the drawing.");
  return s;
}

function dimension(n: unknown, field: string, minimum = 0.01) {
  if (typeof n !== "number" || !Number.isFinite(n) || n < minimum || n > 10000 || roundMm(n) !== n)
    throw Error("Use " + minimum + " to 10,000 mm and up to six decimals for " + field + ".");
  return n;
}

function positions(value: unknown, kind: string) {
  if (!Array.isArray(value) || value.length > holeLimit) throw Error("Choose up to " + holeLimit + " " + kind + "s.");
  const seen = new Set<string>();
  return value.map((raw, index) => {
    const v = object(raw, ["id", "x", "y", "diameter"]);
    const id = label(v.id, kind + " identifier", 6);
    if (!/^[a-z0-9_-]+$/i.test(id) || seen.has(id.toUpperCase())) throw Error("Give each " + kind + " a unique short ID.");
    seen.add(id.toUpperCase());
    const prefix = kind + " " + (index + 1) + " ";
    return { id, x: dimension(v.x, prefix + "X", -10000), y: dimension(v.y, prefix + "Y", -10000),
      diameter: dimension(v.diameter, prefix + "diameter") };
  });
}

/** A design file can contain an unfinished hole pattern. Cutting and review require all checks. */
export function readPlate(input: unknown): Plate {
  const p = object(input, ["units", "name", "revision", "material", "width", "height", "thickness", "minWall", "holes", "fixture"]);
  if (p.units !== "mm") throw Error("Use millimetres (units = mm) for the design file.");
  const plate: Plate = {
    units: p.units, name: label(p.name, "drawing name"), revision: label(p.revision, "revision", 16),
    material: label(p.material, "material"), width: dimension(p.width, "width"),
    height: dimension(p.height, "height"), thickness: dimension(p.thickness, "thickness"),
    minWall: dimension(p.minWall, "minimum wall", 0), holes: positions(p.holes, "hole"),
  };
  if (p.fixture !== undefined) {
    const f = object(p.fixture, ["pins", "minClearance"]);
    const pins = positions(f.pins, "pin");
    if (!pins.length) throw Error("The mating pattern needs at least one pin.");
    plate.fixture = { pins, minClearance: dimension(f.minClearance, "minimum radial gap", 0) };
  }
  return plate;
}

export function plateIdentity(plate?: Plate) {
  if (!plate) return;
  try { return JSON.stringify(readPlate(plate)); } catch { return null; }
}

export function title(plate: Plate) {
  return plate.name + " · Rev " + plate.revision;
}

export function size(plate: Plate) {
  return plate.width + " × " + plate.height + " × " + plate.thickness + " mm";
}

export function matchesBlank(plate: Plate, name: string) {
  const stock = name.toLowerCase();
  const grade = plate.material.trim().toLowerCase();
  if (!grade || !stock.split(/[^a-z0-9.+-]+/).includes(grade)) return false;
  const sizes = [...stock.matchAll(/(?:^|[^\d.])(\d+(?:\.\d+)?)\s*[x×]\s*(\d+(?:\.\d+)?)\s*[x×]\s*(\d+(?:\.\d+)?)\s*mm\b/g)];
  if (sizes.length !== 1) return false;
  const [w, h, t] = sizes[0].slice(1).map(Number);
  return t === plate.thickness && ((w === plate.width && h === plate.height) || (w === plate.height && h === plate.width));
}

export function drawingName(plate: Plate) {
  return (plate.name + "-" + plate.revision).replace(/[^a-zA-Z0-9_-]+/g, "-");
}

export function wall(h: Bore, plate: Plate) {
  return Math.min(h.x, h.y, plate.width - h.x, plate.height - h.y) - h.diameter / 2;
}

const distance = (a: Bore, b: Bore) => Math.hypot(a.x - b.x, a.y - b.y);
export const between = (a: Bore, b: Bore) => distance(a, b) - (a.diameter + b.diameter) / 2;

export function plateChecks(plate: Plate) {
  const errors: { ids: string[]; message: string }[] = [];
  const problem = (message: string, ...ids: string[]) => errors.push({ ids, message });
  let edge = Infinity, web = Infinity, fit = Infinity;
  const { holes, fixture, minWall } = plate;
  for (const [i, h] of holes.entries()) {
    const value = wall(h, plate);
    edge = Math.min(value, edge);
    if (value <= eps) problem(h.id + " reaches the plate edge.", h.id);
    else if (value < minWall - eps) problem(h.id + " edge clearance. " + shortfall(value, minWall), h.id);
    for (const other of holes.slice(0, i)) {
      const gap = between(h, other);
      web = Math.min(web, gap);
      const pair = other.id + " and " + h.id;
      if (gap <= eps) problem(pair + " touch or overlap.", h.id, other.id);
      else if (gap < minWall - eps) problem(pair + " are too close. " + shortfall(gap, minWall), h.id, other.id);
    }
  }
  const fits = new Map<string, { pin: Bore; gap: number }>();
  for (const pin of fixture?.pins ?? []) {
    const delta = (h: Bore) => (h.diameter - pin.diameter) / 2 - distance(h, pin);
    const bore = holes.reduce<Bore | undefined>((best, h) => !best || delta(h) > delta(best) ? h : best, undefined);
    if (!bore || between(bore, pin) >= -eps) {
      problem(pin.id + " needs a matching hole.");
      continue;
    }
    const gap = delta(bore);
    fit = Math.min(fit, gap);
    const first = fits.get(bore.id);
    if (first) problem(pin.id + " and " + first.pin.id + " need separate holes.", bore.id);
    else fits.set(bore.id, { pin, gap });
    if (gap < -eps) problem(pin.id + " misses " + bore.id + " by " + mm(-gap) + ".", bore.id);
    else if (gap <= eps || gap < fixture!.minClearance - eps) {
      problem(pin.id + " in " + bore.id + " · radial clearance. " +
        (fixture!.minClearance ? shortfall(gap, fixture!.minClearance) : "Allow a positive gap."), bore.id);
    }
  }
  return { edge, web, fit, fits, errors };
}

export function cuttingProblem(input: unknown) {
  try {
    const plate = readPlate(input);
    if (!plate.holes.length) return "Add the first hole.";
    return plateChecks(plate).errors[0]?.message;
  } catch (e) {
    return e instanceof Error ? e.message : "Check the plate dimensions.";
  }
}

export function summarize(plate: Plate) {
  const { edge, web, fit } = plateChecks(plate);
  return [title(plate), size(plate), plate.material, plate.holes.length + (plate.holes.length === 1 ? " hole" : " holes"),
    Number.isFinite(edge) && mm(edge, plate.minWall) + " min edge", Number.isFinite(web) && mm(web, plate.minWall) + " between holes",
    Number.isFinite(fit) && mm(fit, plate.fixture?.minClearance) + " min radial gap"].filter(Boolean).join(" · ");
}

export function revisions(before: Plate, after: Plate): string[] {
  const edits: string[] = [];
  if (size(before) !== size(after)) edits.push(size(before) + " → " + size(after));
  if (before.material !== after.material) edits.push("Material " + (before.material || "—") + " → " + (after.material || "—"));
  if (before.minWall !== after.minWall) edits.push("Minimum wall " + mm(before.minWall) + " → " + mm(after.minWall));
  if (JSON.stringify(before.fixture) !== JSON.stringify(after.fixture)) edits.push("Mating pattern changed");
  for (const h of after.holes) {
    const old = before.holes.find(b => b.id === h.id);
    if (!old) edits.push("Added " + h.id + " at " + h.x + ", " + h.y + " mm · Ø" + h.diameter);
    else {
      if (distance(old, h) > eps) edits.push(h.id + " moved " + mm(distance(old, h)) + " to " + h.x + ", " + h.y + " mm");
      if (old.diameter !== h.diameter) edits.push(h.id + " Ø" + old.diameter + " → Ø" + mm(h.diameter));
    }
  }
  for (const h of before.holes) if (!after.holes.some(b => b.id === h.id)) edits.push("Removed " + h.id);
  return edits;
}
