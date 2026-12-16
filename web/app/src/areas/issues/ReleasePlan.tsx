import { useState } from "react";
import type { IssueSprint, ReleaseTicket } from "../../api/issuesClient";
import { DrawerModal } from "../../components/DrawerModal";
import { formatShortDate } from "../../lib/format";
import { useAppState } from "../../state/AppStateContext";
import { resolveIssueMemberName } from "./issueLabels";
import { outsideSprint } from "./release";
import { workBoard } from "./work";

export function ReleasePlan({ tenant, ticket, sprint, sprints, names, close, refresh }: {
  tenant: string; ticket: ReleaseTicket; sprint: IssueSprint; sprints: IssueSprint[];
  names: Map<string, string>; close: () => void; refresh: () => void;
}) {
  const { reportApiError, pushToast } = useAppState();
  const [owner, setOwner] = useState(ticket.assignee_id ?? "");
  const [due, setDue] = useState(ticket.due_date ?? "");
  const [target, setTarget] = useState(sprint.id);
  const [check, setCheck] = useState("");
  const [add, setAdd] = useState(!!ticket.resolution);
  const [busy, setBusy] = useState(false);
  const dest = sprints.find(s => s.id === target);
  const conflict = outsideSprint(due, dest);
  const changed = owner !== (ticket.assignee_id ?? "") || due !== (ticket.due_date ?? "") || target !== sprint.id;
  const submit = async () => {
    setBusy(true);
    try {
      if (add) {
        const created = await workBoard.createIssue(tenant, {
          project_key: sprint.project_key, sprint_id: sprint.id, title: check.trim(),
          issue_type: "task", assignee_id: owner || null, due_date: due || null, labels: ["qa"],
          initial_links: [{ kind: "issue", relation: "is_blocked_by", target_key: ticket.key }],
        });
        pushToast({ tone: "ok", title: "Added " + created.issue.key + " to check " + ticket.key });
      } else {
        await workBoard.updateIssue(tenant, ticket.key, {
          expected_version: ticket.version,
          ...(owner !== (ticket.assignee_id ?? "") && { assignee_id: owner || null }),
          ...(due !== (ticket.due_date ?? "") && { due_date: due || null }),
          ...(target !== sprint.id && { sprint_id: target || null }),
        });
        pushToast({ tone: "ok", title: ticket.key + " · " + (dest?.name ?? "Backlog") +
          (due ? " · Due " + formatShortDate(due) : "") });
      }
      close();
    } catch (error) {
      reportApiError(add ? "Add verification" : "Replan " + ticket.key, error);
    } finally {
      setBusy(false);
      refresh();
    }
  };
  return <DrawerModal open width="sm" title={add ? "Add verification" : "Plan " + ticket.key}
    subtitle={ticket.title} onClose={close}>
    <form className="work-form release-form" onSubmit={event => { event.preventDefault(); void submit(); }}>
      {!ticket.resolution && !ticket.check && !ticket.duplicate_of.length && <div className="segmented">
        <button type="button" className={!add ? "active" : ""} aria-pressed={!add} onClick={() => setAdd(false)}>Replan work</button>
        <button type="button" className={add ? "active" : ""} aria-pressed={add} onClick={() => {
          setAdd(true); setTarget(sprint.id); setDue(sprint.end_date ?? "");
        }}>Add verification</button>
      </div>}
      {add ? <>
        <label>What must pass?
          <input className="input" required maxLength={240} value={check} onChange={event => setCheck(event.target.value)} />
        </label>
        <p>Verify {ticket.key} in {sprint.name}. Record the test and result before approving the release.</p>
      </> : <label>Sprint
        <select className="select" value={target} onChange={event => setTarget(event.target.value)}>
          {sprints.filter(s => s.state !== "completed").map(s => <option key={s.id} value={s.id}>{s.name}</option>)}
          <option value="">Backlog</option>
        </select>
      </label>}
      <label>{add ? "Tester" : "Owner"}
        <select className="select" value={owner} onChange={event => setOwner(event.target.value)}>
          <option value="">Unassigned</option>
          {owner && !names.has(owner) && <option value={owner}>{resolveIssueMemberName(owner, names)}</option>}
          {[...names].map(([id, name]) => <option value={id} key={id}>{name}</option>)}
        </select>
      </label>
      <label>Due date<input type="date" className="input" value={due} onChange={event => setDue(event.target.value)} /></label>
      {conflict && <section className="work-detail">
        <strong className="work-hold">Due {formatShortDate(due)}, outside {dest?.name}</strong>
        <p>{dest?.start_date && formatShortDate(dest.start_date)} – {dest?.end_date && formatShortDate(dest.end_date)}</p>
        {dest?.end_date && <button type="button" className="btn" onClick={() => setDue(dest.end_date!)}>
          Move due date to {formatShortDate(dest.end_date)}</button>}
      </section>}
      {ticket.check && target !== sprint.id && ticket.requires.length > 0 &&
        <p>This check still applies to {ticket.requires.join(", ")} after the move.</p>}
      <button type="submit" className="btn btn-primary" disabled={busy || (add ? !check.trim() : !changed)}>
        {add ? "Create check" : conflict ? "Save with due date " + formatShortDate(due) : "Save plan"}
      </button>
    </form>
  </DrawerModal>;
}
