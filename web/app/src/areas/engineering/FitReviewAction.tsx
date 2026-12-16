import { useEffect, useRef, useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { formatApiError } from "../../api/client";
import { inBrowserSample } from "../../lib/browserSample";
import { emitNavHints } from "../../lib/navHints";
import { useAppState, useCapabilities } from "../../state/AppStateContext";
import { projectMembers, workBoard } from "../issues/work";
import { engineeringProject } from "../issues/StudyReview";
import { isReviewWorkflow } from "../issues/engineeringReview";
import { fitError, type FitReview, type FitVerification } from "../issues/fitReview";
import { gapText } from "./revisionAnalysis";
import type { Correction } from "./fitComparison";

function Request({ measured, onClose }: { measured: FitVerification; onClose: () => void }) {
  const { activeTenant: tenant, activeCompany: company, authUser, navigate } = useAppState();
  const client = useQueryClient();
  const { baseline: earlier, candidate: later } = measured;
  const [minimum, setMinimum] = useState(() => {
    const gap = Number(earlier.clearance_mm?.toFixed(3));
    return gap > 0 ? String(gap) : "";
  });
  const [reviewer, setReviewer] = useState("");
  const [note, setNote] = useState("");
  const [error, setError] = useState("");
  const [busy, setBusy] = useState(false);
  const projects = useQuery({
    queryKey: ["issues", tenant, "projects"], queryFn: () => workBoard.listProjects(tenant), retry: false,
  });
  const team = useQuery({
    queryKey: ["tenant-members", tenant], queryFn: () => projectMembers(tenant), retry: false,
  });
  const panel = useRef<HTMLDivElement>(null);
  useEffect(() => {
    if (!team.isPending) panel.current?.scrollIntoView({ block: "nearest" });
  }, [team.isPending]);
  const project = projects.data?.find(p => p.company === company && !p.archived && isReviewWorkflow(p.workflow));
  const members = team.data?.members.filter(m => m.is_active &&
    (!m.allowed_companies.length || m.allowed_companies.includes(company))) ?? [];
  const me = members.find(m => inBrowserSample ? m.user_id === "You" : m.email === authUser?.email);
  const lead = members.find(m => m.user_id === project?.lead_id);
  const owner = reviewer || lead?.user_id || me?.user_id || project?.lead_id;
  const review: FitReview = { earlier, later, minimum_mm: Number(minimum) };
  const problem = fitError(review);
  async function send() {
    if (busy || problem) return;
    setBusy(true);
    setError("");
    try {
      const board = await engineeringProject(tenant, company);
      const names = later.part.name + " / " + later.neighbor.name;
      const result = await workBoard.createIssue(tenant, {
        project_key: board.key, issue_type: "change_request", assignee_id: owner || board.lead_id,
        title: "Restore clearance · " + names,
        description: note.trim() || "Check the correction against the required clearance of " + minimum + " mm.",
        labels: ["clearance"], custom_fields: { fit_review: review },
      });
      client.setQueryData(["issues-detail", tenant, result.issue.key], result);
      await client.invalidateQueries({ queryKey: ["issues", tenant] });
      onClose();
      emitNavHints({ "bomcad.issues.focusProjectKey": board.key, "bomcad.issues.focusIssueKey": result.issue.key });
      navigate("work.issues");
    } catch (err) {
      setError(formatApiError(err).message);
      setBusy(false);
    }
  }
  return <div className="fit-request" ref={panel}>
    <label>Minimum clearance (mm)
      <input type="number" className="input" autoFocus step="any" min="0" value={minimum}
        onChange={e => setMinimum(e.target.value)} /></label>
    {members.length > 0 && <label>Assign to
      <select className="select" value={owner ?? ""} onChange={e => setReviewer(e.target.value)}>
        {!owner && <option value="">Project lead</option>}
        {members.map(member => <option key={member.user_id} value={member.user_id}>
          {member.display_name || member.email}</option>)}
      </select></label>}
    <label>Note for the reviewer
      <input className="input" value={note} placeholder="Optional" onChange={e => setNote(e.target.value)} /></label>
    <small>{earlier.file} → {later.file}<br />The ticket shares the names, model fingerprints and measurements.
      The files stay where they are.</small>
    {problem && <p role="status">{problem}</p>}
    {error && <p role="alert">{error}</p>}
    <button type="button" className="btn btn-primary" disabled={!!problem || busy || projects.isPending || team.isPending}
      onClick={() => void send()}>{busy ? "Creating…" : "Create review ticket"}</button>
  </div>;
}

export function RequestFitReview({ measured, onClose }: { measured?: FitVerification; onClose: () => void }) {
  const { liveAuthenticated } = useAppState();
  const caps = useCapabilities();
  const [open, setOpen] = useState(false);
  if (!inBrowserSample && (!liveAuthenticated || caps.is_agent || !caps.can_write_draft)) return null;
  return <div className="request-fit-review">
    <button type="button" className="btn-link" aria-expanded={open} onClick={() => setOpen(!open)}>
      {open ? "Cancel request" : "Request fit review"}
    </button>
    {open && (measured ? <Request measured={measured} onClose={onClose} /> :
      <p role="status">Pair two uniquely named solids across both revisions to request a review.</p>)}
  </div>;
}

export function RecordFitReview({ task, measured, reset }: {
  task: Correction;
  measured?: FitVerification;
  reset?: () => void;
}) {
  const [note, setNote] = useState("");
  const message = measured ? fitError(task.review, measured) : "Match the same two named solids from the failed model.";
  return <div className="fit-request">
    {reset ? <button type="button" className="btn" onClick={reset}>Return to ticket pair</button> :
      message ? <p role="alert">{message}</p> : measured && <>
        <strong className="work-state">Meets clearance · {gapText(measured.candidate)}</strong>
        <label>Verification note
          <textarea className="textarea" rows={2} value={note} onChange={e => setNote(e.target.value)} /></label>
        <small>Record these measurements and the new model’s name and fingerprint on {task.key}.</small>
        <button type="button" className="btn btn-primary" disabled={task.busy || !note.trim()}
          onClick={() => task.record(measured, note.trim())}>Record verification</button>
      </>}
  </div>;
}
