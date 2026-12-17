import { useEffect, useRef, useState } from "react";
import { useQuery, useQueryClient, type QueryClient } from "@tanstack/react-query";
import { ArrowUpRight, ClipboardCheck } from "lucide-react";
import type { IssueDetail, IssueLinkTarget, IssueProject, IssueRecord } from "../../api/issuesClient";
import { formatApiError } from "../../api/client";
import { inBrowserSample } from "../../lib/browserSample";
import { emitNavHints } from "../../lib/navHints";
import { useAppState, useCapabilities } from "../../state/AppStateContext";
import type { QuoteStudy } from "../engineering/quoteStudy";
import { changeIdentity, isReviewWorkflow, needsRevision, reviewEntries, reviewMatches, reviewSnapshot, reviewStatus, reviewedStudy, type ReviewEntry } from "./engineeringReview";
import { resolveIssueMemberName } from "./issueLabels";
import { projectMembers, workBoard } from "./work";
import "./studyReview.css";

export { changeIdentity, type StudyEvidence } from "./engineeringReview";

export const reviewSourceKey = (tenant: string, key: string, user: string) => ["review-source", tenant, key, user] as const;

export function useSalesAccess() {
  const { authUser } = useAppState();
  const caps = useCapabilities();
  const permitted = !caps.is_agent && caps.can_write_sales;
  return inBrowserSample ? "sample" : permitted && authUser ? authUser.email : undefined;
}

export const restoreKey = (tenant: string, company: string, bomId: string) =>
  ["restore-study", tenant, company, bomId] as const;

export function prepareReviewInBom(client: QueryClient, study: QuoteStudy, issue: IssueRecord, openPlate = false) {
  const evidence = study.evidence;
  if (!evidence) return false;
  client.setQueryData(restoreKey(study.tenant, study.company, study.bomId), {
    ...study, ticketId: issue.key, feedback: needsRevision(issue) ? reviewEntries(issue).at(-1) : undefined, openPlate,
  });
  emitNavHints({ "bomcad.materials.tab": "change", "bomcad.materials.assembly": study.bomId,
    "bomcad.materials.component": evidence.currentPart });
  return true;
}

export function useRestoredStudy(tenant: string, company: string, bomId: string) {
  const client = useQueryClient();
  const access = useSalesAccess();
  const [source] = useState(() => client.getQueryData<QuoteStudy & { feedback?: ReviewEntry; openPlate?: boolean }>(restoreKey(tenant, company, bomId)));
  useEffect(() => {
    client.removeQueries({ queryKey: restoreKey(tenant, company, bomId) });
  }, [client, tenant, company, bomId]);
  const e = source?.evidence;
  if (!source || !e || source.tenant !== tenant || source.company !== company || source.bomId !== bomId) return;
  const { fromRevision, toRevision, quantity, description, unitPrice, targetMargin, additionalBatchCost, machineTime, ticketId } = source;
  const { currentPart, proposedPart, proposedQty, reason, measurement, layout, plate } = e;
  return { fromRevision, toRevision, quantity, ...(access ? { description, unitPrice, targetMargin, additionalBatchCost, machineTime } : {}), ticketId,
    currentPart, proposedPart, proposedQty, reason, measurement, layout, plate, feedback: source.feedback, openPlate: source.openPlate,
    repeatRequest: e.repeatRequest, revisionOf: source.feedback ? ticketId : e.revisionOf };
}

export async function assemblyReviews(tenant: string, partId: string) {
  const items: IssueRecord[] = [];
  for (;;) {
    const page = await workBoard.listIssues(tenant, {
      issue_type: "change_request", linked_entity_kind: "part", linked_entity_id: partId, offset: items.length, limit: 100,
    });
    items.push(...page.items);
    if (!page.items.length || items.length >= page.total) return items;
  }
}

export async function reviewForStudy(tenant: string, study: QuoteStudy, candidates?: IssueRecord[]): Promise<IssueDetail | undefined> {
  if (tenant !== study.tenant) return;
  const key = study.ticketId || (candidates ?? await assemblyReviews(tenant, study.partId))
    .find(item => reviewMatches(item, study))?.key;
  if (!key) return;
  const detail = await workBoard.getIssue(tenant, key);
  return reviewMatches(detail.issue, study) ? detail : undefined;
}

