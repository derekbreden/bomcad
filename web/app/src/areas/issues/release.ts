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

/** Support gets references and outcomes. Titles and notes can identify another customer. */
export function supportHandoff(review: ReleaseReview, sprint: IssueSprint) {
  const decision = currentDecision(review);
  const ready = decision?.approved && review.can_go;
  const date = sprint.end_date ? " · target " + formatShortDate(sprint.end_date, true) : "";
  const lines = [
    "Support handoff" + date,
    ready ? "Approved for release. Confirm deployment before announcing availability."
      : decision ? "On hold. Do not promise delivery." : "Awaiting a release decision. Do not promise delivery.",
  ];
  const { tickets } = review;
  const work = tickets.filter(releaseWork);
  if (work.length) lines.push((ready ? "Approved work · " : "Resolved, pending release · ") + keys(work));
  for (const row of tickets) {
    if (row.duplicate_of.length) lines.push(row.key + " · Follow " + row.duplicate_of.join(", ") + " and reply separately.");
    if (row.hold && !row.duplicate_of.length) lines.push(row.key + " · " + (row.check ? "Verification pending" : row.status === "review" ? "Under review" : "Open") +
      (row.requires.length ? " · depends on " + row.requires.join(", ") : ""));
    else if (row.check && row.verified_by) lines.push(row.key + " · Check passed");
    else if (row.in_scope && row.resolution && !positiveResolution(row.resolution) && !row.duplicate_of.length) {
      lines.push(row.key + " · No fix in this release");
    }
  }
  return lines.join("\n");
}

export function customerReply(review: ReleaseReview, report: string) {
  const original = review.tickets.find(t => t.key === report)?.duplicate_of;
  if (!original?.length) return "";
  const target = review.tickets.find(t => t.key === original[0]);
  if (original.length === 1 && target && releaseWork(target) && target.resolution === "fixed" &&
      currentDecision(review)?.approved && review.can_go) {
    return "Thanks for reporting this. A fix for the issue linked to your report has been approved. We still need to confirm when it will be available.";
  }
  return "Thanks for reporting this. We’ve linked your report to a similar issue. We don’t have a confirmed release date for a fix yet.";
}
