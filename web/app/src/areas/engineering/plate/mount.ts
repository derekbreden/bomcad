import { between, cuttingProblem, holeLimit, mm, nextId, plateChecks, roundMm, type Bore, type Plate } from "./drawing";

export type Pattern = {
  centerX: number;
  centerY: number;
  angle: number;
  pin: number;
  bore: number;
  minGap: number;
  drill: boolean;
} & ({ style: "circle"; count: number; pitch: number } |
    { style: "drawing"; drawing: Plate; ids: string[] });

const radians = Math.PI / 180;

export function alignedPins(pattern: Pattern) {
  const { angle, centerX: x, centerY: y } = pattern;
  if (pattern.style === "drawing") {
    const c = Math.cos(angle * radians), s = Math.sin(angle * radians);
    return pattern.drawing.holes.filter(b => pattern.ids.includes(b.id)).map(b => {
      const dx = b.x - pattern.drawing.width / 2, dy = b.y - pattern.drawing.height / 2;
      return { x: roundMm(x + c * dx - s * dy), y: roundMm(y + s * dx + c * dy), source: b };
    });
  }
  if (!Number.isInteger(pattern.count) || pattern.count < 2 || pattern.count > holeLimit) return [];
  return Array.from({ length: pattern.count }, (_, i) => {
    const a = (angle + i * 360 / pattern.count) * radians;
    return { x: roundMm(x + pattern.pitch / 2 * Math.cos(a)), y: roundMm(y + pattern.pitch / 2 * Math.sin(a)),
      source: undefined };
  });
}

function centered(a: Pick<Bore, "x" | "y">, b: Pick<Bore, "x" | "y">) {
  return a.x === b.x && a.y === b.y;
}

export function fitPattern(base: Plate, pattern: Pattern) {
  const holes = base.holes.slice();
  const pins = base.fixture?.pins.slice() ?? [];
  const points = alignedPins(pattern);
  const plate: Plate = { ...base, holes, fixture: { pins, minClearance: pattern.minGap } };
  const targets: Bore[] = [];
  const added: string[] = [];
  const errors: string[] = [];
  if (pattern.style === "drawing") {
    if (!points.length) errors.push("Choose holes from the mating drawing.");
    const { holes, width, height } = pattern.drawing;
    const invalid = plateChecks({ ...base, width, height, holes, fixture: undefined, minWall: 0 }).errors[0];
    if (invalid) errors.push("Mating drawing · " + invalid.message);
  }
  if (pattern.style === "circle" && !points.length) errors.push("Enter a whole count of 2 to " + holeLimit + " bolts.");

  for (const { source, x, y } of points) {
    if (source) {
      const clearance = (source.diameter - pattern.pin) / 2;
      if (clearance <= 1e-8 || clearance + 1e-8 < pattern.minGap) {
        errors.push(source.id + " on the mating part needs a larger hole or a smaller pin.");
      }
    }
    const prior = pins.find(b => centered(b, { x, y }));
    const pin = prior ?? { id: nextId(pins, "P"), x, y, diameter: pattern.pin };
    if (prior && prior.diameter !== pattern.pin) errors.push(prior.id + " already has a different diameter.");
    if (!prior) pins.push(pin);
    targets.push(pin);
    if (!pattern.drill || base.holes.some(h => between(h, pin) < -1e-8)) continue;
    const hole = { id: nextId(holes), x, y, diameter: pattern.bore };
    holes.push(hole);
    added.push(hole.id);
  }
  if (new Set(targets).size !== targets.length) errors.push("Two bolt centers coincide.");
  const checks = plateChecks(plate);
  const offsets = targets.map((pin, i) => {
    const match = [...checks.fits].find(([, slot]) => slot.pin === pin);
    const source = points[i].source;
    const sourceGap = source ? (source.diameter - pattern.pin) / 2 : Infinity;
    return { pin, source: source?.id, id: match?.[0], gap: match ? Math.min(sourceGap, match[1].gap) : undefined };
  });
  const gap = Math.min(...offsets.map(p => p.gap ?? -Infinity));
  const failure = errors[0] ?? cuttingProblem(plate);
  const gapText = Number.isFinite(gap) ? mm(gap, pattern.minGap) : "—";
  return {
    plate, offsets, added, failure, gapText, targets,
    newPins: pins.length - (base.fixture?.pins.length ?? 0),
    nearest: checks.web,
  };
}
