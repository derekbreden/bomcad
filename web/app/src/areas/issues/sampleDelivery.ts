import type {
  IssueSprint, RecordDeploymentRequest, RecordReplyRequest, ReleaseDelivery,
  ReleaseFollowUps, ReleaseReview, ReleaseTicket, ReportFollowUp,
} from "../../api/issuesClient";
import { localIsoDate, todayIsoDate } from "../../lib/format";
import { validPublicVersion } from "./release";

type History = Pick<ReleaseDelivery, "deployments" | "replies">;
type Read = (key: string, id: string) => ReleaseReview;

function validateDate(date: string, earliest: string) {
  if (!(date >= earliest && date <= todayIsoDate()) || localIsoDate(new Date(date + "T12:00:00")) !== date) {
    throw new Error("Choose a date from the last recorded event through today.");
  }
}

function recorded(value: string, limit = 2000) {
  if (!value.trim() || new TextEncoder().encode(value.trim()).length > limit) {
    throw new Error("Check the length of the evidence and fill in all fields.");
  }
  return value.trim();
}

export function sampleDelivery(read: Read, sprints: IssueSprint[]) {
  const log = new Map<string, History>();

  function status(id: string, tickets: ReleaseTicket[], decision: number, approved: boolean, human: boolean): ReleaseDelivery {
    const { deployments, replies } = log.get(id) ?? { deployments: [], replies: [] };
    const linked = new Map<string, { fix: string; eligible: boolean }>();
    for (const t of tickets) {
      if (!t.in_scope || t.check || t.parent || t.duplicate_of.length) continue;
      const eligible = t.resolution === "fixed";
      const fix = t.key;
      if (t.support) linked.set(fix, { fix, eligible });
      for (const d of tickets) {
        if (d.check || d.duplicate_of.length !== 1 || d.duplicate_of[0] !== fix) continue;
        linked.set(fix, { fix, eligible });
        linked.set(d.key, { fix, eligible: eligible && d.resolution === "duplicate" });
      }
    }
    const previous = new Map(replies.map(r => [r.report, r]));
    for (const [report, reply] of previous) {
      if (!linked.has(report)) linked.set(report, { fix: reply.fix, eligible: false });
    }
    const reports: ReportFollowUp[] = [];
    for (const [report, { fix, eligible }] of linked) {
      const last = previous.get(report);
      const covers = (d: History["deployments"][number]) => d.decision === decision && d.reports.includes(report);
      const latest = deployments.at(-1);
      const answered = last && !last.correction && fix === last.fix && deployments.slice(last.deployment - 1)
        .every(d => covers(d) && d.version === latest?.version);
      const state = approved && eligible && latest && covers(latest) ? answered ? "answered" : "ready"
        : last ? last.correction ? "corrected" : "correction" : "waiting";
      reports.push({ report, fix, eligible, state });
    }
    return { can_record: human && approved, can_reply: human, reports, deployments, replies };
  }

  function current(key: string, id: string, stamp: string) {
    const review = read(key, id);
    if (review.stamp !== stamp) throw new Error("Review the current release and record the result in person.");
    return review;
  }

  function deploy(key: string, id: string, req: RecordDeploymentRequest) {
    const { decisions, delivery } = current(key, id, req.stamp);
    if (!delivery.can_record) throw new Error("Record a deployment against a current Go.");
    if (!validPublicVersion(req.version.trim())) throw new Error("Enter a public version such as 2.4.8.");
    const { deployments, replies } = delivery;
    validateDate(req.date, [localIsoDate(new Date(decisions[0].at)), ...replies.map(r => r.date),
      ...deployments.map(d => d.date)].sort().at(-1)!);
    const eligible = new Set(delivery.reports.filter(r => r.eligible).map(r => r.report));
    if (!["full", "partial", "failed", "withdrawn"].includes(req.outcome)
        || new Set(req.reports).size !== req.reports.length || req.reports.some(r => !eligible.has(r))
        || req.outcome === "full" && req.reports.length !== eligible.size
        || ["failed", "withdrawn"].includes(req.outcome) && req.reports.length) {
      throw new Error("Match the covered reports to this rollout and its verified fixes.");
    }
    deployments.push({
      decision: decisions.length, at: new Date().toISOString(), by: "You", actor_id: "You", date: req.date,
      version: req.version.trim(), outcome: req.outcome, scope: recorded(req.scope, 500),
      evidence: recorded(req.evidence), reports: [...req.reports],
    });
    log.set(id, { deployments, replies });
    return read(key, id);
  }

  function reply(key: string, id: string, req: RecordReplyRequest) {
    const { can_reply, reports, deployments, replies } = current(key, id, req.stamp).delivery;
    const report = reports.find(r => r.report === req.report && ["ready", "correction"].includes(r.state));
    if (!can_reply || !report || !req.confirmed) throw new Error("Confirm a reply you already made to an open report.");
    if (!["email", "phone", "ticket", "chat", "other"].includes(req.channel)) throw new Error("Choose how you replied.");
    const previous = replies.filter(r => r.report === req.report).at(-1);
    validateDate(req.date, [previous?.date ?? "", deployments.at(-1)!.date].sort()[1]);
    replies.push({
      by: "You", actor_id: "You", at: new Date().toISOString(), date: req.date, deployment: deployments.length,
      report: report.report, fix: report.fix, correction: report.state === "correction",
      channel: req.channel, note: recorded(req.note),
    });
    log.set(id, { deployments, replies });
    return read(key, id);
  }

  function outstanding(key: string): ReleaseFollowUps[] {
    return sprints.flatMap(sprint => {
      if (sprint.project_key !== key || !log.has(sprint.id)) return [];
      const { reports } = read(key, sprint.id).delivery;
      const ready = reports.filter(r => r.state === "ready").length;
      const corrections = reports.filter(r => r.state === "correction").length;
      const waiting = reports.filter(r => r.state === "waiting" && r.eligible).length;
      return ready + corrections + waiting ? [{ sprint_id: sprint.id, corrections, ready, waiting }] : [];
    });
  }

  return { status, deploy, reply, outstanding };
}
