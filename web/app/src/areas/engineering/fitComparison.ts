import type { FitBody, FitReview, FitSnapshot, FitVerification } from "../issues/fitReview";
import type { Gap } from "./clearance";
import type { ModelInfo } from "./geometryEngine";
import type { Fit, Review } from "./revisionAnalysis";
import { fileLabel, type RevisionFile } from "./revisionFiles";

export interface Correction {
  key: string;
  company: string;
  review: FitReview;
  busy: boolean;
  record: (proof: FitVerification, comment: string) => void;
}

function identify(model: ModelInfo, index: number | undefined): FitBody | undefined {
  if (index == null) return;
  const solid = model.solids[index];
  const name = solid.name.trim();
  const base = (value: string) => value.trim().replace(/\/\d+$/, "");
  if (!name || model.solids.some((other, i) => i !== index && base(other.name) === base(name))) return;
  return { name, bounds: solid.bounds, index: index + 1 };
}

function measured(model: ModelInfo, file: RevisionFile, a?: number, b?: number, gap?: Gap): FitSnapshot | undefined {
  const part = identify(model, a), neighbor = identify(model, b);
  if (!part || !neighbor || !gap) return;
  const { clearance_mm, intersection_volume_mm3, surface_distance_mm } = gap;
  return {
    file: fileLabel(file), digest: model.digest, unit: file.unit ?? "mm", part, neighbor,
    clearance_mm, intersection_volume_mm3, surface_distance_mm,
  };
}

export function selectedFit(review: Review, left: RevisionFile, right: RevisionFile, check: Fit) {
  const part = review.bodies.find(body => body.name === check.part);
  const other = review.bodies.find(body => body.name === check.neighbor);
  const baseline = measured(review.earlier, left, part?.a, other?.a, check.earlier);
  const candidate = measured(review.later, right, part?.b, other?.b, check.later);
  if (baseline && candidate) return { baseline, candidate };
}

// Resolve the failed model by digest and the original indices. Reordering solids in the
// correction is allowed. Its counterpart must still pass the name and geometry checks.
export function failedBodies(review: Review, task?: Correction) {
  const failed = task?.review.later;
  if (!failed || failed.digest !== review.earlier.digest) return;
  const part = review.bodies.find(body => body.a === failed.part.index - 1);
  const neighbor = review.bodies.find(body => body.a === failed.neighbor.index - 1);
  if (part && neighbor) return { part, neighbor };
}
