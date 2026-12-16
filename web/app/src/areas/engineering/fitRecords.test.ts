import { describe, expect, it } from "vitest";
import type { CadFitRunDto, ItemRecord, TenantFileMeta } from "../../types/domain";
import { fitRecord, gapTarget, linkedModelPart, modelRuns, ruleReading } from "./fitRecords";

const file = { file_id: "F1", company: "US01", sha256: "aa" } as TenantFileMeta;
const part = { id: "GAUGE", company: "US01", cad_file: "F1", cad_digest: "sha256:AA" } as ItemRecord;
const run = { file_id: "F1", part_id: "GAUGE", verdict: "fail" } as CadFitRunDto;

describe("fit checks on the model in view", () => {
  it("uses the part made from this file only when unambiguous", () => {
    expect(linkedModelPart(file, [part])).toBe("GAUGE");
    for (const overrides of [{ cad_digest: "bb" }, { cad_file: "F2" }, { company: "US02" }]) {
      expect(linkedModelPart(file, [{ ...part, ...overrides }])).toBe("");
    }
    expect(linkedModelPart(file, [part, { ...part, id: "OTHER" }])).toBe("");
    expect(linkedModelPart({ ...file, linked_entity_kind: "item", linked_entity_id: "P2" }, [part])).toBe("P2");
  });

  it("keeps a different pose's pass out of the current model, including a temporary preview", () => {
    const straight = { ...run, file_id: "F2", verdict: "pass" };
    const other = { ...run, part_id: "OTHER" };
    const fileOnly = { ...run, part_id: null };
    expect(modelRuns([straight, other, run, fileOnly], "F1", "GAUGE")).toEqual([run, fileOnly]);
    expect(modelRuns([straight, run], "F2", "GAUGE")).toEqual([straight]);
    expect(modelRuns([straight, run], undefined, "GAUGE")).toEqual([]);
  });

  it("distinguishes tight and wide gaps from overlap and missing measurements", () => {
    const result = (row: object) => fitRecord({ ...run, results: { results: [row] } });
    const tight = result({ state: "tight", least_clearance_mm: 0.2, min_clearance_mm: 0.25, max_clearance_mm: null });
    expect(tight).toMatchObject({ label: "Tight", target: "At least 0.25 mm", measure: "0.20 mm gap" });
    expect(gapTarget(2, null)).toBe("At least 2.00 mm");
    expect(gapTarget(0.0125, 0.25)).toBe("0.0125–0.25 mm");
    expect(result({ state: "loose", least_clearance_mm: 4, max_clearance_mm: 3 }).label).toBe("Too wide");
    expect(result({ state: "cuts", interference_mm3: 1.6 }).measure).toBe("1.6 mm³ overlap");
    expect(result({ state: "unmeasured", passed: false }).label).toBe("Not measured");
    expect(ruleReading({ status: "unknown", clearance_mm: null })).toBe("unverified");
    expect(fitRecord({ ...run, verdict: "pass", results: { pairs_checked: 0 } }).status).toBe("unverified");
  });
});
