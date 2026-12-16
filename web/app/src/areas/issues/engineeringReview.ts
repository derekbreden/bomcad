import type { IssueRecord, IssueWorkflow } from "../../api/issuesClient";
import { plateIdentity, cuttingProblem, type Plate } from "../engineering/plate/drawing";
import { layoutIdentity, type LayoutRecord } from "../engineering/layoutRecord";
import type { QuoteStudy } from "../engineering/quoteStudy";
import { fitReview, fitVerified } from "./fitReview";
import { followsPreset } from "./issueLabels";

export interface StudyEvidence {
  repeatRequest?: string;
  revisionOf?: string;
  effectiveDate: string;
  currentPart: string;
  proposedPart: string;
  currentQty: string;
  proposedQty: string;
  unit: string;
  basis: string;
  reason: string;
  measurement: string;
  layout?: LayoutRecord;
  plate?: Plate;
  shortages: string;
  orderImpact: string;
  workOrders: string[];
  salesOrders: string[];
}

export interface ReviewEntry {
  action: string;
  by: string;
  actorId: string;
  at: string;
  note: string;
}

export function reviewEntries(issue: IssueRecord) {
  return (issue.custom_fields.review_log ?? []) as ReviewEntry[];
}

export function reviewSnapshot(study: QuoteStudy) {
  const { unitPrice: _price, description: _description, targetMargin: _margin, additionalBatchCost: _cost, machineTime: _time,
    ticketId: _ticket, ...snapshot } = study;
  return snapshot;
}

export function reviewedStudy(issue: IssueRecord) {
  const raw = issue.custom_fields?.change_study as QuoteStudy | undefined;
  return raw && { ...reviewSnapshot(raw), unitPrice: "", description: "", targetMargin: null };
}

// Use the same engineering fields as bomcad_issues::require_study_approval, regardless of JSON key order.
export function changeIdentity(study: QuoteStudy) {
  const e = study.evidence;
  return JSON.stringify([
    study.tenant, study.company, study.bomId, study.plant, study.effectiveDate,
    study.partId, study.unit, study.fromRevision, study.toRevision, study.change,
    study.quantity, study.currentMaterialCost, study.materialCost,
    study.components.map(c => [c.part_id, c.qty_required, c.qty_fixed, c.unit]),
    e && [e.effectiveDate, e.currentPart, e.proposedPart, e.currentQty, e.proposedQty, e.unit,
      e.basis, e.reason, e.measurement, layoutIdentity(e.layout), plateIdentity(e.plate), e.shortages, e.orderImpact, e.workOrders, e.salesOrders,
      e.repeatRequest, e.revisionOf],
  ]);
}

export function isReviewWorkflow(workflow: IssueWorkflow) {
  return followsPreset(workflow, "engineering_quality");
}

export function affectedOrders(study: QuoteStudy) {
  const e = study.evidence;
  return [...new Set([...(e?.workOrders ?? []), ...(e?.salesOrders ?? [])])];
}

export function fitProblem(study: QuoteStudy) {
  const plate = study.evidence?.plate;
  if (plate) {
    const problem = cuttingProblem(plate);
    if (problem || !plate.material) return problem ?? "Enter the plate material.";
    const component = study.components.find(c => c.part_id === study.evidence?.proposedPart);
    if (!component || component.qty_fixed || component.unit !== "ea" || study.evidence?.layout ||
        study.evidence?.currentPart !== study.evidence?.proposedPart ||
        Number(component.qty_required) !== study.quantity) return "Check the plate blank and batch quantity.";
  }
  const layout = study.evidence?.layout;
  if (!layout?.pair) return;
  const { gap, move } = layout;
  if (gap.intersection_volume_mm3 === null) return "The model couldn’t confirm that the housings clear each other.";
  if (gap.intersection_volume_mm3 > 0) return "The two housings overlap.";
  if (!gap.clearance_mm) return "The two housings have no measured clearance.";
  if (move.distance !== 0) return "The cores miss the mounting holes.";
}

export const needsRevision = (issue: IssueRecord) => issue.status === "returned" || issue.status === "rejected";

export function approvedChange(issue: IssueRecord, study: QuoteStudy) {
  return issue.resolution === "approved" && issue.status === "closed" && !issue.blocked_by?.length &&
    !fitProblem(study) && reviewEntries(issue).at(-1)?.action === "Approve revision";
}

export function reviewAction(issue: IssueRecord, action: string) {
  if (fitReview(issue)) {
    if (action === "Approve one order" || action === "Return for revision") return false;
    return action !== "Approve revision" || !!fitVerified(issue);
  }
  if (!["Record verification", "Approve revision", "Approve one order"].includes(action)) return true;
  const study = reviewedStudy(issue);
  return !study || !fitProblem(study) && (action !== "Approve one order" || affectedOrders(study).length > 0);
}

export function reviewStatus(issue: IssueRecord) {
  if (issue.resolution === "approved") return "Revision approved";
  if (issue.resolution === "limited_approval") return "One order only";
  if (issue.resolution === "declined") return "Revision rejected";
  if (issue.status === "returned") return "Revision requested";
  if (issue.status === "investigating") return "Investigating";
  return issue.status === "verification" ? "Awaiting lead decision" : "Awaiting verification";
}

export function reviewMatches(issue: IssueRecord, study: QuoteStudy) {
  const saved = reviewedStudy(issue);
  return issue.company === study.company && !!saved && changeIdentity(saved) === changeIdentity(study);
}

export function priorProposal(issue: IssueRecord, revised: QuoteStudy) {
  const study = reviewedStudy(issue);
  const signature = reviewEntries(issue).at(-1);
  if (needsRevision(issue) && issue.key === revised.evidence?.revisionOf && signature && study &&
      study.company === revised.company && study.tenant === revised.tenant && study.bomId === revised.bomId &&
      study.partId === revised.partId && study.toRevision !== revised.toRevision &&
      study.evidence?.repeatRequest === revised.evidence?.repeatRequest) {
    return { signature, study, key: issue.key };
  }
}
