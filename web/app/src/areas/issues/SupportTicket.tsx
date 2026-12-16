import { useState, type ReactNode } from "react";
import type { IssueDetail, RecordContactRequest } from "../../api/issuesClient";
import { formatLocalTimestamp } from "../../lib/format";
import { followUp, supportLog, type Contact, type ContactKind } from "./support";
import { contactTime, PromiseTime, useClock, WaitingTime } from "./SupportDesk";

export function localInput(instant: Date) {
  return new Date(instant.getTime() - instant.getTimezoneOffset() * 60000).toISOString().slice(0, 16);
}

const saved: Record<ContactKind, string> = {
  plan: "Scheduled follow-up", reply: "Contact recorded", ask: "Asked if it helped", withdraw: "Follow-up withdrawn",
};

interface ContactFormProps {
  action: ContactKind; prior?: Contact;
  version: number; busy: boolean;
  save: (request: RecordContactRequest) => Promise<boolean>;
  close: () => void;
}

function ContactForm({ action, prior, version, busy, save, close }: ContactFormProps) {
  const planning = action === "plan";
  const [expected] = useState(version);
  const [next, setNext] = useState(planning);
  const [plan, setPlan] = useState(planning ? prior?.next_step || "" : "");
  const [when, setWhen] = useState(() => localInput(new Date(planning && prior?.next_at || Date.now() + 3600000)));
  const [note, setNote] = useState("");
  const stale = expected !== version;
  const tomorrow = new Date();
  tomorrow.setDate(tomorrow.getDate() + 1);
  tomorrow.setHours(9, 0, 0, 0);
  const date = new Date(when);
  const validTime = !Number.isNaN(date.getTime()) && localInput(date) === when;
  const needsNote = !planning || !!prior;
  const ready = !busy && !stale && (!next || (validTime && plan.trim())) && (!needsNote || note.trim());
  const submit = planning ? prior ? "Change follow-up" : "Schedule follow-up" :
    action === "withdraw" ? "Withdraw follow-up" : action === "ask" ? "Record check-in" : "Record contact";
  return <form className="work-form support-contact" onSubmit={async event => {
    event.preventDefault();
    if (!ready) return;
    const ok = await save({ action, expected_version: expected, note: note.trim() || undefined,
      next_at: next ? date.toISOString() : undefined, next_step: next ? plan.trim() : undefined });
    if (ok) close();
  }}>
    {needsNote && <label>
      {action === "ask" ? "How did you ask whether it helped?" : action === "reply" ? "What did you tell the customer?" :
        planning ? "Why is the follow-up changing?" : "Why is this contact no longer needed?"}
      <textarea autoFocus className="textarea" required rows={2} value={note} maxLength={2000} onChange={e => setNote(e.target.value)} />
    </label>}
    {!planning && action !== "withdraw" && <label className="support-next">
      <input type="checkbox" checked={next} onChange={e => setNext(e.target.checked)} /> Schedule the next contact
    </label>}
    {next && <>
      <label>What did you promise?
        <input className="input" autoFocus={!needsNote} required maxLength={400} value={plan} onChange={e => setPlan(e.target.value)} />
      </label>
      <label>Contact by
        <input className="input" type="datetime-local" required value={when} onChange={e => setWhen(e.target.value)} />
      </label>
      <div className="drawer-actions-row">
        <button type="button" className="btn-link" onClick={() => setWhen(localInput(new Date(Date.now() + 3600000)))}>In an hour</button>
        <button type="button" className="btn-link" onClick={() => setWhen(localInput(tomorrow))}>Tomorrow at 9</button>
        {validTime && date.getTime() < Date.now() && <small className="work-hold">Already overdue</small>}
      </div>
    </>}
    <small>Internal record only. {prior && !planning && action !== "withdraw"
      ? "This completes the current promise. " : ""}No message will be sent.</small>
    {stale && <p className="work-hold" role="alert">This ticket changed. Cancel and review the latest contact first.</p>}
    <div className="drawer-actions-row">
      <button type="submit" className="btn btn-primary" disabled={!ready}>{submit}</button>
      <button type="button" className="btn" disabled={busy} onClick={close}>Cancel</button>
    </div>
  </form>;
}

