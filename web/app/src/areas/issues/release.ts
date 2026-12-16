import type { IssueRecord, IssueResolution, IssueSprint, ReleaseReview, ReleaseTicket } from "../../api/issuesClient";
import { formatShortDate } from "../../lib/format";

export function outsideSprint(due?: string | null, sprint?: IssueSprint) {
  return !!due && !!sprint && (!!sprint.start_date && due < sprint.start_date || !!sprint.end_date && due > sprint.end_date);
}

export function positiveResolution(outcome?: IssueResolution | null) {
  return outcome === "done" || outcome === "fixed";
}

export function isCheck(issue: IssueRecord) {
  return issue.labels.some(label => label.toLowerCase() === "qa");
}

export function releaseChanges(review: ReleaseReview) {
  const last = review.decisions[0];
  if (!last) return [];
  const signed = new Map(last.tickets.map(ticket => [ticket.key, ticket]));
  const changes: string[] = [];
  for (const current of review.tickets) {
    const old = signed.get(current.key);
    signed.delete(current.key);
    const reason = !old ? "added" : current.in_scope !== old.in_scope ? current.in_scope ? "added to sprint" : "moved out"
      : old.resolution && !current.resolution ? "reopened"
      : old.verified_by && !current.verified_by ? "verification expired"
      : current.hold !== old.hold ? current.hold ?? "cleared"
      : old.assignee_id !== current.assignee_id ? "owner changed"
      : old.status !== current.status || current.resolution !== old.resolution ? "status changed"
      : JSON.stringify(old) !== JSON.stringify(current) ? "updated" : "";
    if (reason) changes.push(current.key + " " + reason);
  }
  return [...changes, ...Array.from(signed.keys(), key => key + " removed")];
}

export function currentDecision(review: ReleaseReview) {
  return releaseChanges(review).length ? undefined : review.decisions[0];
}

export function releaseWork(t: ReleaseTicket) {
  return t.in_scope && !t.check && !t.parent && !t.duplicate_of.length && positiveResolution(t.resolution);
}

const keys = (rows: ReleaseTicket[]) => rows.map(row => row.key).join(", ");

export function validPublicVersion(version: string) {
  return version.length <= 48 && /^v?[0-9]+(?:\.[0-9]+)*$/.test(version);
}

export function rollout(review: ReleaseReview) {
  const last = review.delivery.deployments.at(-1);
  if (last?.decision === review.decisions.length && currentDecision(review)?.approved && review.can_go) return last;
}

export function outcomeLabel(outcome: string) {
  return ({ partial: "Partial rollout", full: "Fully deployed", failed: "Deployment failed", withdrawn: "Withdrawn" } as Record<string, string>)[outcome];
}

export function followUpLabel(state: string) {
  return ({ ready: "Reply due", correction: "Correction due", answered: "Replied", corrected: "Corrected", waiting: "Waiting" } as Record<string, string>)[state];
}

/** Support gets references and outcomes. Titles and notes can identify another customer. */
export function supportHandoff(review: ReleaseReview, sprint: IssueSprint) {
  const decision = currentDecision(review);
  const ready = decision?.approved && review.can_go;
  const date = sprint.end_date ? " · target " + formatShortDate(sprint.end_date, true) : "";
  const current = rollout(review);
  const lines = [
    "Support handoff" + date,
    current ? outcomeLabel(current.outcome) + " · " + current.version +
      (current.outcome === "full" || current.outcome === "partial" ? ". Check coverage for each report." : ". Do not promise availability.")
    : ready ? "Approved for release. Confirm deployment before announcing availability."
      : decision ? "On hold. Do not promise delivery." : "Awaiting a release decision. Do not promise delivery.",
  ];
  const { tickets } = review;
  const work = tickets.filter(releaseWork);
  if (work.length) lines.push((ready ? "Approved work · " : "Resolved, pending release · ") + keys(work));
  for (const row of tickets) {
    if (row.duplicate_of.length) lines.push(row.key + " · Follow " + row.duplicate_of.join(", ") + ".");
    if (row.hold && !row.duplicate_of.length) lines.push(row.key + " · " + (row.check ? "Verification pending" : row.status === "review" ? "Under review" : "Open") +
      (row.requires.length ? " · depends on " + row.requires.join(", ") : ""));
    else if (row.check && row.verified_by) lines.push(row.key + " · Check passed");
    else if (row.in_scope && row.resolution && !positiveResolution(row.resolution) && !row.duplicate_of.length) {
      lines.push(row.key + " · No fix in this release");
    }
  }
  for (const row of review.delivery.reports) {
    if (row.state !== "waiting" || row.eligible) lines.push(row.report + " · " + followUpLabel(row.state));
  }
  return lines.join("\n");
}

export function customerReply(review: ReleaseReview, report: string) {
  const row = review.delivery.reports.find(r => r.report === report);
  if (!row) return "";
  if (row.state === "correction") {
    return "I’m sorry. We can no longer confirm that the fix in my earlier message is available to you. Please disregard that update. We’re checking again.";
  }
  const current = rollout(review);
  if (current && row.eligible && current.reports.includes(report) && validPublicVersion(current.version)) {
    return "The fix for the problem you reported is available to you in version " + current.version +
      ". Please let us know if you still see the problem.";
  }
  if (row.eligible && currentDecision(review)?.approved && review.can_go && !current) {
    return "Thanks for reporting this. A fix for this issue has been approved. We still need to confirm when it will be available.";
  }
  return "Thanks for reporting this. We don’t have a confirmed date for a fix yet.";
}
