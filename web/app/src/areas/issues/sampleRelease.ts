import type {
  DecideReleaseRequest, IssueDetail, IssueProject, IssueRecord, IssueSprint,
  ReleaseDecision, ReleaseReview, ReleaseTicket, TransitionIssueRequest,
} from "../../api/issuesClient";
import { sampleDelivery } from "./sampleDelivery";
import { followsPreset } from "./issueLabels";
import { isCheck, positiveResolution } from "./release";

function links(detail: IssueDetail, relation: "is_blocked_by" | "duplicates") {
  return detail.links.flatMap(({ target }) =>
    target.kind === "issue" && target.relation === relation ? [target.target_key] : []).sort();
}

export function sampleRelease(details: IssueDetail[], projects: IssueProject[], sprints: IssueSprint[]) {
  const delivery = sampleDelivery(read, sprints);
  const history = new Map<string, ReleaseDecision[]>();
  const software = (key: string) => {
    const project = projects.find(p => p.key === key);
    if (project && followsPreset(project.workflow, "software")) return project;
  };
  const versions = (keys: string[]) => Object.fromEntries(keys.map(key =>
    [key, details.find(d => d.issue.key === key)?.issue.version]));
  type Check = { version: number; tested: Record<string, number>; by: string };
  const log = (issue: IssueRecord) => (issue.custom_fields.review_log ?? []) as Check[];

  function verify(detail: IssueDetail, request: TransitionIssueRequest, by: string, at: string) {
    const { issue } = detail;
    if (!positiveResolution(request.resolution) || !software(issue.project_key)) return false;
    if (details.some(({ issue: child }) => child.parent_key === issue.key &&
      child.issue_type === "subtask" && child.status_category !== "done")) {
      throw new Error("Finish the open subtasks before marking this work done or fixed.");
    }
    if (!isCheck(issue)) return false;
    if (!request.comment?.trim()) throw new Error("Record what you tested and the result.");
    issue.custom_fields.review_log = [...log(issue), {
      action: "Verify check", by, actorId: by, at, version: issue.version + 1,
      tested: versions(links(detail, "is_blocked_by")),
    }];
    return true;
  }

  function read(key: string, id: string): ReleaseReview {
    const sprint = sprints.find(s => s.project_key === key && s.id === id);
    const project = software(key);
    if (!sprint || !project) throw new Error("Choose a software sprint to review a release.");
    const scoped = details.filter(d => d.issue.sprint_id === id && d.issue.project_key === key);
    const scope = new Set(scoped.map(d => d.issue.key));
    const dependencies = new Set(scoped.flatMap(d => links(d, "is_blocked_by")));
    const originals = new Set(scoped.flatMap(d => links(d, "duplicates")));
    const tickets: ReleaseTicket[] = [];
    for (const detail of details) {
      const i = detail.issue;
      const check = isCheck(i);
      const requires = links(detail, "is_blocked_by");
      const duplicate_of = links(detail, "duplicates");
      const parent = i.issue_type === "subtask" ? i.parent_key ?? null : null;
      const required = scope.has(i.key) || !!parent && scope.has(parent) ||
        check && requires.some(k => scope.has(k)) || dependencies.has(i.key);
      if (!required && !originals.has(i.key) && !duplicate_of.some(k => scope.has(k))) continue;
      const proof = log(i).at(-1);
      const verified = check && positiveResolution(i.resolution) && proof?.version === i.version &&
        JSON.stringify(proof.tested) === JSON.stringify(versions(requires));
      const hold = !required ? null : i.blocked_by.length ? "Waiting on " + i.blocked_by.join(", ")
        : i.status_category !== "done" ? check ? "Verification open" : duplicate_of.length
          ? "Report needs a disposition" : i.status === "review" ? "Review pending" : "Work open"
        : check && !verified ? positiveResolution(i.resolution)
          ? "Verify again against the current work" : "No passing result" : null;
      tickets.push({
        key: i.key, title: i.title, version: i.version, in_scope: scope.has(i.key),
        assignee_id: i.assignee_id ?? null, story_points: i.story_points ?? null,
        due_date: i.due_date ?? null, status: i.status, resolution: i.resolution ?? null,
        check, support: i.labels.some(l => l.toLowerCase() === "support"), verified_by: verified ? proof.by : null, verified_at: verified ? i.resolved_at ?? null : null,
        requires, duplicate_of, parent, hold,
      });
    }
    const decisions = history.get(id) ?? [];
    const can_go = !tickets.some(ticket => ticket.hold) && tickets.some(t =>
      t.in_scope && !t.check && !t.parent && !t.duplicate_of.length && positiveResolution(t.resolution));
    const approved = can_go && !!decisions[0]?.approved && JSON.stringify(decisions[0].tickets) === JSON.stringify(tickets);
    const followUp = delivery.status(id, tickets, decisions.length, approved, !project.archived);
    return structuredClone({
      stamp: JSON.stringify([key, sprint, tickets, decisions.length, followUp.deployments.length, followUp.replies.length]),
      tickets, decisions, can_go, delivery: followUp, can_decide: sprint.state === "active" && !project.archived,
    });
  }

  function decide(key: string, sprint: string, request: DecideReleaseRequest) {
    const review = read(key, sprint);
    if (!review.can_decide) throw new Error("Choose an active sprint to decide the release.");
    if (!request.reason.trim() || new TextEncoder().encode(request.reason.trim()).length > 2000) {
      throw new Error("Enter a decision reason of up to 2,000 bytes.");
    }
    if (request.stamp !== review.stamp) throw new Error("The release changed. Review the work and decide again.");
    if (request.approved && !review.can_go) throw new Error("Finish the work and verify every check first.");
    const decision: ReleaseDecision = {
      by: "You", actor_id: "You", at: new Date().toISOString(), approved: request.approved,
      reason: request.reason.trim(), tickets: review.tickets,
    };
    history.set(sprint, [decision, ...review.decisions]);
    return read(key, sprint);
  }
  return { read, decide, verify, ...delivery };
}
