import type { IssueRecord, IssueWorkflow, WorkflowTransition } from "../../api/issuesClient";
import { layoutIdentity, type LayoutRecord } from "../engineering/layoutRecord";
import type { QuoteStudy } from "../engineering/quoteStudy";
import presets from "../../../../../crates/issues/workflows.json";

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
  const { unitPrice: _price, description: _description, targetMargin: _margin, ticketId: _ticket, ...snapshot } = study;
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
    study.components.map(c => [c.part_id, c.qty_required, c.unit]),
    e && [e.effectiveDate, e.currentPart, e.proposedPart, e.currentQty, e.proposedQty, e.unit,
      e.basis, e.reason, e.measurement, layoutIdentity(e.layout), e.shortages, e.orderImpact, e.workOrders, e.salesOrders,
      e.repeatRequest, e.revisionOf],
  ]);
}

export function isReviewWorkflow(workflow: IssueWorkflow) {
  const expected = presets.engineering_quality;
  const rule = (t: WorkflowTransition) => [t.name, t.to, t.from, !!t.require_comment, !!t.require_clear,
    !!t.require_resolution, !!t.human_only, !!t.lead_only, t.outcome];
  return expected.statuses.length === workflow.statuses.length &&
    expected.statuses.every(item => workflow.statuses.some(s => s.key === item.key &&
      s.category === item.category && !!s.is_initial === !!item.is_initial)) &&
    JSON.stringify(workflow.transitions.map(rule)) === JSON.stringify((expected.transitions as WorkflowTransition[]).map(rule));
}

export function affectedOrders(study: QuoteStudy) {
  const e = study.evidence;
  return [...new Set([...(e?.workOrders ?? []), ...(e?.salesOrders ?? [])])];
}

export function fitProblem(study: QuoteStudy) {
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
