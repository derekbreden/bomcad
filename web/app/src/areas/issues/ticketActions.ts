import { supportAction } from "./support";
import { reviewAction } from "./engineeringReview";
import type { IssueProject, IssueRecord, WorkflowTransition } from "../../api/issuesClient";

export function startsHere(step: WorkflowTransition, issue: IssueRecord) {
  return reviewAction(issue, step.name) && supportAction(issue, step.name) && step.to !== issue.status && (!step.from.length || step.from.includes(issue.status));
}

export function needsBlockerCleared(step: WorkflowTransition, issue: IssueRecord, project: IssueProject) {
  return issue.blocked_by?.length && (step.require_clear || project.workflow.statuses.some(s => s.key === step.to && s.category === "done"));
}

export function blockerText(issue: IssueRecord) {
  return issue.blocked_by?.length ? "Waiting on " + issue.blocked_by.join(", ") : "";
}
