import { useState } from "react";
import type { IssueSprint, ReleaseReview, ReportFollowUp } from "../../api/issuesClient";
import { DrawerModal } from "../../components/DrawerModal";
import { countOf, formatShortDate, localIsoDate, todayIsoDate } from "../../lib/format";
import { useAppState } from "../../state/AppStateContext";
import { currentDecision, customerReply, followUpLabel, outcomeLabel, rollout, validPublicVersion } from "./release";
import { workBoard } from "./work";

type Context = {
  tenant: string; sprint: IssueSprint; review: ReleaseReview; busy: boolean; canWrite: boolean;
  update: (review: ReleaseReview) => void; openTicket: (key: string) => void;
  member: (id: string | null) => string; refresh: () => void;
};
type Editor = { stamp: string; reply?: ReportFollowUp };
const channels = { email: "Email", phone: "Phone", ticket: "Support ticket", chat: "Chat", other: "Other" } as Record<string, string>;
const priority = ["correction", "ready", "waiting", "answered", "corrected"];
const when = (date: string) => formatShortDate(date, true);
const recordedAt = (at: string) => new Date(at).toLocaleString("en-US", {
  year: "numeric", month: "short", day: "numeric", hour: "numeric", minute: "2-digit", timeZoneName: "short",
});

export function ReportHistory({ reply }: { reply: ReleaseReview["delivery"]["replies"][number] }) {
  return <div>
    <p><strong>{reply.report} · {reply.correction ? "Correction" : "Reply"} by {channels[reply.channel].toLowerCase()} · {when(reply.date)}</strong></p>
    <p>{reply.note}</p>
    <small>Recorded by {reply.by} · {recordedAt(reply.at)}</small>
  </div>;
}

export function ReleaseDelivery(props: Context) {
  const { review, openTicket, canWrite, busy, member } = props;
  const [editor, setEditor] = useState<Editor>();
  const { reports, deployments, replies, can_record, can_reply } = review.delivery;
  const latest = rollout(review);
  const go = currentDecision(review)?.approved && review.can_go;
  if (!go && !deployments.length) return null;
  const queue = [...reports].filter(r => r.eligible || r.state !== "waiting")
    .sort((a, b) => priority.indexOf(a.state) - priority.indexOf(b.state));
  const due = queue.filter(r => r.state === "ready").length;
  const corrections = queue.filter(r => r.state === "correction").length;
  const waiting = queue.filter(r => r.state === "waiting").length;
  const title = latest ? "Customer follow-up" : go ? "Awaiting deployment" : "Availability needs a new decision";
  const summary = [corrections && countOf(corrections, "correction") + " due",
    due && countOf(due, "reply", "replies") + " due", waiting && waiting + " waiting"].filter(Boolean).join(" · ");
  const byKey = new Map(review.tickets.map(t => [t.key, t]));
  return <section className="release-delivery">
    <div className="release-head">
      <div><h3>{title}</h3>
        <p>{summary || (queue.length ? "Up to date" : "No linked customer reports")}</p>
      </div>
      {can_record && canWrite && <button className={latest ? "btn" : "btn btn-primary"} disabled={busy}
        onClick={() => setEditor({ stamp: review.stamp })}>Record deployment</button>}
    </div>
    {!!queue.length && <div className="release-group">
      {queue.map(row => {
        const { report, state, fix } = row;
        const item = byKey.get(report);
        const due = state === "correction" || state === "ready";
        const done = [...replies].reverse().find(r => r.report === report);
        return <div key={report} className="release-row">
          <button type="button" className="release-ticket" onClick={() => openTicket(report)}>
            <span>{report}</span> {item?.title ?? "Earlier report"}
            {fix !== report && <small>Duplicate of {fix}</small>}
          </button>
          <div className="release-owner">{item && member(item.assignee_id)}</div>
          <span className={state === "correction" ? "work-hold" : due ? "delivery-due" : "cell-muted"}>
            {followUpLabel(state)}
            {done && <small>{done.by} · {when(done.date)}</small>}
          </span>
          {due && can_reply && canWrite && <button className="btn btn-xs" disabled={busy}
            aria-label={"Follow up " + report} onClick={() => setEditor({ stamp: review.stamp, reply: row })}>Follow up</button>}
        </div>;
      })}
    </div>}
    {!!deployments.length && <details className="release-history">
      <summary>Deployment and reply history · {deployments.length + replies.length}</summary>
      {deployments.map((d, i) => {
        const decision = review.decisions[review.decisions.length - d.decision];
        return <div className="delivery-event" key={i}>
          <strong>{outcomeLabel(d.outcome)} · {d.version} · {when(d.date)}</strong>
          <small>Go by {decision.by} · {recordedAt(decision.at)}</small>
          <p>{d.scope} · {d.evidence}</p>
          <small>{d.reports.length ? "Covered " + d.reports.join(", ") : "No reports covered"} · Recorded by {d.by} · {recordedAt(d.at)}</small>
          {replies.filter(r => r.deployment === i + 1).map((reply, j) => <ReportHistory key={j} reply={reply} />)}
        </div>;
      })}
    </details>}
    {editor && <DeliveryEditor {...props} editor={editor} close={() => setEditor(undefined)} />}
  </section>;
}