export function useStudyDecision(tenant: string, study?: QuoteStudy) {
  const client = useQueryClient();
  return useQuery({
    queryKey: ["issues", tenant, "study", study && changeIdentity(study), study?.ticketId],
    queryFn: async () => {
      if (!study) return null;
      const candidates = study.ticketId ? undefined : await client.fetchQuery({
        queryKey: ["issues", tenant, "assembly-reviews", study.partId],
        queryFn: () => assemblyReviews(tenant, study.partId),
        staleTime: 15_000, retry: false,
      });
      return await reviewForStudy(tenant, study, candidates) ?? null;
    },
    placeholderData: previous => previous && study?.ticketId === previous.issue.key && reviewMatches(previous.issue, study)
      ? previous : undefined,
    enabled: !!study && study.tenant === tenant, retry: false, staleTime: 0,
  });
}

function nextProject(projects: IssueProject[]) {
  let key = "ENG";
  for (let suffix = 2; projects.some(p => p.key === key); suffix++) key = "ENG" + suffix;
  return key;
}

export async function engineeringProject(tenant: string, company: string, lead?: string) {
  const projects = await workBoard.listProjects(tenant, true);
  return projects.find(p => !p.archived && p.company === company && isReviewWorkflow(p.workflow))
    ?? await workBoard.createProject(tenant, {
      key: nextProject(projects), name: "Engineering changes", company,
      workflow_preset: "engineering_quality", lead_id: lead || undefined,
    });
}

export async function requestReview(study: QuoteStudy, reason: string, lead?: string, previous?: string) {
  const { tenant, company, partId, partName, fromRevision, toRevision, change, quantity, evidence } = study;
  const project = await engineeringProject(tenant, company, lead);
  const links: IssueLinkTarget[] = [{ kind: "domain_entity", entity_kind: "part", entity_id: partId, label: partName }];
  for (const id of evidence?.workOrders ?? []) links.push({ kind: "domain_entity", entity_kind: "work_order", entity_id: id });
  for (const id of evidence?.salesOrders ?? []) links.push({ kind: "domain_entity", entity_kind: "sales_order", entity_id: id });
  if (previous) links.push({ kind: "issue", relation: "caused_by", target_key: previous });
  return workBoard.createIssue(tenant, {
    project_key: project.key, issue_type: "change_request", assignee_id: project.lead_id,
    title: [partId, "Rev " + (fromRevision || "—") + " → " + toRevision, "Batch of " + quantity, change].join(" · ").slice(0, 240),
    description: [reason.trim(), change, evidence?.measurement, "Batch of " + quantity].filter(Boolean).join("\n"),
    custom_fields: { change_study: reviewSnapshot(study) },
    initial_links: links,
  });
}

interface Props {
  study: QuoteStudy;
  enabled?: boolean;
  previousTicket?: string;
  quoteId?: string;
  onOpen?: () => void;
  onTicket?: (key: string | undefined) => void;
}

