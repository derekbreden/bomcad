import { useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { RefreshCw } from "lucide-react";
import type { IssueProject, IssueSprint, ReleaseReview, ReleaseTicket } from "../../api/issuesClient";
import { DrawerModal } from "../../components/DrawerModal";
import { countOf, formatShortDate } from "../../lib/format";
import { useAppState } from "../../state/AppStateContext";
import type { TenantMemberDto } from "../../types/domain";
import { formatIssueStatusLabel, resolveIssueMemberName, RESOLUTION_LABELS } from "./issueLabels";
import { currentDecision, customerReply, outsideSprint, positiveResolution, releaseChanges, supportHandoff } from "./release";
import { ReleasePlan } from "./ReleasePlan";
import { workBoard } from "./work";
import "./release.css";

type Team = {
  tenant: string; project: IssueProject; sprint: IssueSprint; sprints: IssueSprint[];
  members: TenantMemberDto[]; names: Map<string, string>; statusNames: Map<string, string>;
  canWrite: boolean; openTicket: (key: string) => void;
  selectSprint: (id: string) => void; refresh: () => void;
};

const time = (at: string) => new Date(at).toLocaleString("en-US", {
  month: "short", day: "numeric", hour: "numeric", minute: "2-digit", timeZoneName: "short",
});
const points = (rows: ReleaseTicket[]) => rows.reduce((sum, row) => sum + (row.story_points ?? 0), 0);
const workload = (rows: ReleaseTicket[]) => {
  const unknown = rows.filter(t => t.story_points === null).length;
  const total = points(rows);
  return [unknown !== rows.length ? total + (total === 1 ? " pt" : " pts") : "", unknown ? unknown + " unestimated" : ""].filter(Boolean).join(" + ");
};
function decisionTitle(review: ReleaseReview) {
  const last = currentDecision(review);
  if (last) return last.approved && review.can_go ? "Approved for release" : "On hold";
  if (review.decisions.length) return "Review changes";
  return review.can_go ? "Ready for a decision" : "Not ready for release";
}

export function ReleasePanel(team: Team) {
  const { tenant, project, sprint, sprints } = team;
  const client = useQueryClient();
  const { authUser } = useAppState();
  const key = ["issues", tenant, "release", project.key, sprint.id, authUser?.email];
  const query = useQuery({
    queryKey: key, queryFn: () => workBoard.releaseReview(tenant, project.key, sprint.id),
    retry: false, refetchOnMount: "always", refetchOnWindowFocus: "always",
  });
  return <section className="release-view">
    <div className="release-meta">
      <select className="select inline-select" aria-label="Release sprint" value={sprint.id} onChange={e => team.selectSprint(e.target.value)}>
        {sprints.map(s => <option key={s.id} value={s.id}>{s.name} · {s.state}</option>)}
      </select>
      {sprint.end_date && <span>Target {formatShortDate(sprint.end_date, true)}</span>}
      <button type="button" className="btn btn-icon" aria-label="Refresh release" onClick={() => void query.refetch()}
        disabled={query.isFetching}><RefreshCw size={14} /></button>
    </div>
    {query.isError ? <p role="alert">Couldn’t load the release. <button className="btn-link" onClick={() => void query.refetch()}>Try again</button></p>
      : query.isPending ? <p role="status">Checking the sprint…</p>
      : <ReleaseScope {...team} review={query.data} busy={query.isFetching}
          update={value => client.setQueryData(key, value)} />}
  </section>;
}

type ScopeProps = Team & { review: ReleaseReview; busy: boolean; update: (v: ReleaseReview) => void };
function ReleaseScope({ tenant, project, sprint, sprints, members, names, statusNames, canWrite,
  review, busy, update, openTicket, refresh }: ScopeProps) {
  const { pushToast, reportApiError } = useAppState();
  const { tickets, decisions } = review;
  const [plan, setPlan] = useState<ReleaseTicket>();
  const [dialog, setDialog] = useState<{ mode: "hold" | "go" | "support"; stamp: string }>();
  const [note, setNote] = useState("");
  const [replyTo, setReplyTo] = useState("");
  const [saving, setSaving] = useState(false);
  const [owner, setOwner] = useState<string>();
  const [clipboardError, setClipboardError] = useState(false);
  const changes = releaseChanges(review);
  const latest = currentDecision(review);
  const changed = dialog && dialog.stamp !== review.stamp;
  const assignments = new Map<string, ReleaseTicket[]>();
  const open = tickets.filter(t => t.in_scope && t.hold);
  for (const item of open) {
    const id = item.assignee_id ?? "";
    if (!assignments.has(id)) assignments.set(id, []);
    assignments.get(id)!.push(item);
  }
  const filter = owner !== undefined && assignments.has(owner) ? owner : undefined;
  const held = tickets.filter(t => t.hold);
  const checks = held.filter(t => t.check);
  const reports = tickets.filter(t => t.duplicate_of.length);
  const handoff = supportHandoff(review, sprint);
  const reply = replyTo || reports[0]?.key;
  const teamMembers = new Map(members.filter(m => m.is_active).map(m => [m.user_id, m.display_name || m.email]));
  for (const { assignee_id: id } of tickets) {
    if (id && !names.has(id) && resolveIssueMemberName(id, names) === id) teamMembers.set(id, id);
  }
  const start = (mode: "hold" | "go" | "support") => {
    setDialog({ mode, stamp: review.stamp });
    setNote("");
    setReplyTo("");
    setClipboardError(false);
  };
  const close = () => setDialog(undefined);
  const save = async (customer = false) => {
    if (!dialog || changed || busy || saving) return;
    setSaving(true);
    try {
      if (dialog.mode === "support") {
        const fresh = await workBoard.releaseReview(tenant, project.key, sprint.id);
        update(fresh);
        if (fresh.stamp !== dialog.stamp) return;
        const copy = customer ? customerReply(fresh, reply) : supportHandoff(fresh, sprint);
        if (!copy) return;
        try { await navigator.clipboard.writeText(copy); }
        catch { setClipboardError(true); return; }
        pushToast({ tone: "ok", title: customer ? "Reply copied" : "Support handoff copied" });
      } else {
        const approved = dialog.mode === "go";
        update(await workBoard.decideRelease(tenant, project.key, sprint.id,
          { stamp: dialog.stamp, approved, reason: note.trim() }));
        pushToast({ tone: "ok", title: approved ? "Release approved" : "Release held" });
      }
      close();
    } catch (error) {
      reportApiError("Review release", error);
      refresh();
    } finally { setSaving(false); }
  };
  const member = (id: string | null) => resolveIssueMemberName(id, names);
  const group = (title: string, all: ReleaseTicket[]) => {
    const rows = filter === undefined ? all : all.filter(row => assignments.get(filter)?.includes(row));
    if (!rows.length) return null;
    return <section className="release-group">
      <h3>{title} <span>{rows.length}</span></h3>
      {rows.map(row => {
        const state = row.resolution ? RESOLUTION_LABELS[row.resolution] : formatIssueStatusLabel(row.status, statusNames);
        const action = row.hold === "Work open" ? state : row.hold && row.duplicate_of.length
          ? "Review duplicate" : row.hold ?? (row.verified_by ? "Passed · " + row.verified_by : state);
        const addCheck = positiveResolution(row.resolution) && !row.check && !row.duplicate_of.length;
        const related = [
          row.parent && "Subtask of " + row.parent,
          row.duplicate_of.length ? "Follow " + row.duplicate_of.join(", ") : "",
          row.check && row.requires.length ? "Checks " + row.requires.join(", ") : "",
          !row.in_scope && "Outside this sprint",
          row.in_scope && row.due_date && !row.resolution && outsideSprint(row.due_date, sprint)
            && "Due " + formatShortDate(row.due_date) + " · outside sprint",
        ].filter(Boolean).join(" · ");
        return <div key={row.key} className="release-row">
          <button type="button" className="release-ticket" onClick={() => openTicket(row.key)}>
            <span>{row.key}</span> {row.title}{related && <small>{related}</small>}
          </button>
          <div className="release-owner">{member(row.assignee_id)}{row.story_points !== null && <small>{workload([row])}</small>}</div>
          <span className={row.hold && (row.check || row.requires.length) ? "work-hold" : "cell-muted"}>{action}
            {row.verified_at && <small>{time(row.verified_at)}</small>}</span>
          {canWrite && row.in_scope && (!row.resolution || addCheck) && sprint.state !== "completed" &&
            <button type="button" className="btn btn-xs" aria-label={(addCheck ? "Add check for " : "Plan ") + row.key}
              onClick={() => setPlan(row)}>{addCheck ? "+ Check" : "Plan"}</button>}
        </div>;
      })}
    </section>;
  };
  const title = decisionTitle(review);
  const closed = tickets.filter(t => t.in_scope && !t.hold && positiveResolution(t.resolution));
  const headline = held.length ? [countOf(held.length, "blocker"), checks.length ? countOf(checks.length, "check") : "",
    open.length && workload(open) + " open", closed.length && workload(closed) + " done"].filter(Boolean).join(" · ")
    : review.can_go ? "All required work is closed" : "No completed work to release";
  const approval = review.can_go && !latest?.approved;
  return <>
    <div className="release-head"><div>
      <h2>{title}</h2>
      <p>{headline}</p>
    </div>
    <div className="release-actions">
      {canWrite && review.can_decide && tickets.length > 0 && !latest?.approved &&
        <button className="btn btn-primary" disabled={busy} onClick={() => start(approval ? "go" : "hold")}>
          {approval ? "Review for release" : latest ? "Update hold" : "Record hold"}</button>}
      {canWrite && review.can_decide && (approval || latest?.approved) &&
        <button className="btn" disabled={busy} onClick={() => start("hold")}>Record hold</button>}
      {tickets.length > 0 && <button className="btn" disabled={busy} onClick={() => start("support")}>Support handoff</button>}
    </div></div>
    {sprint.state === "active" && !review.can_decide && <p>Decision by {project.lead_id ? member(project.lead_id) : "the project lead"} or an administrator.</p>}
    {decisions.length > 0 && <section className="release-history">
      {changes.length > 0 && <p className="work-hold">{changes.join(" · ")}</p>}
      {decisions.map((d, index) => <details key={d.at + index}>
        <summary>{index || changes.length ? "Earlier " : ""}{d.approved ? "Go" : "Hold"} · {d.by} · {time(d.at)}</summary>
        <p>{d.reason}</p>
        {d.tickets.map(row => <small key={row.key}>{row.key} · {row.title} · {member(row.assignee_id)} · {row.hold ??
          (row.resolution ? RESOLUTION_LABELS[row.resolution] : formatIssueStatusLabel(row.status, statusNames))}
          {row.verified_by && " · Verified by " + row.verified_by}</small>)}
      </details>)}
    </section>}
    {!!assignments.size && <div className="release-load">
      <button className="filter-chip" aria-pressed={filter === undefined} onClick={() => setOwner(undefined)}>All work</button>
      {[...assignments].map(([id, rows]) => <button className="filter-chip" key={id} aria-pressed={id === filter}
        onClick={() => setOwner(filter === id ? undefined : id)}>{member(id)} · {workload(rows)}</button>)}
    </div>}
    {group("Verification", tickets.filter(t => t.check))}
    {group("Work to finish", tickets.filter(t => t.hold && !t.check && !t.duplicate_of.length))}
    {group("Linked reports", tickets.filter(t => !t.check && t.duplicate_of.length))}
    {group("Completed", closed.filter(t => !t.check && !t.duplicate_of.length))}
    {group("Outside this release", tickets.filter(t => !t.hold && !t.check && !t.duplicate_of.length &&
      (!t.in_scope || !positiveResolution(t.resolution))))}
    {plan && <ReleasePlan {...{ tenant, ticket: plan, sprint, sprints, refresh }} close={() => setPlan(undefined)}
      names={teamMembers} />}
    {dialog && <DrawerModal open onClose={close} title={dialog.mode === "support" ? "Support handoff" :
      dialog.mode === "go" ? "Approve release" : "Hold release"} subtitle={sprint.name}>
      <div className="work-detail release-form">
        {changed ? <div role="alert"><p>The release changed. Review the current tickets first.</p>
          <button className="btn" onClick={close}>Review changes</button></div>
        : dialog.mode === "support" ? <>
          <p className="release-copy">{handoff}</p>
          {clipboardError && <p role="alert">Select and copy the handoff above.</p>}
          <button className="btn btn-primary" disabled={busy || saving} onClick={() => void save()}>Copy for support</button>
          {!!reports.length && <section className="work-detail work-line">
            <label>Customer reply
              <select className="select" value={reply} onChange={e => setReplyTo(e.target.value)}>
                {reports.map(t => <option key={t.key} value={t.key}>{t.key}</option>)}
              </select>
            </label>
            <p className="release-reply">{customerReply(review, reply)}</p>
            <button className="btn" disabled={busy || saving} onClick={() => void save(true)}>Copy customer reply</button>
          </section>}
        </> : <>
          <h3>{headline}</h3>
          <div className="release-history">
            {tickets.filter(t => t.in_scope || t.hold).map(t => <small key={t.key}>
              {t.key} · {t.title} · {t.hold ?? (t.resolution && RESOLUTION_LABELS[t.resolution])}
              {t.verified_by && " · Verified by " + t.verified_by}</small>)}
          </div>
          <label>{dialog.mode === "go" ? "Reason for approval" : "What needs to change?"} · Internal only
            <textarea className="textarea" rows={3} value={note} onChange={e => setNote(e.target.value)} required />
          </label>
          <button className="btn btn-primary" disabled={!note.trim() || busy || saving} onClick={() => void save()}>
            {dialog.mode === "go" ? "Approve release" : "Confirm hold"}
          </button>
        </>}
      </div>
    </DrawerModal>}
  </>;
}
