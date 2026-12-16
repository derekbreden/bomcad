import { expect, it } from "vitest";
import { cuttingProblem, matchesBlank, mm, mountPlate, plateChecks, plateIdentity, readPlate, revisions } from "./drawing";
import { missingUnits, plateDxf, readDxf } from "./dxf";
import { solidStep } from "./step";

it("suggests stock only for the same grade and one complete set of metric dimensions", () => {
  const plate = mountPlate();
  expect(matchesBlank(plate, "6061-T6 blank, 160 × 100 × 8 mm")).toBe(true);
  expect(matchesBlank(plate, "Al 6061-t6, 100x160x8.0mm")).toBe(true);
  for (const name of ["6061-T61, 160x100x8mm", "6061-T6 160x100x8", "6061-T6 160x100x8 in",
    "6061-T6 160x100x8.1mm", "6061-T6 1160x100x8mm", "6061-T6 160x100x8mm / 10x10x2mm"]) {
    expect(matchesBlank(plate, name)).toBe(false);
  }
});

it("checks true radial offset and protects a limit that would look equal after rounding", () => {
  const plate = mountPlate();
  plate.holes[0].x = 16.15;
  expect(cuttingProblem(plate)).toBeUndefined();
  plate.holes[0].x = 16.1501;
  const { fit } = plateChecks(plate);
  expect(fit).toBeCloseTo(.1499, 9);
  expect(mm(fit, plate.fixture!.minClearance)).toBe("<0.15 mm");
  expect(cuttingProblem(plate)).toContain("Short by 0.0001 mm");
  expect(() => solidStep(plate)).toThrow("0.0001 mm");
  expect(() => plateDxf(plate)).toThrow("0.0001 mm");
  plate.holes[0].x = 16.12;
  plate.holes[0].y = 16.12;
  expect(cuttingProblem(plate)).toContain("radial clearance");
  plate.holes[0].x = 16.3;
  plate.holes[0].y = 16;
  plate.fixture!.minClearance = 0;
  expect(cuttingProblem(plate)).toContain("positive gap");
});

it("protects edges, webs, absent and duplicate pins and drawings changed by an agent", () => {
  const plate = mountPlate();
  const proposal = readPlate(plate);
  proposal.holes.push({ id: "H6", x: 42, y: 40, diameter: 9 });
  expect(plateChecks(proposal).web).toBeCloseTo(16.793765, 6);
  expect(mm(plateChecks(proposal).web)).toBe("≈16.79 mm");
  expect(revisions(plate, proposal)[0]).toContain("Added H6");
  expect(plateIdentity(JSON.parse(JSON.stringify(proposal)))).toBe(plateIdentity(proposal));
  expect(plateIdentity(proposal)).not.toBe(plateIdentity(plate));
  proposal.holes[5].x = 9.4999;
  expect(cuttingProblem(proposal)).toContain("Short by 0.0001 mm");
  proposal.holes[5].x = 59;
  expect(cuttingProblem(proposal)).toContain("too close");
  proposal.holes[5].x = 62;
  expect(cuttingProblem(proposal)).toContain("overlap");
  proposal.holes.pop();
  proposal.fixture!.pins.push({ ...proposal.fixture!.pins[0], id: "P5" });
  expect(cuttingProblem(proposal)).toContain("separate holes");
  proposal.fixture!.pins.pop();
  proposal.holes.shift();
  expect(cuttingProblem(proposal)).toBeTruthy();
  expect(() => readPlate({ ...plate, chamfer: 1 })).toThrow("chamfer");
  expect(() => readPlate({ ...plate, holes: [...plate.holes, plate.holes[0]] })).toThrow("unique");
  expect(() => readPlate({ ...plate, thickness: "8" })).toThrow("thickness");
});

it("round-trips the through profile and rejects unauthorised flattening or omitted units", () => {
  const plate = mountPlate();
  const source = plateDxf(plate);
  const { plate: read } = readDxf(source, "profile.dxf");
  expect(read.holes).toEqual(plate.holes);
  expect(read.width).toBe(plate.width);
  expect(read.height).toBe(plate.height);
  const unknown = source.replace("INSUNITS\r\n70\r\n4", "INSUNITS\r\n70\r\n0");
  expect(() => readDxf(unknown, "blank")).toThrow(missingUnits);
  expect(readDxf(unknown, "blank", "in").plate.width).toBe(4064);
  expect(() => readDxf(source.replace("CIRCLE", "ARC"), "arc")).toThrow("ARC");
  expect(() => readDxf(source.replace("\r\n30\r\n0\r\n", "\r\n30\r\n1\r\n"), "offset")).toThrow("XY plane");
});

it("moves an offset inch drawing and its bores together to the lower left datum", () => {
  const source = [0, "SECTION", 2, "HEADER", 9, "$INSUNITS", 70, 1, 0, "ENDSEC",
    0, "SECTION", 2, "ENTITIES", 0, "LWPOLYLINE", 90, 4, 70, 1,
    10, 10, 20, -3, 10, 15, 20, -3, 10, 15, 20, -1, 10, 10, 20, -1,
    0, "CIRCLE", 10, 11.5, 20, -2.5, 40, 0.125, 0, "ENDSEC", 0, "EOF"].join("\n");
  expect(readDxf(source, "mount.dxf")).toMatchObject({ left: 10, bottom: -3, unit: "in",
    plate: { width: 127, height: 50.8, holes: [{ id: "H1", x: 38.1, y: 12.7, diameter: 6.35 }] } });
  expect(() => readDxf(source.replace("70\n1\n10", "70\n0\n10"), "open")).toThrow("closed");
});