export function StudyReview({ study, enabled = true, previousTicket, quoteId, onOpen, onTicket }: Props) {
  const { activeTenant, activeCompany, navigate, liveAuthenticated, authUser } = useAppState();
  const caps = useCapabilities();
  const client = useQueryClient();
  const access = useSalesAccess();
  const notify = useRef(onTicket);
  notify.current = onTicket;
  const [lead, setLead] = useState("");
  const [reason, setReason] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const ready = enabled && (inBrowserSample || liveAuthenticated) && study.tenant === activeTenant && activeCompany === study.company;
  const canRequest = inBrowserSample || !caps.is_agent && caps.can_write_draft;
  const identity = changeIdentity(study);
  const query = useStudyDecision(activeTenant, ready ? study : undefined);
  const ticket = ready && query.data ? query.data.issue : undefined;
  const projects = useQuery({
    queryKey: ["issues", activeTenant, "projects"], queryFn: () => workBoard.listProjects(activeTenant),
    enabled: ready, retry: false,
  });
  const project = projects.data?.find(p => p.company === study.company && isReviewWorkflow(p.workflow));
  const members = useQuery({
    queryKey: ["tenant-members", activeTenant], queryFn: () => projectMembers(activeTenant),
    enabled: ready && !ticket && canRequest, retry: false,
  });
  const reviewers = members.data?.members?.filter(m => m.is_active &&
    (!m.allowed_companies.length || m.allowed_companies.includes(study.company))) ?? [];
  const names = new Map(reviewers.map(m => [m.user_id, m.display_name || m.email]));
  const approver = resolveIssueMemberName(project?.lead_id, names, authUser?.display_name || "You");
  useEffect(() => {
    if (!ready || !query.isPending) notify.current?.(ticket?.key);
  }, [identity, ticket?.key, ready, query.isPending]);
  if (!ready || !ticket && !canRequest) return null;
  const open = (key: string) => {
    if (access) client.setQueryData(reviewSourceKey(activeTenant, key, access), { quoteId, study });
    onOpen?.();
    emitNavHints({ "bomcad.issues.focusProjectKey": key.split("-")[0], "bomcad.issues.focusIssueKey": key });
    navigate("work.issues");
  };
  const send = async () => {
    setBusy(true);
    setError("");
    try {
      const parent = study.evidence?.revisionOf;
      if (parent) {
        const { issue } = await workBoard.getIssue(activeTenant, parent);
        const prior = reviewedStudy(issue);
        if (parent !== previousTicket || !needsRevision(issue) || prior?.company !== study.company ||
            prior.bomId !== study.bomId || prior.partId !== study.partId || prior.toRevision === study.toRevision) {
          throw new Error("Reopen the previous proposal to check its decision and revision.");
        }
      }
      const next = await requestReview(study, study.evidence?.reason || reason, lead, parent);
      client.setQueryData(["issues-detail", activeTenant, next.issue.key], next);
      await client.invalidateQueries({ queryKey: ["issues", activeTenant] });
      notify.current?.(next.issue.key);
      open(next.issue.key);
    } catch (err) {
      setError(formatApiError(err).message);
    } finally {
      setBusy(false);
    }
  };
  const signed = ticket && reviewEntries(ticket).at(-1);
  return <section className="study-review" aria-label="Engineering review">
    <div className="study-review-row">
      <div><h3><ClipboardCheck size={15} /> {ticket ? reviewStatus(ticket) : "Engineering review"}</h3>
        {ticket && signed ? <span>{[signed.by, signed.note].filter(Boolean).join(" · ")}</span> :
          (project || reviewers.length <= 1) && <span>Approving lead · {approver}</span>}
      </div>
      {ticket ? <button type="button" className="btn btn-sm" onClick={() => open(ticket.key)}>
        {ticket.key} <ArrowUpRight size={14} /></button> : null}
    </div>
    {!ticket && <>
      {!project && reviewers.length > 1 && <label>Approving lead
        <select className="select" value={lead} onChange={ev => setLead(ev.target.value)}>
          <option value="">Me · {authUser?.display_name || "Project lead"}</option>
          {reviewers.map(m => <option key={m.user_id} value={m.user_id}>{m.display_name || m.email}</option>)}
        </select></label>}
      {!study.evidence?.reason && !onTicket && <label>Reason for review
        <input className="input" value={reason} onChange={ev => setReason(ev.target.value)} /></label>}
      <button type="button" className="btn" onClick={send} disabled={busy || query.isPending || query.isError || !(study.evidence?.reason || reason.trim())}>
        {inBrowserSample ? (busy ? "Creating ticket…" : "Create sample review ticket")
          : busy ? "Sending…" : study.evidence?.revisionOf ? "Send revised proposal" : "Send for verification"}</button>
      {!study.evidence?.reason && onTicket && <small>Add a reason to send this change to Tickets.</small>}
    </>}
    {(error || query.isError) && <div role="alert">{error || formatApiError(query.error).message}</div>}
  </section>;
}