type Props = {
  detail: IssueDetail; owner: ReactNode; controls: ReactNode; blockers: ReactNode;
  busy: boolean; canRecord: boolean;
  save: ContactFormProps["save"]; clearPrompt: () => void;
};

export function SupportTicket({ detail, owner, blockers, controls, busy, canRecord, save, clearPrompt }: Props) {
  const [mode, setMode] = useState<ContactKind>();
  const now = useClock();
  const { issue, comments } = detail;
  const row = followUp(issue, now);
  const { message, promise } = row;
  const history = supportLog(issue);
  const recent = [...history].reverse().find(c => c.kind === "reply" || c.kind === "ask");
  const choose = (action: ContactKind) => { clearPrompt(); setMode(action); };
  const notes = new Map(comments.map(c => [c.id, c]));
  const linked = new Set(history.map(c => c.commentId));
  const proof = (step?: Contact) => step?.commentId ? notes.get(step.commentId)?.body : step?.note;
  const current = [...history].reverse().find(c => c.commentId);
  const evidence = proof(current);
  const canAsk = issue.status === "follow_up";
  return <>
    <div className="work-row">
      <div className="support-message">
        <strong>{row.label}</strong>
        <WaitingTime row={row} now={now} />
      </div>
      {owner}
    </div>
    {blockers}
    {message ? <div className="support-message">
      <strong>Private inbox · Request #{message.request}</strong>
      <small>Received {formatLocalTimestamp(new Date(message.opened * 1000).toISOString())}</small>
      {message.release && <span>Version {message.release} · {message.reached ? "Delivery verified" : "Delivery unverified"}</span>}
      {message.follow_up && <span className="work-hold">A customer reply is waiting in the private inbox.</span>}
    </div> : issue.description && <p>{issue.description}</p>}
    {evidence && <div className="work-note">
      <small>{current?.action} · {current?.by}</small>
      <p>{evidence}</p>
    </div>}
    {promise && <div className="support-message support-planned">
      <div className="work-row">
        <PromiseTime row={row} now={now} />
        {row.late && row.due && <small>{contactTime(row.due, now)}</small>}
      </div>
      <span>{promise.next_step}</span>
      <small>Promised by {promise.by}</small>
    </div>}
    {recent && <div className="support-message">
      <small>{recent.kind === "ask" ? "Asked if it helped" : "Last contact"} · {recent.by} · {formatLocalTimestamp(recent.at)}</small>
      <span>{recent.note}</span>
    </div>}
    {mode && canRecord && !row.closed ?
      <ContactForm action={mode} prior={promise} version={issue.version} busy={busy} save={save} close={() => setMode(undefined)} /> : <>
      {canRecord && !row.closed && <div className="drawer-actions-row support-record">
        <button type="button" className="btn" disabled={busy} onClick={() => choose(canAsk ? "ask" : "reply")}>
          {canAsk ? "Record check-in" : "Record contact"}
        </button>
        <button type="button" className="btn-link" disabled={busy} onClick={() => choose("plan")}>
          {promise ? "Reschedule" : "Plan follow-up"}
        </button>
        {promise && <button type="button" className="btn-link" disabled={busy} onClick={() => choose("withdraw")}>Withdraw</button>}
      </div>}
      {controls}
    </>}
    {!!(history.length || comments.length) && <details className="support-history">
      <summary>Contact history and notes</summary>
      {[...[...history].reverse().map(h => ({ at: h.at, by: h.by, label: h.kind === "stage" || h.kind === "visit" ? h.action : saved[h.kind],
        body: proof(h), next: h.next_at && h.next_step + " · " + formatLocalTimestamp(h.next_at) })),
        ...comments.filter(c => !linked.has(c.id)).map(c => ({ at: c.created_at, by: c.author_name, label: c.internal_only ? "Internal note" : "Comment",
          body: c.body, next: undefined }))].sort((a,b) => Date.parse(b.at) - Date.parse(a.at)).map((entry,i) =>
        <div className="support-message" key={i}>
          <small>{entry.label} · {entry.by} · {formatLocalTimestamp(entry.at)}</small>
          {entry.body && <p>{entry.body}</p>}
          {entry.next && <p>{entry.next}</p>}
        </div>)}
    </details>}
  </>;
}