function DeliveryEditor({ tenant, sprint, editor, review, busy, close, update, refresh }: Context & {
  editor: Editor; close: () => void;
}) {
  const { pushToast, reportApiError } = useAppState();
  const { stamp, reply } = editor;
  const current = rollout(review);
  const { deployments, reports, replies } = review.delivery;
  const [version, setVersion] = useState(current?.version ?? "");
  const [date, setDate] = useState(() => todayIsoDate());
  const [outcome, setOutcome] = useState("");
  const [scope, setScope] = useState("");
  const [checked, setChecked] = useState<string[]>([]);
  const [channel, setChannel] = useState("");
  const [confirmed, setConfirmed] = useState(false);
  const [note, setNote] = useState("");
  const [saving, setSaving] = useState(false);
  const [copyError, setCopyError] = useState(false);
  const partial = outcome === "partial";
  const eligible = reports.filter(r => r.eligible);
  const covered = outcome === "full" ? eligible.map(r => r.report) : partial ? checked : [];
  const dateFloor = [deployments.at(-1)?.date ?? "", ...replies.filter(r => !reply || r.report === reply.report).map(r => r.date),
    !reply ? localIsoDate(new Date(review.decisions[0].at)) : ""].sort().at(-1);
  const changed = stamp !== review.stamp;
  const ready = !!note.trim() && (reply ? confirmed && !!channel : !!outcome && validPublicVersion(version.trim()) && !!scope.trim());
  const save = async (copy: boolean) => {
    if (saving || busy || changed || (!copy && !ready)) return;
    setSaving(true);
    const project = sprint.project_key;
    try {
      if (copy && reply) {
        const fresh = await workBoard.releaseReview(tenant, project, sprint.id);
        update(fresh);
        if (fresh.stamp !== stamp) return;
        const message = customerReply(fresh, reply.report);
        if (!message) return;
        try { await navigator.clipboard.writeText(message); }
        catch { setCopyError(true); return; }
        pushToast({ tone: "ok", title: "Reply copied" });
        return;
      }
      const result = reply
        ? await workBoard.recordReleaseReply(tenant, project, sprint.id,
          { stamp, report: reply.report, date, channel, note, confirmed })
        : await workBoard.recordDeployment(tenant, project, sprint.id,
          { stamp, version: version.trim(), date, scope, outcome, reports: covered, evidence: note });
      update(result);
      if (reply) pushToast({ tone: "ok", title: "Recorded reply for " + reply.report });
      close();
    } catch (error) {
      reportApiError(copy ? "Copy reply" : reply ? "Record reply" : "Record deployment", error);
      refresh();
    } finally { setSaving(false); }
  };
  const title = reply ? (reply.state === "correction" ? "Correct " : "Follow up ") + reply.report : "Record deployment";
  const detail = reply && review.tickets.find(t => t.key === reply.report);
  return <DrawerModal open title={title} subtitle={detail?.title ?? sprint.name} onClose={close}>
    {changed ? <div role="alert" className="work-detail">
      <p>The release changed. Review the current reports first.</p>
      <button className="btn" onClick={close}>Review changes</button>
    </div> : <form className="work-form release-form" onSubmit={e => { e.preventDefault(); void save(false); }}>
      {reply ? <>
        <p className="delivery-draft">{customerReply(review, reply.report)}</p>
        <button type="button" className="btn" disabled={busy || saving} onClick={() => void save(true)}>Copy customer reply</button>
        {copyError && <p role="alert">Select the reply above to copy it.</p>}
        <label>How did you reply?
          <select className="select" required value={channel} onChange={e => setChannel(e.target.value)}>
            <option value="">Choose a channel</option>
            {Object.entries(channels).map(([id, name]) => <option value={id} key={id}>{name}</option>)}
          </select>
        </label>
      </> : <>
        <label>Result
          <select className="select" value={outcome} required onChange={e => { setOutcome(e.target.value); setChecked([]); }}>
            <option value="">Choose a result</option>
            <option value="full">Fully deployed</option>
            <option value="partial">Partial rollout</option>
            <option value="failed">Deployment failed</option>
            <option value="withdrawn">Withdrawn</option>
          </select>
        </label>
        <label>Public version
          <input className="input" required maxLength={48} placeholder="2.4.8" value={version} onChange={e => setVersion(e.target.value)} />
          {version && !validPublicVersion(version.trim()) && <small>Use digits and dots, for example 2.4.8.</small>}
        </label>
      </>}
      <label>{reply ? "Reply date" : "Deployment date"}
        <input type="date" className="input" required value={date} min={dateFloor} max={todayIsoDate()} onChange={e => setDate(e.target.value)} />
      </label>
      {!reply && <>
        <label>Who was affected? · Internal
          <input className="input" value={scope} required maxLength={500} placeholder="Accounts, devices or regions"
            onChange={e => setScope(e.target.value)} />
        </label>
        {eligible.length > 0 && partial && <fieldset className="delivery-covered">
          <legend>Reports covered now</legend>
          {eligible.map(r => <label key={r.report} className="delivery-confirm">
            <input type="checkbox" checked={checked.includes(r.report)} onChange={e =>
              setChecked(e.target.checked ? [...checked, r.report] : checked.filter(k => k !== r.report))} />
            <span>{r.report} · {review.tickets.find(t => t.key === r.report)?.title}</span>
          </label>)}
        </fieldset>}
        {outcome === "full" && !!covered.length && <p>Confirms availability for {covered.join(", ")}.</p>}
        {outcome && !!replies.length && reports.some(r => r.state === "answered" && !covered.includes(r.report)) &&
          <p className="work-hold">Customers who lose coverage will need a correction.</p>}
      </>}
      <label>{reply ? "What did you tell them? · Internal" : "Evidence · Internal"}
        <textarea className="textarea" required rows={3} maxLength={2000} value={note} onChange={e => setNote(e.target.value)}
          placeholder={reply ? "Reply summary or reference" : "Verification result or deployment log reference"} />
      </label>
      {reply && <label className="delivery-confirm"><input type="checkbox" checked={confirmed}
        onChange={e => setConfirmed(e.target.checked)} required /> I already replied to this report.</label>}
      <button type="submit" className="btn btn-primary" disabled={busy || saving || !ready}>
        {reply ? "Record reply" : "Save deployment"}</button>
    </form>}
  </DrawerModal>;
}
