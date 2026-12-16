import { describe, expect, it } from "vitest";
import { fitError, fitReview, fitSignatures, fitVerified, type FitSnapshot, type FitVerification } from "./fitReview";
import { sampleIssues } from "./sampleIssues";

const tenant = "sunpulse-telemetry";

function pair(file: string, gap: number): FitSnapshot {
  return {
    file: file + ".step", digest: file.repeat(64), unit: "mm",
    part: { index: 1, name: "Carriage", bounds: [[0, 0, 0], [2, 2, 2]] },
    neighbor: { index: 2, name: "Block", bounds: [[0, 0, 2 + gap], [2, 2, 4 + gap]] },
    clearance_mm: gap, intersection_volume_mm3: 0, surface_distance_mm: gap,
  };
}

const earlier = pair("a", 2);
const later = pair("b", 0.5);
const candidate = pair("c", 1.5);
const review = { earlier, later, minimum_mm: 1 };
const input = {
  project_key: "ENG", issue_type: "change_request" as const, title: "Lift the carriage",
  description: "The carriage rubs on the block.", custom_fields: { fit_review: review },
};

describe("CAD fit review", () => {
  it("accepts a known failed fit and matches the exact pair in a fresh correction", () => {
    const overlap = { ...later, intersection_volume_mm3: 4, clearance_mm: 0 };
    expect(fitError({ ...review, later: overlap })).toBeUndefined();
    for (const changed of [
      { minimum_mm: 0 }, { minimum_mm: Infinity }, { later: candidate }, { later: earlier },
      { later: { ...later, clearance_mm: null } }, { earlier: { ...earlier, digest: "fake" } },
      { earlier: { ...earlier, part: { ...earlier.part, index: 2 } } },
    ]) expect(fitError({ ...review, ...changed })).toBeTruthy();
    for (const changed of [
      pair("c", 0.999), { ...candidate, digest: earlier.digest }, { ...candidate, digest: later.digest },
      { ...candidate, part: { ...candidate.part, name: "Cover" } },
      { ...candidate, intersection_volume_mm3: null }, { ...candidate, surface_distance_mm: 2 },
      { ...candidate, clearance_mm: NaN }, { ...candidate, intersection_volume_mm3: 0.1 },
    ]) expect(fitError(review, { baseline: later, candidate: changed })).toBeTruthy();
    for (const baseline of [
      { ...later, unit: "in" as const }, { ...later, part: { ...later.part, index: 3 } },
      { ...later, neighbor: candidate.neighbor }, pair("b", 0.6), pair("d", 0.5),
    ]) expect(fitError(review, { baseline, candidate })).toBeTruthy();
    const renamed = { ...later, file: "renamed.step" };
    expect(fitError(review, { baseline: renamed, candidate: pair("c", 1) })).toBeUndefined();
  });

  it("accepts floating-point noise at the specified minimum and never counts touching as clear", () => {
    const atLimit = pair("c", 0.9999999999999991);
    expect(fitError({ ...review, later: atLimit })).toMatch(/meets the minimum/);
    expect(fitError(review, { baseline: later, candidate: atLimit })).toBeUndefined();
    const contact = pair("b", 0);
    const tiny = { ...review, later: contact, minimum_mm: 1e-8 };
    expect(fitError(tiny)).toBeUndefined();
    expect(fitError(tiny, { baseline: contact, candidate: pair("c", 0) })).toMatch(/without overlap/);
  });

  it("keeps signed evidence on the ticket and requires another measurement after reopening", async () => {
    const { issues } = sampleIssues("2026-12-15", "hardware_d2c");
    for (const extra of [{ review_log: [] }, { fit_verification: {} }, { change_study: {} }]) {
      await expect(issues.createIssue(tenant, { ...input, custom_fields: { ...input.custom_fields, ...extra } })).rejects.toThrow();
    }
    const ticket = await issues.createIssue(tenant, input);
    const key = ticket.issue.key;
    const act = (expected_version: number, action: string, fit_verification?: FitVerification) =>
      issues.transitionIssue(tenant, key, { expected_version, action, comment: "Pair checked", fit_verification });
    const proof = structuredClone({ baseline: later, candidate });
    await expect(act(1, "Return for revision")).rejects.toThrow();
    await expect(act(1, "Record verification")).rejects.toThrow(/CAD/);
    await expect(act(1, "Investigate", proof)).rejects.toThrow(/fit review/);
    await expect(act(1, "Record verification", { ...proof, candidate: pair("c", 0.1) })).rejects.toThrow(/required/);
    await expect(issues.updateIssue(tenant, key, { expected_version: 1, custom_fields: {} })).rejects.toThrow();
    const verified = await act(1, "Record verification", proof);
    expect(fitReview(verified.issue)).toEqual(review);
    expect(fitVerified(verified.issue)).toEqual(proof);
    proof.candidate.clearance_mm = 0;
    await expect(act(2, "Approve one order")).rejects.toThrow();
    await expect(act(2, "Approve revision", proof)).rejects.toThrow();
    const approved = await act(2, "Approve revision");
    expect(fitVerified(approved.issue)?.candidate).toEqual(candidate);
    const reopened = await act(3, "Reopen");
    expect(fitVerified(reopened.issue)).toBeUndefined();
    expect(fitSignatures(reopened.issue)[0]).toMatchObject({ actorId: "You", note: "Pair checked", fit_verification: { candidate } });
    await expect(act(4, "Approve revision")).rejects.toThrow();
    await expect(act(4, "Record verification")).rejects.toThrow();
    const checked = await act(4, "Record verification", { baseline: later, candidate: pair("d", 3) });
    expect(fitVerified(checked.issue)?.candidate.clearance_mm).toBe(3);
  });
});
