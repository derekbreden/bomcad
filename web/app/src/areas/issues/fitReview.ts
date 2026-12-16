import type { IssueRecord } from "../../api/issuesClient";
import type { ReviewEntry } from "./engineeringReview";

type Point = [number, number, number];

export interface FitBody {
  index: number;
  name: string;
  bounds: [Point, Point];
}

export interface FitSnapshot {
  file: string;
  digest: string;
  unit: "mm" | "in" | "m";
  part: FitBody;
  neighbor: FitBody;
  clearance_mm: number | null;
  intersection_volume_mm3: number | null;
  surface_distance_mm: number;
}

export interface FitReview {
  earlier: FitSnapshot;
  later: FitSnapshot;
  minimum_mm: number;
}

export interface FitVerification {
  baseline: FitSnapshot;
  candidate: FitSnapshot;
}

export interface FitSignature extends ReviewEntry {
  fit_verification?: FitVerification;
}

export function fitReview(issue: IssueRecord) {
  return issue.custom_fields?.fit_review as FitReview | undefined;
}

export function fitSignatures(issue: IssueRecord) {
  return (issue.custom_fields?.review_log ?? []) as FitSignature[];
}

const close = (a: number, b: number) => Math.abs(a - b) <= 1e-7;
const measured = (n: number | null): n is number => n !== null && Number.isFinite(n) && n >= 0;
const label = (s: string) => typeof s === "string" && !!s.trim();

function body(b: FitBody) {
  return b && label(b.name) && Number.isInteger(b.index) && b.index > 0 && b.index <= 4294967295 &&
    Array.isArray(b.bounds) && b.bounds.length === 2 &&
    b.bounds.every(p => Array.isArray(p) && p.length === 3 && p.every(Number.isFinite)) &&
    b.bounds[0].every((n, i) => n < b.bounds[1][i]);
}

function measuredPair(s: FitSnapshot) {
  return s && label(s.file) && typeof s.digest === "string" && /^[a-f0-9]{64}$/.test(s.digest) &&
    ["mm", "in", "m"].includes(s.unit) && body(s.part) && body(s.neighbor) &&
    s.part.index !== s.neighbor.index && s.part.name.trim() !== s.neighbor.name.trim() &&
    measured(s.clearance_mm) && measured(s.intersection_volume_mm3) && measured(s.surface_distance_mm) &&
    (s.intersection_volume_mm3 === 0 ? close(s.clearance_mm, s.surface_distance_mm) : s.clearance_mm === 0);
}

function clears(s: FitSnapshot, minimum: number) {
  const gap = s.clearance_mm;
  return s.intersection_volume_mm3 === 0 && s.surface_distance_mm > 0 &&
    gap !== null && gap > 0 && (gap >= minimum || close(gap, minimum));
}

function sameBody(a: FitBody, b: FitBody) {
  return a.index === b.index && a.name === b.name &&
    a.bounds.every((p, i) => p.every((n, j) => close(n, b.bounds[i][j])));
}

function samePair(a: FitSnapshot, b: FitSnapshot) {
  return a.digest === b.digest && a.unit === b.unit && sameBody(a.part, b.part) && sameBody(a.neighbor, b.neighbor) &&
    close(a.clearance_mm!, b.clearance_mm!) && close(a.intersection_volume_mm3!, b.intersection_volume_mm3!) &&
    close(a.surface_distance_mm, b.surface_distance_mm);
}

export function fitError(review: FitReview, verification?: FitVerification): string | undefined {
  if (!review || !Number.isFinite(review.minimum_mm) || review.minimum_mm <= 0) return "Enter a positive minimum clearance.";
  const { earlier, later, minimum_mm: required } = review;
  if (!measuredPair(earlier) || !measuredPair(later) || earlier.digest === later.digest) {
    return "Measure both solids on two distinct revisions before filing a fit review.";
  }
  if (clears(later, required)) return "The later revision meets the minimum clearance.";
  if (!verification) return;
  const { baseline, candidate } = verification;
  if (!measuredPair(baseline) || !samePair(later, baseline)) return "Start with the failed revision and the same two solids.";
  if (!measuredPair(candidate) || [earlier.digest, later.digest].includes(candidate.digest) ||
    later.part.name !== candidate.part.name || later.neighbor.name !== candidate.neighbor.name) {
    return "Measure the same two named solids in a new revision.";
  }
  if (!clears(candidate, required)) {
    return "The new revision must clear the required " + required + " mm without overlap.";
  }
}

export function fitVerified(issue: IssueRecord) {
  const review = fitReview(issue);
  if (!review) return;
  const entries = fitSignatures(issue);
  for (let i = entries.length - 1; i >= 0; i--) {
    const entry = entries[i];
    if (entry.action === "Reopen") return;
    if (entry.action === "Record verification") {
      const verified = entry.fit_verification;
      return verified && !fitError(review, verified) ? verified : undefined;
    }
  }
}
