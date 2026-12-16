import { expect, it } from "vitest";
import { mountPlate, plateChecks, readPlate } from "./drawing";
import { alignedPins, fitPattern, type Pattern } from "./mount";

const base = mountPlate();
const boltCircle: Pattern = {
  style: "circle", pin: 6, bore: 6.6, minGap: .15, drill: true, count: 4, pitch: 70,
  centerX: 80, centerY: 50, angle: 0,
};
const flange = readPlate({
  ...mountPlate(true), width: 80, height: 60,
  holes: [
    { id: "F1", x: 15, y: 12, diameter: 5.5 },
    { id: "F2", x: 65, y: 12, diameter: 5.5 },
    { id: "F3", x: 65, y: 48, diameter: 5.5 },
    { id: "F4", x: 15, y: 48, diameter: 5.5 },
    { id: "S", x: 40, y: 30, diameter: 25 },
  ],
});
const pattern: Pattern = {
  ...boltCircle, style: "drawing", drawing: flange, ids: ["F1", "F2", "F3", "F4"], pin: 5, bore: 5.5,
};

it("fits a second motor in a separate bolt circle without altering the current frame or center bore", () => {
  const { added, failure, plate } = fitPattern(base, boltCircle);
  expect(failure).toBeUndefined();
  expect(added).toEqual(["H6", "H7", "H8", "H9"]);
  expect(plate.holes.slice(5).map(p => [p.x, p.y])).toEqual([[115,50],[80,85],[45,50],[80,15]]);
  expect(plate.holes.slice(0, 5)).toEqual(base.holes);
  expect(plate.fixture?.pins.length).toBe(8);
  expect(plateChecks(plate).fit).toBeCloseTo(.3);
  expect(readPlate(plate)).toEqual(plate);
  expect(fitPattern(base, { ...boltCircle, pitch: 42 }).failure).toContain("overlap");
  expect(fitPattern(base, { ...boltCircle, pitch: 94 }).failure).toContain("edge");
  expect(fitPattern(base, { ...boltCircle, count: 10.5 }).failure).toContain("whole");
  expect(fitPattern(base, { ...boltCircle, drill: false }).failure).toBeTruthy();
});

it("maps a different blank from its own center, rotates and checks the source and destination holes", () => {
  const moved = { ...pattern, angle: 90 };
  expect(alignedPins(moved).map(p => [p.x,p.y])).toEqual([[98,25],[98,75],[62,75],[62,25]]);
  const candidate = fitPattern(base, moved);
  expect(candidate.failure).toBeUndefined();
  expect(candidate.plate.holes).toHaveLength(9);
  expect(candidate.gapText).toBe("0.25 mm");
  const checked = fitPattern(candidate.plate, { ...moved, drill: false });
  expect(checked.plate).toEqual(candidate.plate);
  expect(checked.failure).toBeUndefined();
  expect(checked.newPins).toBe(0);
  expect(fitPattern(base, { ...moved, pin: 5.3 }).failure).toContain("mating part");
  expect(fitPattern(base, { ...moved, bore: 5.25 }).failure).toContain("radial clearance");
  expect(fitPattern(base, { ...moved, ids: [] }).failure).toContain("Choose holes");
  expect(base.holes).toHaveLength(5);
  expect(flange.holes).toHaveLength(5);
});

it("keeps a usable offset hole and rejects a barely undersized source hole", () => {
  const existing = readPlate(base);
  existing.holes.push({ id: "Offset", x: 55.1, y: 32, diameter: 5.5 });
  const fitted = fitPattern(existing, pattern);
  expect(fitted.failure).toBeUndefined();
  expect(fitted.added).toHaveLength(3);
  expect(fitted.offsets[0]).toMatchObject({ source: "F1", id: "Offset" });
  expect(fitted.offsets[0].gap).toBeCloseTo(.15, 8);
  expect(fitted.gapText).toBe("0.15 mm");
  existing.holes[5].x = 55.1001;
  expect(fitPattern(existing, pattern).failure).toContain("Short by 0.0001 mm");
  const drawing = readPlate(flange);
  drawing.holes[0].diameter = 5.2998;
  const restricted = fitPattern(base, { ...pattern, drawing });
  expect(restricted.gapText).toBe("<0.15 mm");
  expect(restricted.failure).toContain("F1 on the mating part");
  drawing.holes[0].x = 0;
  expect(fitPattern(base, { ...pattern, drawing }).failure).toContain("Mating drawing · F1 reaches the plate edge");
  const missing = fitPattern(base, { ...pattern, drill: false });
  expect(missing.failure).toContain("needs a matching hole");
  expect(missing.offsets.every(slot => slot.id === undefined)).toBe(true);
});
