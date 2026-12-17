import { useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { formatApiError } from "../../api/client";
import { emitNavHints } from "../../lib/navHints";
import { ReceiveFrame, type ReceiverProps } from "../../receive/frame";
import { useAppState } from "../../state/AppStateContext";
import type { FollowUp } from "./followUpWork";
import { formatIssueStatusLabel, followsPreset } from "./issueLabels";
import { workBoard } from "./work";

const ticketKey = (reference: string) => /^[A-Z][A-Z0-9]{1,9}-\d+$/i.test(reference.trim()) ? reference.trim().toUpperCase() : "";

/** The note as the ticket's history records it. */
const contactNote = (note: FollowUp) => [
  note.reply.trim(),
  note.previous.trim() && "Previous check: " + note.previous.trim(),
  note.next.trim() && "Next step: " + note.next.trim(),
].filter(Boolean).join("\n\n");

/**
 * Brings a follow-up note onto its support ticket. On an open ticket the customer's reply is
 * recorded as contact; a closed one is reopened first when that was the decision, and otherwise
 * keeps the note as a comment. A note for a ticket this workspace doesn't have becomes a new
 * ticket on the support board.
 */
export function FollowUpReceiver({ work, tenant, company, finish }: ReceiverProps<FollowUp>) {
  const { navigate } = useAppState();
  const client = useQueryClient();
  const note = work.draft;
  const key = ticketKey(note.ticket);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const ticket = useQuery({
    queryKey: ["issues-detail", tenant, key], queryFn: () => workBoard.getIssue(tenant, key), enabled: Boolean(key), retry: false,
  });
  const projects = useQuery({
    queryKey: ["issues", tenant, "projects"], queryFn: () => workBoard.listProjects(tenant), retry: false,
    enabled: !key || ticket.isError,
  });
  const found = ticket.data;
  const board = projects.data?.find(project =>
    project.company === company.code && !project.archived && followsPreset(project.workflow, "support"));
  const closed = found?.issue.status_category === "done";
  const reopen = closed && note.decision === "Reopen" ? found?.allowed_transitions.find(transition => transition.name === "Reopen") : undefined;

  async function bringIn() {
    if (busy || (!found && !board)) return;
    setBusy(true);
    setError("");
    try {
      let issue;
      if (found && closed && !reopen) {
        issue = found.issue;
        await workBoard.addComment(tenant, issue.key, { body: contactNote(note) });
      } else if (found) {
        issue = found.issue;
        if (reopen) {
          issue = (await workBoard.transitionIssue(tenant, issue.key, {
            expected_version: issue.version, action: reopen.name, comment: note.reply.trim(),
          })).issue;
        }
        issue = (await workBoard.recordContact(tenant, issue.key, {
          expected_version: issue.version, action: "reply", note: contactNote(note),
        })).issue;
      } else {
        issue = (await workBoard.createIssue(tenant, {
          project_key: board!.key, title: note.ticket.trim() + " follow-up", description: contactNote(note),
        })).issue;
      }
      await client.invalidateQueries({ queryKey: ["issues", tenant] });
      emitNavHints({ "bomcad.issues.focusProjectKey": issue.project_key, "bomcad.issues.focusIssueKey": issue.key });
      navigate("work.issues");
      finish();
    } catch (err) {
      setError(formatApiError(err).message);
      setBusy(false);
    }
  }

  const looking = (key && ticket.isPending) || ((!key || ticket.isError) && projects.isPending);
  return <ReceiveFrame busy={busy} actions={(found || board) &&
    <button type="button" className="btn btn-primary" disabled={busy || Boolean(looking)} onClick={() => void bringIn()}>
      {busy ? "Saving…" : !found ? "Create ticket" : reopen ? "Reopen and record" : closed ? "Add to ticket" : "Record follow-up"}
    </button>}>
    <section className="receive-summary" aria-label="Follow-up note">
      <h3>{note.ticket.trim() || "Untitled"} follow-up</h3>
      <p className="cell-muted">{note.decision}{note.next ? " · " + note.next : ""}</p>
      <p>{note.reply}</p>
    </section>
    {looking ? <p role="status">Finding {key || "the support board"}…</p>
      : found ? <p>{found.issue.key} · {found.issue.title} · {formatIssueStatusLabel(found.issue.status)}</p>
      : board ? <p>{note.ticket.trim() || "This ticket"} isn’t in {company.name}. It becomes a new ticket on {board.name}.</p>
      : <p role="alert">Add a customer support board in Tickets to bring follow-ups in.</p>}
    {error && <p role="alert">{error}</p>}
  </ReceiveFrame>;
}
