import { ArrowRight, Check } from "lucide-react";
import { inBrowserSample } from "../../lib/browserSample";
import { useJobs, workBoard } from "./work";
import { issueLink } from "./ticketAddress";
import { emptyReference, linkedTicket, TicketPicker } from "./TicketPicker";
import { BudgetCheck } from "./PurchaseFields";
import { ComparePurchase, decisionOwner, EditPurchase, PurchaseDecision } from "./PurchaseDecision";
import { ServiceCallback } from "./ServiceCallback";
import { SupportTicket } from "./SupportTicket";
import { lastReturn } from "./support";
import { usePurchaseBudgets } from "./PurchaseBudgets";
import { budgetFor, budgetId, cents, cost, currentApproval, purchase, signedSteps, total, type Offer } from "./purchase";
import { EngineeringDecision } from "./EngineeringDecision";
import { CheckCorrection, FitDecision } from "./FitDecision";
import { fitReview, fitSignatures, fitVerified, type FitVerification } from "./fitReview";
import { affectedOrders, fitProblem, reviewedStudy, reviewEntries, reviewStatus } from "./engineeringReview";
import { startsHere } from "./ticketActions";
import "./work.css";
import React, { useEffect, useMemo, useRef, useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { ArrowUpRight, Clock, Copy, Download, ExternalLink, Link2, Lock, Paperclip, Plus, Trash2, Upload, X } from "lucide-react";
import { formatApiError } from "../../api/client";
import { issuesApi, type IssueDetail, type IssueLink, type IssuePriority, type IssueProject, type IssueRecord, type IssueResolution, type IssueSprint, type IssueType, type LinkedEntityKind, type UpdateIssueRequest, type WorkflowTransition } from "../../api/issuesClient";
import { DrawerModal } from "../../components/DrawerModal";
import { triggerBlobDownload } from "../../lib/format";
import { recordRoute } from "../../lib/records";
import { useOpenRecord } from "../../components/RecordLink";
import { useAppState, useCapabilities } from "../../state/AppStateContext";
import type { TenantMemberDto } from "../../types/domain";
import { ReportStatus } from "./ReleaseReview";
import { isCheck, outsideSprint, positiveResolution } from "./release";
import { actionEvidence, followsPreset, ISSUE_TYPE_LABELS, ISSUE_TYPE_OPTIONS, LINKED_ENTITY_LABELS, LINKED_ENTITY_OPTIONS, PRIORITY_LABELS, PRIORITY_OPTIONS, RELATION_LABELS, RESOLUTION_LABELS, RESOLUTION_OPTIONS, fileToBase64Payload, formatActivityAction, formatAttachmentBytes, formatDurationMinutes, formatIssueStatusLabel, formatShortIssueDate, isIssueOverdue, memberInitials, parseDurationToMinutes, priorityTone, resolveIssueMemberName, statusCategoryColor } from "./issueLabels";

const MAX_ATTACHMENT_BYTES = 10 * 1024 * 1024;
const BORDER = "1px solid var(--border-subtle, var(--line-default))";
const COL: React.CSSProperties = { display: "flex", flexDirection: "column", gap: "8px" };
const SECTION_STYLE: React.CSSProperties = { ...COL, paddingTop: "10px", borderTop: BORDER };
const SECTION_LABEL: React.CSSProperties = { fontSize: "12px", fontWeight: 600, color: "var(--text-primary)" };
const META_LABEL: React.CSSProperties = { fontSize: "11px", fontWeight: 550, color: "var(--text-muted)" };
const ROW_BETWEEN: React.CSSProperties = { display: "flex", alignItems: "center", justifyContent: "space-between", gap: "8px" };
const LIST_ROW: React.CSSProperties = { ...ROW_BETWEEN, padding: "6px 9px", borderRadius: "var(--radius-sm)", background: "var(--bg-subtle)", border: BORDER };
const SUBTLE_BOX: React.CSSProperties = { padding: "10px", borderRadius: "var(--radius-md)", background: "var(--bg-subtle)", border: BORDER };
const LINK_TEXT: React.CSSProperties = { overflowWrap: "anywhere", whiteSpace: "normal", textAlign: "left" };
const AVATAR_BASE: React.CSSProperties = { borderRadius: "50%", fontWeight: 600, display: "inline-flex", alignItems: "center", justifyContent: "center", flexShrink: 0 };

const INITIAL_LINK_FORM = {
  open: false,
  mode: (inBrowserSample ? "issue" : "domain_entity") as "domain_entity" | "issue",
  entityKind: "part" as LinkedEntityKind,
  entityId: "",
  entityLabel: "",
  ticket: emptyReference,
};

function dotStyle(color: string): React.CSSProperties {
  return { width: "7px", height: "7px", borderRadius: "50%", background: color, flexShrink: 0 };
}

function priorityColor(priority: IssuePriority): string {
  const tone = priorityTone(priority);
  if (tone === "danger") return "var(--danger, var(--err-ink))";
  if (tone === "warn") return "var(--warning, var(--warn-ink))";
  return tone === "neutral" ? "var(--text-primary)" : "var(--text-muted)";
}

function normalizeLabelSlug(raw: string): string {
  return raw.trim().toLowerCase().replace(/\s+/g, "-").replace(/[^a-z0-9_-]/g, "");
}

function MetaRow({ label, right, children }: { label: string; right?: React.ReactNode; children: React.ReactNode }) {
  return (
    <div style={{ display: "flex", flexDirection: "column", gap: "4px" }}>
      <div style={ROW_BETWEEN}>
        <span style={META_LABEL}>{label}</span>
        {right}
      </div>
      {children}
    </div>
  );
}

export interface IssueDetailDrawerProps {
  tenant: string;
  issueKey: string | null;
  relatedIssues?: IssueRecord[];
  project: IssueProject | null;
  sprints: IssueSprint[];
  members: TenantMemberDto[];
  canWrite: boolean;
  onClose: () => void;
  onSelectIssue: (issueKey: string) => void;
  onBudget?: (id: string) => void;
  onRelease?: (sprint: string) => void;
  onMutated: () => void;
}

export function IssueDetailDrawer({ tenant, issueKey, relatedIssues, project, sprints, members, canWrite, onClose, onSelectIssue, onBudget, onRelease, onMutated }: IssueDetailDrawerProps) {
  const queryClient = useQueryClient();
  const { pushToast, reportApiError } = useAppState();
  const openRecord = useOpenRecord();
  const caps = useCapabilities();
  const fileInputRef = useRef<HTMLInputElement | null>(null);

  const support = !!project && followsPreset(project.workflow, "support");
  const detailQuery = useQuery({
    queryKey: ["issues-detail", tenant, issueKey],
    queryFn: () => workBoard.getIssue(tenant, issueKey!),
    enabled: Boolean(tenant && issueKey),
    staleTime: support ? 0 : 10_000,
    refetchInterval: support && !inBrowserSample ? 60000 : false,
  });

  const detail = detailQuery.data;
  const issue = detail?.issue;
  const visitLinks = detail?.links.flatMap(({ target }) =>
    target.kind === "domain_entity" && target.entity_kind === "service_visit" ? [target] : []) ?? [];
  const jobs = useJobs(visitLinks.length > 0);
  const [expanded, setExpanded] = useState(false);
  const [commenting, setCommenting] = useState(false);
  const [editingPurchase, setEditingPurchase] = useState<Offer | boolean>(false);
  const [comparing, setComparing] = useState<Offer>();
  const offer = issue && purchase(issue);
  const budgets = usePurchaseBudgets(tenant, offer ? issue?.project_key : undefined);
  const budget = budgetFor(budgets.data, offer);
  const available = budget?.available_cents;
  const short = !!offer && available != null && available < total(offer);
  const study = issue && reviewedStudy(issue);
  const fit = issue && fitReview(issue);
  const [checkingVersion, setCheckingVersion] = useState<number>();
  const decision = !!study || !!offer || !!fit;
  const compact = decision || visitLinks.length > 0 || project?.workflow.statuses.some(({ key }) =>
    key === "resolved" || key === "follow_up" || key === "decision");

  const [drafts, setDrafts] = useState({ title: "", description: "", parent: "", points: "", estimate: "" });
  const [busyAction, setBusyAction] = useState<string | null>(null);
  const [copyAddress, setCopyAddress] = useState("");
  const [transitionPrompt, setTransitionPrompt] = useState<{ version: number; transition: WorkflowTransition; order?: string; balance?: string; budgetStamp?: string; resolution: IssueResolution; failed?: boolean; comment: string } | null>(null);
  const [linkForm, setLinkForm] = useState(INITIAL_LINK_FORM);
  const linkTarget = linkForm.mode === "issue"
    ? linkedTicket(linkForm.ticket)
    : linkForm.entityId.trim() ? {
      kind: "domain_entity" as const, entity_kind: linkForm.entityKind,
      entity_id: linkForm.entityId.trim(), label: linkForm.entityLabel.trim() || null,
    } : undefined;
  const validTarget = linkTarget && (linkTarget.kind !== "issue" || linkTarget.target_key !== issueKey);
  const [subtaskForm, setSubtaskForm] = useState({ open: false, title: "" });
  const [logTime, setLogTime] = useState({ open: false, minutes: "" });
  const [newLabel, setNewLabel] = useState("");
  const [activeTab, setActiveTab] = useState<"comments" | "activity">("comments");
  const [comment, setComment] = useState({ body: "", internal: false });

  useEffect(() => {
    setCheckingVersion(undefined);
    setExpanded(false); setCommenting(false); setEditingPurchase(false); setComparing(undefined);
    setCopyAddress("");
    setTransitionPrompt(null);
    setLinkForm(INITIAL_LINK_FORM);
    setSubtaskForm({ open: false, title: "" });
    setLogTime({ open: false, minutes: "" });
    setNewLabel("");
    setComment({ body: "", internal: support });
    setActiveTab("comments");
  }, [issueKey, tenant]);

  useEffect(() => {
    if (!issue) return;
    setDrafts({
      title: issue.title,
      description: issue.description,
      parent: issue.parent_key ?? "",
      points: issue.story_points != null ? String(issue.story_points) : "",
      estimate: issue.estimate_minutes != null && issue.estimate_minutes > 0 ? formatDurationMinutes(issue.estimate_minutes) : "",
    });
  }, [issue?.key, issue?.version, issue?.title, issue?.description, issue?.parent_key, issue?.story_points, issue?.estimate_minutes]);

  const statusNames = useMemo(() => new Map((project?.workflow.statuses ?? []).map((st) => [st.key, st.name])), [project]);
  const memberNames = useMemo(() => {
    const map = new Map<string, string>();
    for (const m of members) {
      const label = (m.display_name || m.email || "Team member").trim();
      if (m.user_id) {
        map.set(m.user_id, label);
        map.set(m.user_id.toLowerCase(), label);
      }
      if (m.email) {
        map.set(m.email, label);
        map.set(m.email.toLowerCase(), label);
      }
    }
    return map;
  }, [members]);

  const software = !!project && followsPreset(project.workflow, "software");
  const checking = software && issue && isCheck(issue);
  const openSubtasks = software ? detail?.children.filter(c => c.issue_type === "subtask" && c.status_category !== "done") ?? [] : [];
  const duplicate = software && detail?.links.some(l => l.target.kind === "issue" && l.target.relation === "duplicates");
  const original = software && detail?.links.some(l => l.target.kind === "issue" && l.target.relation === "duplicated_by");
  const tracked = software && issue?.labels.some(l => l.toLowerCase() === "support");
  const completedReturn = support && issue && lastReturn(issue)?.status === "completed";
  const visibleTransitions = useMemo(() => (detail ? detail.allowed_transitions.filter((tr) => !(caps.is_agent && tr.human_only)) : []), [detail, caps.is_agent]);
  const projectSprints = useMemo(() => (issue ? sprints.filter((s) => s.project_key === issue.project_key && (s.state !== "completed" || s.id === issue.sprint_id)) : sprints), [sprints, issue]);

  const leadDecision = issue && project?.workflow.transitions.some((tr) =>
    tr.lead_only && startsHere(tr, issue) && tr.outcome);
  const runAction = async (label: string, fn: () => Promise<IssueDetail | void>) => {
    setBusyAction(label);
    try {
      const updated = await fn();
      if (updated && issueKey) queryClient.setQueryData(["issues-detail", tenant, issueKey], updated);
      await queryClient.invalidateQueries({ queryKey: ["issues-detail", tenant, issueKey] });
      onMutated();
    } catch (err) {
      await queryClient.invalidateQueries({ queryKey: ["issues-detail", tenant, issueKey] });
      if (offer) void budgets.refetch();
      reportApiError(label, err);
    } finally {
      setBusyAction(null);
    }
  };

  const patchIssue = (patch: Omit<UpdateIssueRequest, "expected_version">, label: string) =>
    !issue || !canWrite ? Promise.resolve() : runAction(label, () => workBoard.updateIssue(tenant, issue.key, { expected_version: issue.version, ...patch }));

  const executeTransition = (tr: WorkflowTransition, resolution?: IssueResolution | null, commentText?: string | null,
    balance?: number | null, proof?: FitVerification) => {
    if (!issue || !canWrite) return;
    void runAction("Update ticket", async () => {
      const updated = await workBoard.transitionIssue(tenant, issue.key, {
        expected_version: issue.version,
        action: tr.name,
        resolution: resolution ?? null,
        comment: commentText?.trim() || null,
        ...(balance == null ? {} : { budget_available_cents: balance }),
        ...(proof && { fit_verification: proof }),
      });
      setCheckingVersion(undefined);
      setTransitionPrompt(null);
      if (comparing && tr.name === "Reopen") {
        setComparing(undefined);
        if (updated.issue.version === issue.version + 1) setEditingPurchase(comparing);
      }
      const outcome = updated.issue.resolution;
      const result = study || fit ? reviewStatus(updated.issue) : outcome && outcome !== "done" ? RESOLUTION_LABELS[outcome] : formatIssueStatusLabel(updated.issue.status, statusNames);
      pushToast({ tone: "ok", title: `${updated.issue.key} · ${result}` });
      return updated;
    });
  };

  const handleTransitionClick = (tr: WorkflowTransition) => {
    if (!issue || !canWrite || busyAction) return;
    if (fit && tr.name === "Record verification") {
      setTransitionPrompt(null);
      setCheckingVersion(issue.version);
      return;
    }
    if (tr.require_resolution || tr.require_comment || tr.outcome || tr.human_only || tr.lead_only) {
      const resolution = duplicate ? "duplicate" : openSubtasks.length ? "wont_do" : checking ? "done" :
        software && issue.issue_type === "bug" ? "fixed" : "done";
      setTransitionPrompt({ version: issue.version, transition: tr, resolution, comment: "", budgetStamp: budget?.stamp });
      return;
    }
    executeTransition(tr);
  };

  const staleDecision = transitionPrompt && transitionPrompt.version !== issue?.version;
  const limited = !!study && transitionPrompt?.transition.outcome === "limited_approval";
  const checkingBudget = offer && transitionPrompt?.transition.name === "Verify budget";
  const approving = offer && transitionPrompt?.transition.name === "Approve purchase";
  const staleFunds = (checkingBudget || approving) && transitionPrompt?.budgetStamp !== budget?.stamp;
  const balance = approving || checkingBudget ? available ?? cents(transitionPrompt?.balance ?? "") : null;
  const testResult = checking && transitionPrompt?.transition.require_resolution && positiveResolution(transitionPrompt.resolution);
  const unfinished = openSubtasks.length && transitionPrompt?.transition.require_resolution && positiveResolution(transitionPrompt.resolution);
  const canConfirm = transitionPrompt && !unfinished && (!(checkingBudget || approving) || (!!budget && !staleFunds && !budgets.isError && !budgets.isFetching && balance !== null && balance >= total(offer))) && (!limited || !!transitionPrompt.order) && !busyAction && !staleDecision &&
    (!(transitionPrompt.transition.require_comment || testResult) || Boolean(transitionPrompt.comment.trim()));
  const handleConfirmTransition = (ev: React.FormEvent) => {
    ev.preventDefault();
    if (!transitionPrompt || !canConfirm) return;
    if (issue && checking && transitionPrompt.failed) {
      void runAction("Record failed check", async () => {
        await workBoard.addComment(tenant, issue.key, {
          body: "Check failed · " + transitionPrompt.comment.trim(), internal_only: true,
        });
        setTransitionPrompt(null);
        setActiveTab("comments");
        pushToast({ tone: "warn", title: issue.key + " stays open for verification" });
      });
      return;
    }
    executeTransition(
      transitionPrompt.transition,
      transitionPrompt.transition.require_resolution ? transitionPrompt.resolution : null,
      checking && !testResult ? null : limited ? transitionPrompt.order + "\n" + transitionPrompt.comment.trim() : transitionPrompt.comment.trim() || null,
      balance,
    );
  };

  const handleAddLink = (ev: React.FormEvent) => {
    ev.preventDefault();
    if (!issue || !canWrite || !validTarget) return;
    void runAction("Add link", async () => {
      await workBoard.addLink(tenant, issue.key, { target: linkTarget });
      setLinkForm(INITIAL_LINK_FORM);
    });
  };

  const handleOpenDomainLink = (kind: LinkedEntityKind, entityId: string) => {
    if (kind === "url") return;
    onClose();
    openRecord(kind, entityId);
  };

  const handleCreateSubtask = (ev: React.FormEvent) => {
    ev.preventDefault();
    if (!issue || !canWrite || !subtaskForm.title.trim()) return;
    void runAction("Create subtask", async () => {
      const created = await workBoard.createIssue(tenant, { project_key: issue.project_key, issue_type: "subtask", parent_key: issue.key, title: subtaskForm.title.trim() });
      setSubtaskForm({ open: false, title: "" });
      pushToast({ tone: "ok", title: `Created subtask ${created.issue.key}` });
    });
  };

  const handleUploadAttachment = async (file: File | undefined) => {
    if (!file || !issue || !canWrite) return;
    if (file.size > MAX_ATTACHMENT_BYTES) {
      pushToast({ tone: "error", title: "File too large", detail: "Attachments can be up to 10 MB." });
      return;
    }
    await runAction("Upload attachment", async () => {
      await issuesApi.addAttachment(tenant, issue.key, {
        filename: file.name,
        content_type: file.type || "application/octet-stream",
        content_base64: await fileToBase64Payload(file),
      });
      pushToast({ tone: "ok", title: `Attached ${file.name}` });
    });
    if (fileInputRef.current) fileInputRef.current.value = "";
  };

  const handleDownloadAttachment = async (attachmentId: string, fallbackName: string) => {
    if (!issue) return;
    setBusyAction(`dl-${attachmentId}`);
    try {
      const res = await issuesApi.downloadAttachment(tenant, issue.key, attachmentId);
      triggerBlobDownload(res.blob, res.filename || fallbackName);
    } catch (err) {
      reportApiError("Download attachment", err);
    } finally {
      setBusyAction(null);
    }
  };

  const handleAddComment = (ev: React.FormEvent) => {
    ev.preventDefault();
    if (!issue || !canWrite || !comment.body.trim()) return;
    void runAction("Post comment", async () => {
      await workBoard.addComment(tenant, issue.key, { body: comment.body.trim(), internal_only: comment.internal });
      setComment({ body: "", internal: support });
      setCommenting(false);
    });
  };

  const commitEstimate = (raw: string, current: number | null | undefined) => {
    if (!issue || !canWrite) return;
    const trimmed = raw.trim();
    if (!trimmed) {
      if (current != null) void patchIssue({ estimate_minutes: null }, "Update estimate");
      return;
    }
    const mins = parseDurationToMinutes(trimmed);
    if (mins == null) {
      setDrafts((d) => ({ ...d, estimate: current != null && current > 0 ? formatDurationMinutes(current) : "" }));
      return;
    }
    if (mins !== (current ?? null)) {
      void patchIssue({ estimate_minutes: mins }, "Update estimate");
    } else {
      setDrafts((d) => ({ ...d, estimate: mins > 0 ? formatDurationMinutes(mins) : "" }));
    }
  };

  const commitIntField = (raw: string, current: number | null | undefined, field: "story_points") => {
    if (!issue || !canWrite) return;
    const trimmed = raw.trim();
    const next = trimmed ? Number.parseInt(trimmed, 10) : null;
    if ((trimmed && (!Number.isFinite(next) || (next ?? -1) < 0)) || next === (current ?? null)) return;
    void patchIssue({ [field]: next }, "Update story points");
  };

  const commitParent = () => {
    if (!issue || !canWrite) return;
    const clean = drafts.parent.trim().toUpperCase();
    if (clean !== (issue.parent_key ?? "")) void patchIssue({ parent_key: clean || null }, "Update parent");
  };

  const handleLogTime = async (ev: React.FormEvent) => {
    ev.preventDefault();
    const mins = Number.parseInt(logTime.minutes.trim(), 10);
    if (!issue || !canWrite || !Number.isFinite(mins) || mins <= 0) return;
    await patchIssue({ add_logged_minutes: mins }, "Log time");
    setLogTime({ open: false, minutes: "" });
  };

  const handleAddLabel = async (ev: React.FormEvent) => {
    ev.preventDefault();
    if (!issue || !canWrite) return;
    const slug = normalizeLabelSlug(newLabel);
    if (slug && !issue.labels.includes(slug)) await patchIssue({ labels: [...issue.labels, slug] }, "Add label");
    setNewLabel("");
  };

  const textDirty = Boolean(issue && (drafts.title.trim() !== issue.title || drafts.description !== issue.description));
  const doneChildren = detail?.children.filter((c) => c.status_category === "done").length ?? 0;
  const assigneeInList = Boolean(issue?.assignee_id && members.some((m) => m.user_id === issue.assignee_id));
  const currentSprint = sprints.find((s) => s.id === issue?.sprint_id);
  const reporterName = issue ? resolveIssueMemberName(issue.reporter_id, memberNames, "Team member") : "";

  const copyLink = async () => {
    if (!issue) return;
    const address = issueLink(tenant, issue.project_key, issue.key);
    try {
      await navigator.clipboard.writeText(address);
      pushToast({ tone: "info", title: `Copied link to ${issue.key}` });
    } catch {
      setCopyAddress(address);
    }
  };
  const linkButton = copyAddress
    ? <input className="input" style={{ flex: "1 1 220px", minWidth: 0 }} aria-label="Ticket link" autoFocus readOnly
        value={copyAddress} onFocus={(event) => event.currentTarget.select()} onBlur={() => setCopyAddress("")} />
    : <button type="button" className="btn btn-xs btn-ghost" onClick={copyLink}>
    <Copy size={12} /> Copy link
  </button>;

  const assignee = issue && (canWrite ? (
    <select className="select" aria-label="Assignee" value={issue.assignee_id ?? ""} disabled={Boolean(busyAction)} onChange={(ev) => void patchIssue({ assignee_id: ev.target.value || null }, "Update assignee")}>
      <option value="">Unassigned</option>
      {issue.assignee_id && !assigneeInList && <option value={issue.assignee_id}>{resolveIssueMemberName(issue.assignee_id, memberNames, "Team member")}</option>}
      {members.map((m) => <option key={m.user_id} value={m.user_id}>{m.display_name || m.email}</option>)}
    </select>
  ) : (
    <span style={{ fontSize: "12.5px", color: "var(--text-primary)" }}>{resolveIssueMemberName(issue.assignee_id, memberNames, "Unassigned")}</span>
  ));

  const requirements = <>
    {Array.from(new Set(issue?.blocked_by)).map((key) => /^[A-Z][A-Z0-9]+-\d+$/.test(key)
      ? <button className="btn-link work-hold" key={key} onClick={() => onSelectIssue(key)}>Waiting on {key}</button>
      : <span className="work-hold" key={key}>Waiting on {key}</span>)}
    {openSubtasks.map(child => <button type="button" className="btn-link work-hold" key={child.key}
      onClick={() => onSelectIssue(child.key)}>Finish {child.key} before claiming a fix</button>)}
    {leadDecision && !study && <span className="cell-muted">{decisionOwner(resolveIssueMemberName(project?.lead_id, memberNames, "project lead"))}</span>}
  </>;
  const concise = compact && !expanded;
  const resolutions = visibleTransitions.filter((tr) => tr.to === "resolved");
  const actions = canWrite && <>
    <div className="drawer-actions-row">
      {visibleTransitions.map((tr) => {
        const quickResolve = concise && tr.name === "Resolve ticket" && tr.to === "resolved" && resolutions.length === 1 &&
          tr.require_resolution && !tr.require_comment && !tr.lead_only && !tr.human_only;
        const active = transitionPrompt?.transition.name === tr.name;
        const recommended = !transitionPrompt && (support ? tr.name === "Verify delivery" || tr.name === "Confirm resolution" || (completedReturn && tr.name === "Record answer") : offer ? ["Submit request", "Verify budget"].includes(tr.name) :
          fit ? tr.name === "Record verification" || tr.name === "Approve revision" :
          study && (fitProblem(study) ? tr.name === "Return for revision" : tr.name === "Record verification" || tr.name === "Approve revision"));
        return (
          <button type="button" key={tr.name} className={active || quickResolve || recommended ? "btn btn-primary" : "btn"}
            disabled={Boolean(busyAction) || (!!offer && ["Verify budget", "Approve purchase"].includes(tr.name) &&
              (short || !budget || budgets.isError || budgets.isFetching))}
            onClick={() => quickResolve ? executeTransition(tr, "done") : handleTransitionClick(tr)}>
            {quickResolve && <Check size={14} />}{fit && tr.name === "Record verification" ? "Check a correction" :
              tr.name === "Return to work" && tr.require_comment && tr.comment_internal_only ? "Return to work with an internal note" :
              software && tr.name === "Resolve" ? openSubtasks.length ? "Close without a fix" : checking ? "Record result" : tr.name : tr.name}
          </button>
        );
      })}
      {concise && <button className="btn-link" disabled={Boolean(busyAction)} onClick={() => setCommenting(!commenting)}>{commenting ? "Cancel" : "Add comment"}</button>}
    </div>
    {transitionPrompt && visibleTransitions.some((tr) => tr.name === transitionPrompt.transition.name) && (
      <form onSubmit={handleConfirmTransition} style={{ ...SUBTLE_BOX, display: "flex", flexWrap: "wrap", alignItems: "center", gap: "8px" }}>
        <span style={{ fontSize: "13px", fontWeight: 600, color: "var(--text-primary)" }}>
          {checking ? "Verification · " + issue.key : <>{transitionPrompt.transition.name} · {offer ? cost(offer) + " · " + offer.quote : study
            ? study.partId + " · Rev " + study.toRevision + " · " + study.quantity + " " + study.unit
            : fit && issue && transitionPrompt.transition.outcome === "approved" ? fitVerified(issue)?.candidate.file
            : formatIssueStatusLabel(transitionPrompt.transition.to, statusNames)}</>}
          {!study && !offer && transitionPrompt.transition.outcome && " · " + RESOLUTION_LABELS[transitionPrompt.transition.outcome]}
        </span>
        {staleFunds && <span className="work-hold" role="alert">The budget changed. Review the commitments and choose the action again.</span>}
        {(checkingBudget || approving) && available != null && <div className="purchase-balance">
          <strong>{cost(offer, available)} available in {offer.account}</strong>
          <span className={short ? "work-hold" : "work-state"}>{cost(offer, Math.abs(available - total(offer)))} {short ? "short" : "would remain"}</span>
        </div>}
        {checkingBudget && available == null && <BudgetCheck offer={offer} value={transitionPrompt.balance ?? ""}
          onChange={value => setTransitionPrompt(p => p && { ...p, balance: value })} />}
        {limited && study && <label style={{ ...COL, flexBasis: "100%" }}>Exception applies to
          <select className="select" value={transitionPrompt.order ?? ""} required
            onChange={ev => setTransitionPrompt(p => p && { ...p, order: ev.target.value })}>
            <option value="">Choose an affected order</option>
            {affectedOrders(study).map(id => <option key={id} value={id}>{id}</option>)}
          </select>
        </label>}
        {transitionPrompt.transition.require_resolution && (
          <select className="select inline-select" aria-label="Resolution" value={transitionPrompt.failed ? "failed" : transitionPrompt.resolution}
            onChange={(ev) => {
              const failed = ev.target.value === "failed";
              const resolution = failed ? "done" : ev.target.value as IssueResolution;
              setTransitionPrompt(p => p && { ...p, resolution, failed, comment: checking ? "" : p.comment });
            }}>
            {checking && !openSubtasks.length && <option value="failed">Failed · keep open</option>}
            {RESOLUTION_OPTIONS.filter(res => !checking || res !== "fixed").map((res) => <option key={res} value={res}
              disabled={!!openSubtasks.length && positiveResolution(res)}>{checking && res === "done" ? "Passed" : RESOLUTION_LABELS[res]}</option>)}
          </select>
        )}
        {(transitionPrompt.transition.require_comment || testResult) && (
          <label style={{ ...COL, flexBasis: "100%", fontSize: "13px" }}>
            {transitionPrompt.failed ? "What failed? · Internal only" :
              testResult ? "What you tested and what passed · Internal only" :
              limited ? "Reason for this exception" :
              transitionPrompt.transition.comment_internal_only ? <>
                {transitionPrompt.transition.name === "Return to work" ? "What needs to change?" : actionEvidence(transitionPrompt.transition.name)} · Internal only
              </> : actionEvidence(transitionPrompt.transition.name)}
            <textarea className="textarea" autoFocus={!checkingBudget} rows={2} value={transitionPrompt.comment} required
              onChange={(ev) => setTransitionPrompt((p) => (p ? { ...p, comment: ev.target.value } : p))} />
          </label>
        )}
        {checking && !testResult && <span className="work-hold">Closing without a pass leaves this check outstanding.</span>}
        {staleDecision && <span className="work-hold" role="alert">This ticket changed. Review it and choose an action again.</span>}
        <button type="submit" className="btn btn-primary btn-xs" data-testid="issue-transition-confirm-btn" disabled={!canConfirm}>
          {offer && transitionPrompt.transition.outcome === "approved" ? "Approve " + cost(offer) :
            study && transitionPrompt.transition.outcome === "approved" ? "Approve Rev " + study.toRevision : transitionPrompt.failed ? "Record failure" : testResult ? "Record pass" : "Confirm"}
        </button>
        <button type="button" className="btn btn-ghost btn-xs" onClick={() => setTransitionPrompt(null)}>Cancel</button>
      </form>
    )}
  </>;

  if (concise && detail && issue) {
    const verification = visibleTransitions.find(tr => tr.name === "Record verification");
    if (fit && canWrite && verification && checkingVersion === issue.version) {
      return <CheckCorrection key={tenant + ":" + issue.key} tenant={tenant} onClose={() => setCheckingVersion(undefined)}
        task={{ key: issue.key, company: issue.company, review: fit, busy: !!busyAction,
          record: (proof, note) => executeTransition(verification, null, note, null, proof) }} />;
    }
    const approval = offer && currentApproval(issue);
    const reopen = canWrite && approval && visibleTransitions.find(tr => tr.name === "Reopen");
    if (reopen && approval && comparing) {
      return <DrawerModal open onClose={onClose} title="Compare supplier quotes" subtitle={issue.key + " · " + issue.title}
        variant="drawer" width="lg" testId="issue-detail-drawer">
        <ComparePurchase budget={budget} issue={issue} approved={approval} proposal={comparing} busy={!!busyAction}
          onCancel={() => setComparing(undefined)} onReopen={reason => executeTransition(reopen, null, reason)} />
      </DrawerModal>;
    }
    if (offer && canWrite && editingPurchase && issue.status === "draft") {
      return <DrawerModal open onClose={onClose} title="Edit purchase request" subtitle={issue.key}
        variant="drawer" width="lg" testId="issue-detail-drawer">
        <EditPurchase budgets={budgets.data} key={issue.key} issue={issue} proposal={editingPurchase === true ? undefined : editingPurchase} busy={!!busyAction} cancel={() => setEditingPurchase(false)}
          save={(fields, version) => void runAction("Save purchase request", async () => {
            const updated = await workBoard.updateIssue(tenant, issue.key, {
              ...fields, expected_version: version, custom_fields: { ...issue.custom_fields, ...fields.custom_fields },
            });
            setEditingPurchase(false);
            return updated;
          })} />
      </DrawerModal>;
    }
    const signed = study ? reviewEntries(issue) : fit ? fitSignatures(issue) : offer ? signedSteps(issue) : [];
    const done = issue.status_category === "done";
    const linkedJobs = visitLinks.map((link) => jobs.data?.find((job) => job.visit.visit_id === link.entity_id));
    return (
      <DrawerModal open onClose={onClose} title={study ? study.partId + " · Rev " + (study.fromRevision || "—") + " → " + study.toRevision : issue.title} subtitle={`${issue.key} · ${project?.name ?? issue.project_key}`}
        variant="drawer" width={decision ? "lg" : "md"} testId="issue-detail-drawer">
        <article className={study ? "work-detail study-ticket" : offer ? "work-detail purchase-ticket" : "work-detail"}>
          {study ? <EngineeringDecision detail={detail} study={study} onSelect={onSelectIssue}
            lead={resolveIssueMemberName(project?.lead_id, memberNames, "Project lead")} /> : <>
          {!support && <div className="work-row">
            <strong className={done ? "work-state" : "work-hold"}>
              {linkedJobs[0]?.customer && linkedJobs[0].customer + " · "}
              {done && issue.resolution && issue.resolution !== "done"
                ? RESOLUTION_LABELS[issue.resolution] : formatIssueStatusLabel(issue.status, statusNames)}
            </strong>
            {requirements}
            {linkButton}
          </div>}
          {support ? <SupportTicket key={tenant + "/" + issue.key} detail={detail} controls={actions}
            owner={<div className="support-owner">{assignee}{linkButton}</div>} blockers={<>
              {requirements}
              {linkedJobs.map(job => job && job.visit.status === "completed" && !job.visit.appointment?.return_visit &&
                <ServiceCallback key={job.visit.visit_id} job={job} issue={issue} canEdit={canWrite && !project.archived && !busyAction} />)}
            </>}
            canRecord={canWrite && !caps.is_agent && !project.archived} busy={!!busyAction}
            clearPrompt={() => { setTransitionPrompt(null); setCommenting(false); }}
            save={async request => {
              let saved = false;
              await runAction("Record follow-up", async () => {
                const updated = await workBoard.recordContact(tenant, issue.key, request);
                saved = true;
                pushToast({ tone: "ok", title: issue.key + " · " + (request.next_at ? "Follow-up scheduled" :
                  request.action === "withdraw" ? "Follow-up withdrawn" : "Contact recorded") });
                return updated;
              });
              return saved;
            }} /> : fit ? <FitDecision issue={issue} review={fit} assignee={resolveIssueMemberName(issue.assignee_id, memberNames)} /> :
            offer ? <PurchaseDecision key={issue.key} issue={issue} offer={offer} tenant={tenant}
            budget={budget} onBudget={onBudget && (() => onBudget(budgetId(offer)))} onSelect={onSelectIssue} refresh={() => void detailQuery.refetch()}
            compare={reopen ? proposal => { setTransitionPrompt(null); setComparing(proposal); } : undefined}
            edit={canWrite ? proposal => { setTransitionPrompt(null); setEditingPurchase(proposal ?? true); } : undefined} />
            : issue.description && <p>{issue.description}</p>}
          </>}
          {offer && budgets.isError && <p role="alert">Couldn’t check the budget. <button className="btn-link" onClick={() => void budgets.refetch()}>Retry</button></p>}
          {study && issue.blocked_by.length > 0 && <div className="work-row">{requirements}</div>}
          {decision && detail.attachments.map(file => <button type="button" key={file.id} className="btn-link"
            onClick={() => void handleDownloadAttachment(file.id, file.filename)}>
            <Download size={14} /> {file.filename} · {formatAttachmentBytes(file.size_bytes)}
          </button>)}
          {!support && detail.comments.filter(c => !signed.some(e =>
            e.note === c.body && e.actorId === c.author_id && Date.parse(e.at) === Date.parse(c.created_at))).map((c) => (
            <div className="work-note" key={c.id}>
              <small>{c.author_name} · {formatShortIssueDate(c.created_at)}{c.internal_only ? " · Internal" : ""}</small>
              <p>{c.body}</p>
            </div>
          ))}
          {visitLinks.map((link, i) => {
            const job = linkedJobs[i];
            if (support && job?.visit.status === "completed" && !job.visit.appointment?.return_visit) return null;
            return <div className="work-row work-line" key={link.entity_id}>
              <div>
                <small>{!done && job?.visit.status === "scheduled" ? "Blocks job" : "Job"} {link.entity_id}</small>
                <h3>{job?.name ?? link.label}</h3>
              </div>
              <button className={done ? "btn btn-primary" : "btn-link"} onClick={() => handleOpenDomainLink("service_visit", link.entity_id)}>
                Return to job <ArrowRight size={14} />
              </button>
            </div>;
          })}
          {!support && actions}
          {commenting && canWrite && <form className="work-form" onSubmit={handleAddComment}>
            <textarea className="textarea" aria-label="Comment" autoFocus rows={3} value={comment.body}
              onChange={(e) => setComment({ ...comment, body: e.target.value })} />
            <div className="work-row">
              <label className="drawer-actions-row"><input type="checkbox" checked={comment.internal}
                onChange={(e) => setComment({ ...comment, internal: e.target.checked })} />Internal only</label>
              <button className="btn btn-primary" disabled={Boolean(busyAction) || !comment.body.trim()}>Post comment</button>
            </div>
          </form>}
          <div className="work-row">
            <button className="btn-link" onClick={() => setExpanded(true)}>All ticket details <ArrowRight size={14} /></button>
            {decision && canWrite && !inBrowserSample && <>
              <input ref={fileInputRef} type="file" hidden onChange={(ev) => void handleUploadAttachment(ev.target.files?.[0])} />
              <button className="btn-link" disabled={Boolean(busyAction)} onClick={() => fileInputRef.current?.click()}>
                <Paperclip size={13} /> Attach evidence</button>
            </>}
            {study && linkButton}
          </div>
        </article>
      </DrawerModal>
    );
  }

  return (
    <DrawerModal
      open={Boolean(issueKey)}
      onClose={onClose}
      title={issue ? `${issue.key} · ${ISSUE_TYPE_LABELS[issue.issue_type]}` : (issueKey ?? "Ticket")}
      subtitle={issue ? `${issue.resolution ? `${RESOLUTION_LABELS[issue.resolution]} · ` : ""}Updated ${formatShortIssueDate(issue.updated_at)}` : undefined}
      variant="drawer"
      width="xl"
      testId="issue-detail-drawer"
    >
      {detailQuery.isLoading && <div style={{ padding: "24px 4px", fontSize: "13px", color: "var(--text-muted)" }}>Loading {issueKey}...</div>}
      {detailQuery.isError && (
        <div className="banner banner-error" style={{ justifyContent: "space-between" }}>
          <span>{formatApiError(detailQuery.error).message}</span>
          <button type="button" className="btn btn-xs" onClick={() => void detailQuery.refetch()}>Retry</button>
        </div>
      )}

      {detail && issue && (
        <div style={{ display: "flex", flexDirection: "column", gap: "12px" }}>
          <div style={{ ...COL, paddingBottom: "10px", borderBottom: BORDER }}>
            <div style={{ ...ROW_BETWEEN, flexWrap: "wrap" }}>
              <div style={{ display: "flex", flexWrap: "wrap", alignItems: "center", gap: "6px" }}>
                <span className="badge badge-neutral" style={{ gap: "6px" }}>
                  <span style={dotStyle(statusCategoryColor(issue.status_category))} />
                  {formatIssueStatusLabel(issue.status, statusNames)}
                </span>
                {requirements}
              </div>
              {linkButton}
            </div>
            {decision ? <button type="button" className="btn-link" style={{ alignSelf: "start" }}
              onClick={() => setExpanded(false)}>{offer ? "Review the purchase" : "Review the change"} <ArrowRight size={14} /></button> : actions}
          </div>

          <div style={{ display: "flex", flexWrap: "wrap", gap: "18px", alignItems: "flex-start" }}>
            <div style={{ flex: "999 1 400px", minWidth: 0, display: "flex", flexDirection: "column", gap: "14px" }}>
              {/* Title and description */}
              <div style={{ ...COL, gap: "6px" }}>
                {canWrite && !decision ? (
                  <>
                    <textarea
                      className="textarea ticket-title-field"
                      aria-label="Ticket title"
                      rows={1}
                      maxLength={240}
                      value={drafts.title}
                      onChange={ev => setDrafts(d => ({ ...d, title: ev.target.value.replace(/[\r\n]+/g, " ") }))}
                    />
                    <textarea
                      className="textarea ticket-description-field"
                      aria-label="Ticket description"
                      rows={3}
                      value={drafts.description}
                      onChange={(ev) => setDrafts((d) => ({ ...d, description: ev.target.value }))}
                      placeholder="Add context, acceptance criteria, or reproduction notes..."
                      style={{ resize: "none", lineHeight: 1.48 }}
                    />
                    {textDirty && (
                      <div style={{ display: "flex", gap: "6px" }}>
                        <button type="button" className="btn btn-primary btn-xs" disabled={Boolean(busyAction) || !drafts.title.trim()} onClick={() => void patchIssue({ title: drafts.title.trim(), description: drafts.description }, "Save ticket details")}>
                          {busyAction === "Save ticket details" ? "Saving..." : "Save changes"}
                        </button>
                        <button type="button" className="btn btn-ghost btn-xs" onClick={() => setDrafts((d) => ({ ...d, title: issue.title, description: issue.description }))}>Cancel</button>
                      </div>
                    )}
                  </>
                ) : (
                  <>
                    <h3 style={{ margin: 0, fontSize: "16px", fontWeight: 600, color: "var(--text-primary)" }}>{issue.title}</h3>
                    <div style={{ fontSize: "13px", color: issue.description ? "var(--text-secondary)" : "var(--text-muted)", whiteSpace: "pre-wrap", lineHeight: 1.5 }}>
                      {issue.description || "No description provided."}
                    </div>
                  </>
                )}
              </div>

              {onRelease && (duplicate || original || tracked) && issue.sprint_id && <ReportStatus
                tenant={tenant} project={issue.project_key} sprint={issue.sprint_id} report={issue.key}
                open={() => onRelease(issue.sprint_id!)} />}

              {(detail.links.length > 0 || linkForm.open) && (
              <section data-testid="issue-links-section" style={SECTION_STYLE}>
                <div style={ROW_BETWEEN}>
                  <span style={SECTION_LABEL}>Links</span>
                  {canWrite && (
                    <button type="button" className="btn btn-ghost btn-xs" onClick={() => setLinkForm((f) => ({ ...f, open: !f.open }))}>
                      <Plus size={12} /> Add link
                    </button>
                  )}
                </div>

                {canWrite && linkForm.open && (
                  <form onSubmit={handleAddLink} style={{ ...SUBTLE_BOX, ...COL }}>
                    <div className="segmented" style={{ alignSelf: "flex-start" }}>
                      {!inBrowserSample && <button type="button" className={linkForm.mode === "domain_entity" ? "active" : ""} onClick={() => setLinkForm((f) => ({ ...f, mode: "domain_entity" }))}>Bomcad record</button>}
                      <button type="button" className={linkForm.mode === "issue" ? "active" : ""} onClick={() => setLinkForm((f) => ({ ...f, mode: "issue" }))}>Another ticket</button>
                    </div>
                    {linkForm.mode === "domain_entity" ? (
                      <div className="form-grid">
                        <select className="select" aria-label="Linked record type" value={linkForm.entityKind} onChange={(ev) => setLinkForm((f) => ({ ...f, entityKind: ev.target.value as LinkedEntityKind }))}>
                          {LINKED_ENTITY_OPTIONS.map((k) => <option key={k} value={k}>{LINKED_ENTITY_LABELS[k]}</option>)}
                        </select>
                        <input className="input mono" value={linkForm.entityId} onChange={(ev) => setLinkForm((f) => ({ ...f, entityId: ev.target.value }))} placeholder={linkForm.entityKind === "url" ? "https://..." : "Record ID"} required />
                        <input className="input" value={linkForm.entityLabel} onChange={(ev) => setLinkForm((f) => ({ ...f, entityLabel: ev.target.value }))} placeholder="Label (optional)" />
                      </div>
                    ) : (
                      <TicketPicker tenant={tenant} current={issue.key} value={linkForm.ticket}
                        onChange={(ticket) => setLinkForm((f) => ({ ...f, ticket }))} />
                    )}
                    <div style={{ display: "flex", gap: "6px" }}>
                      <button type="submit" className="btn btn-primary btn-xs" disabled={Boolean(busyAction) || !validTarget}>Add link</button>
                      <button type="button" className="btn btn-ghost btn-xs" onClick={() => setLinkForm(INITIAL_LINK_FORM)}>Cancel</button>
                    </div>
                  </form>
                )}

                {detail.links.length > 0 && (
                  <div style={{ display: "flex", flexDirection: "column", gap: "4px" }}>
                    {detail.links.map((link: IssueLink) => {
                      const target = link.target;
                      const related = target.kind === "issue" ? relatedIssues?.find((item) => item.key === target.target_key) : null;
                      const externalUrl =
                        target.kind === "domain_entity" && target.entity_kind === "url" && /^https?:\/\//i.test(target.entity_id)
                          ? target.entity_id
                          : null;
                      const domainRoute =
                        target.kind === "domain_entity" && target.entity_kind !== "url"
                          ? recordRoute(target.entity_kind, target.entity_id)
                          : null;
                      return (
                        <div key={link.id} style={LIST_ROW}>
                          <div style={{ display: "flex", alignItems: "center", gap: "8px", minWidth: 0 }}>
                            <Link2 size={13} style={{ color: "var(--text-muted)", flexShrink: 0 }} />
                            {target.kind === "issue" ? (
                              <div style={{ minWidth: 0 }}>
                                <div style={{ display: "flex", alignItems: "baseline", flexWrap: "wrap", gap: "4px 8px" }}>
                                  <span style={{ fontSize: "12px", color: "var(--text-muted)" }}>{RELATION_LABELS[target.relation]}</span>
                                  <button type="button" className="btn-link mono" onClick={() => onSelectIssue(target.target_key)}>{target.target_key}</button>
                                  {related && <span style={{ fontSize: "12px", color: "var(--text-secondary)" }}>
                                    {formatIssueStatusLabel(related.status, statusNames)} · {resolveIssueMemberName(related.assignee_id, memberNames)}
                                  </span>}
                                </div>
                                {related && <div style={{ fontSize: "12.5px", overflowWrap: "anywhere" }}>{related.title}</div>}
                              </div>
                            ) : (
                              <div style={{ display: "grid", gridTemplateColumns: "minmax(0, 1fr)", gap: 3, minWidth: 0 }}>
                                <span style={{ fontSize: "12px", color: "var(--text-muted)" }}>{LINKED_ENTITY_LABELS[target.entity_kind]}</span>
                                {externalUrl ? (
                                  <a
                                    href={externalUrl}
                                    target="_blank"
                                    rel="noopener noreferrer"
                                    className="btn-link mono"
                                    style={{ ...LINK_TEXT, display: "block" }}
                                  >
                                    {target.entity_id}
                                    <ExternalLink size={11} />
                                  </a>
                                ) : domainRoute ? (
                                  <button type="button" className="btn-link mono" style={{ ...LINK_TEXT, display: "block" }} onClick={() => handleOpenDomainLink(target.entity_kind, target.entity_id)}>
                                    {target.entity_id}
                                    <ArrowUpRight size={12} />
                                  </button>
                                ) : (
                                  <span className="mono" style={{ ...LINK_TEXT, fontSize: "12px", color: "var(--text-primary)" }}>{target.entity_id}</span>
                                )}
                                {target.label && <span style={{ ...LINK_TEXT, fontSize: "12px", color: "var(--text-secondary)" }}>{target.label}</span>}
                              </div>
                            )}
                          </div>
                          {canWrite && !(study && target.kind === "domain_entity" && target.entity_kind === "part" && target.entity_id === study.partId) && (
                            <button type="button" className="btn btn-icon btn-ghost" style={{ opacity: 0.45 }} aria-label="Remove link" title="Remove link" disabled={Boolean(busyAction)} onClick={() => void runAction("Remove link", async () => { await workBoard.removeLink(tenant, issue.key, link.id); })}>
                              <X size={13} />
                            </button>
                          )}
                        </div>
                      );
                    })}
                  </div>
                )}
              </section>
              )}

              {(detail.children.length > 0 || subtaskForm.open) && (
              <section data-testid="issue-subtasks-section" style={SECTION_STYLE}>
                <div style={ROW_BETWEEN}>
                  <span style={SECTION_LABEL}>
                    {detail.children.length > 0 ? `Subtasks · ${doneChildren} of ${detail.children.length} done` : "Subtasks"}
                  </span>
                  {canWrite && issue.issue_type !== "subtask" && (
                    <button type="button" className="btn btn-ghost btn-xs" onClick={() => setSubtaskForm((s) => ({ ...s, open: !s.open }))}>
                      <Plus size={12} /> Add subtask
                    </button>
                  )}
                </div>

                {canWrite && subtaskForm.open && (
                  <form onSubmit={handleCreateSubtask} style={{ display: "flex", alignItems: "center", gap: "6px" }}>
                    <input className="input" value={subtaskForm.title} onChange={(ev) => setSubtaskForm((s) => ({ ...s, title: ev.target.value }))} placeholder="Subtask title..." autoFocus required />
                    <button type="submit" className="btn btn-primary btn-xs" disabled={Boolean(busyAction) || !subtaskForm.title.trim()}>Add</button>
                    <button type="button" className="btn btn-ghost btn-xs" onClick={() => setSubtaskForm({ open: false, title: "" })}>Cancel</button>
                  </form>
                )}

                {detail.children.length > 0 && (
                  <div style={{ display: "flex", flexDirection: "column", gap: "4px" }}>
                    {detail.children.map((child) => (
                      <button key={child.key} type="button" onClick={() => onSelectIssue(child.key)} style={{ ...LIST_ROW, background: "var(--bg-surface, var(--bg-elevated))", cursor: "pointer", textAlign: "left", width: "100%" }}>
                        <div style={{ display: "flex", alignItems: "center", gap: "8px", minWidth: 0 }}>
                          <span style={dotStyle(statusCategoryColor(child.status_category))} />
                          <span className="mono nowrap" style={{ fontSize: "12px", color: "var(--text-muted)" }}>{child.key}</span>
                          <span style={{ ...LINK_TEXT, fontSize: "12.5px", color: "var(--text-primary)" }}>{child.title}</span>
                        </div>
                        <span style={{ fontSize: "11.5px", color: "var(--text-muted)", flexShrink: 0 }}>{formatIssueStatusLabel(child.status, statusNames)}</span>
                      </button>
                    ))}
                  </div>
                )}
              </section>
              )}

              {canWrite && !inBrowserSample && <input ref={fileInputRef} type="file" style={{ display: "none" }} onChange={(ev) => void handleUploadAttachment(ev.target.files?.[0])} />}
              {detail.attachments.length > 0 && (
              <section data-testid="issue-attachments-section" style={SECTION_STYLE}>
                <div style={ROW_BETWEEN}>
                  <span style={SECTION_LABEL}>Files</span>
                  {canWrite && (
                    <button type="button" className="btn btn-ghost btn-xs" disabled={Boolean(busyAction)} onClick={() => fileInputRef.current?.click()}>
                      <Upload size={12} /> {busyAction === "Upload attachment" ? "Uploading..." : "Attach file"}
                    </button>
                  )}
                </div>
                <div style={{ display: "flex", flexDirection: "column", gap: "4px" }}>
                    {detail.attachments.map((att) => (
                      <div key={att.id} style={LIST_ROW}>
                        <div style={{ display: "flex", alignItems: "center", gap: "8px", minWidth: 0 }}>
                          <Paperclip size={13} style={{ color: "var(--text-muted)", flexShrink: 0 }} />
                          <div style={{ minWidth: 0 }}>
                            <div style={{ ...LINK_TEXT, fontSize: "12.5px", fontWeight: 500, color: "var(--text-primary)" }}>{att.filename}</div>
                            <div style={{ fontSize: "11px", color: "var(--text-muted)" }}>
                              {formatAttachmentBytes(att.size_bytes)} · {resolveIssueMemberName(att.uploaded_by, memberNames, att.uploaded_by_name)} · {formatShortIssueDate(att.created_at)}
                            </div>
                          </div>
                        </div>
                        <div style={{ display: "flex", alignItems: "center", gap: "4px", flexShrink: 0 }}>
                          <button type="button" className="btn btn-icon btn-ghost" aria-label={`Download ${att.filename}`} title="Download" disabled={Boolean(busyAction)} onClick={() => void handleDownloadAttachment(att.id, att.filename)}>
                            <Download size={13} />
                          </button>
                          {canWrite && (
                            <button type="button" className="btn btn-icon btn-ghost" aria-label={`Delete ${att.filename}`} title="Delete attachment" disabled={Boolean(busyAction)} onClick={() => void runAction("Delete attachment", async () => { await issuesApi.deleteAttachment(tenant, issue.key, att.id); })}>
                              <Trash2 size={13} />
                            </button>
                          )}
                        </div>
                      </div>
                    ))}
                </div>
              </section>
              )}

              {canWrite && (
                !(detail.links.length > 0 || linkForm.open) ||
                (issue.issue_type !== "subtask" && !(detail.children.length > 0 || subtaskForm.open)) ||
                (!inBrowserSample && detail.attachments.length === 0)
              ) && (
                <div className="issue-add-row" data-testid="issue-add-row">
                  {!(detail.links.length > 0 || linkForm.open) && (
                    <button type="button" className="btn btn-ghost btn-xs" onClick={() => setLinkForm((f) => ({ ...f, open: true }))}>
                      <Link2 size={12} /> Add link
                    </button>
                  )}
                  {!(detail.children.length > 0 || subtaskForm.open) && issue.issue_type !== "subtask" && (
                    <button type="button" className="btn btn-ghost btn-xs" onClick={() => setSubtaskForm((s) => ({ ...s, open: true }))}>
                      <Plus size={12} /> Add subtask
                    </button>
                  )}
                  {(!inBrowserSample && detail.attachments.length === 0) && (
                    <button type="button" className="btn btn-ghost btn-xs" disabled={Boolean(busyAction)} onClick={() => fileInputRef.current?.click()}>
                      <Paperclip size={12} /> {busyAction === "Upload attachment" ? "Uploading..." : "Attach file"}
                    </button>
                  )}
                </div>
              )}

              {/* Comments and activity */}
              <section style={{ ...SECTION_STYLE, gap: "10px" }}>
                <div className="subtabs">
                  <button type="button" className={`subtab ${activeTab === "comments" ? "active" : ""}`} onClick={() => setActiveTab("comments")}>
                    Comments <span className="tab-count">{detail.comments.length}</span>
                  </button>
                  <button type="button" className={`subtab ${activeTab === "activity" ? "active" : ""}`} onClick={() => setActiveTab("activity")}>
                    Activity <span className="tab-count">{detail.activity.length}</span>
                  </button>
                </div>

                {activeTab === "comments" ? (
                  <div style={{ display: "flex", flexDirection: "column", gap: "10px" }}>
                    {detail.comments.length === 0 ? (
                      <div style={{ fontSize: "12.5px", color: "var(--text-muted)" }}>No comments yet.</div>
                    ) : (
                      detail.comments.map((c) => {
                        const author = resolveIssueMemberName(c.author_id, memberNames, c.author_name || "Team member");
                        return (
                          <div key={c.id} style={{ ...SUBTLE_BOX, display: "flex", flexDirection: "column", gap: "5px" }}>
                            <div style={{ display: "flex", alignItems: "center", gap: "7px" }}>
                              <span style={{ ...AVATAR_BASE, width: "20px", height: "20px", background: "var(--accent-tint)", color: "var(--accent-ink, var(--accent))", fontSize: "10px" }}>{memberInitials(author)}</span>
                              <span style={{ fontSize: "12.5px", fontWeight: 600, color: "var(--text-primary)" }}>{author}</span>
                              <span style={{ fontSize: "11.5px", color: "var(--text-muted)" }}>{formatShortIssueDate(c.created_at)}</span>
                              {c.internal_only && <span className="badge badge-amber" style={{ marginLeft: "auto" }}><Lock size={10} /> Internal</span>}
                            </div>
                            <div style={{ fontSize: "13px", color: "var(--text-secondary)", whiteSpace: "pre-wrap", lineHeight: 1.48 }}>{c.body}</div>
                          </div>
                        );
                      })
                    )}

                    {canWrite && (
                      <form onSubmit={handleAddComment} style={{ display: "flex", flexDirection: "column", gap: "6px" }}>
                        <textarea data-testid="issue-comment-input" className="textarea" rows={2} style={{ resize: "none" }} value={comment.body} onChange={(ev) => setComment((c) => ({ ...c, body: ev.target.value }))} placeholder="Add a comment..." />
                        <div style={ROW_BETWEEN}>
                          <label style={{ display: "inline-flex", alignItems: "center", gap: "6px", fontSize: "12px", color: "var(--text-secondary)", cursor: "pointer" }}>
                            <input type="checkbox" checked={comment.internal} onChange={(ev) => setComment((c) => ({ ...c, internal: ev.target.checked }))} />
                            Internal only
                          </label>
                          <button type="submit" data-testid="issue-comment-submit-btn" className="btn btn-primary btn-xs" disabled={Boolean(busyAction) || !comment.body.trim()}>
                            {busyAction === "Post comment" ? "Posting..." : "Post comment"}
                          </button>
                        </div>
                      </form>
                    )}
                  </div>
                ) : (
                  <div style={COL}>
                    {detail.activity.length === 0 ? (
                      <div style={{ fontSize: "12.5px", color: "var(--text-muted)" }}>No activity recorded yet.</div>
                    ) : (
                      detail.activity.map((entry) => {
                        const actor = resolveIssueMemberName(entry.actor_id, memberNames, entry.actor_name || "Team member");
                        return (
                          <div key={entry.id} style={{ ...ROW_BETWEEN, alignItems: "baseline", fontSize: "12.5px", paddingBottom: "7px", borderBottom: BORDER }}>
                            <div style={{ color: "var(--text-secondary)", minWidth: 0 }}>
                              <strong style={{ color: "var(--text-primary)", fontWeight: 600 }}>{actor}</strong>{" "}
                              {formatActivityAction(entry.action, entry.field, entry.old_value, entry.new_value, memberNames)}
                            </div>
                            <span style={{ fontSize: "11.5px", color: "var(--text-muted)", flexShrink: 0 }}>{formatShortIssueDate(entry.created_at)}</span>
                          </div>
                        );
                      })
                    )}
                  </div>
                )}
              </section>
            </div>

            {/* Quiet right metadata column */}
            <aside style={{ ...SUBTLE_BOX, flex: "1 0 240px", minWidth: "240px", padding: "12px", display: "flex", flexDirection: "column", gap: "10px" }}>
              <MetaRow label="Priority">
                {canWrite ? (
                  <select className="select" aria-label="Priority" value={issue.priority} disabled={Boolean(busyAction)} onChange={(ev) => void patchIssue({ priority: ev.target.value as IssuePriority }, "Update priority")}>
                    {PRIORITY_OPTIONS.map((p) => <option key={p} value={p}>{PRIORITY_LABELS[p]}</option>)}
                  </select>
                ) : (
                  <span style={{ fontSize: "12.5px", fontWeight: 550, color: priorityColor(issue.priority) }}>{PRIORITY_LABELS[issue.priority]}</span>
                )}
              </MetaRow>

              <MetaRow label="Type">
                {canWrite && !decision ? (
                  <select className="select" aria-label="Ticket type" value={issue.issue_type} disabled={Boolean(busyAction)} onChange={(ev) => void patchIssue({ issue_type: ev.target.value as IssueType }, "Update type")}>
                    {ISSUE_TYPE_OPTIONS.map((t) => <option key={t} value={t}>{ISSUE_TYPE_LABELS[t]}</option>)}
                  </select>
                ) : (
                  <span style={{ fontSize: "12.5px", color: "var(--text-primary)" }}>{ISSUE_TYPE_LABELS[issue.issue_type]}</span>
                )}
              </MetaRow>

              <MetaRow label="Assignee">{assignee}</MetaRow>

              <MetaRow label="Reporter">
                <div style={{ display: "flex", alignItems: "center", gap: "6px" }}>
                  <span style={{ ...AVATAR_BASE, width: "18px", height: "18px", background: "var(--bg-surface, var(--bg-elevated))", border: BORDER, color: "var(--text-secondary)", fontSize: "9.5px" }}>{memberInitials(reporterName)}</span>
                  <span style={{ fontSize: "12.5px", color: "var(--text-primary)" }}>{reporterName}</span>
                </div>
              </MetaRow>

              <MetaRow label="Sprint">
                {canWrite ? (
                  <select className="select" aria-label="Sprint" value={issue.sprint_id ?? ""} disabled={Boolean(busyAction)} onChange={(ev) => void patchIssue({ sprint_id: ev.target.value || null }, "Update sprint")}>
                    <option value="">Backlog</option>
                    {projectSprints.map((s) => <option key={s.id} value={s.id}>{s.name}</option>)}
                  </select>
                ) : (
                  <span style={{ fontSize: "12.5px", color: "var(--text-primary)" }}>{currentSprint?.name ?? "Backlog"}</span>
                )}
              </MetaRow>

              {software && issue.due_date && outsideSprint(issue.due_date, currentSprint) && <div style={COL}>
                <span className="work-hold">Due {formatShortIssueDate(issue.due_date)}, outside this sprint</span>
                {canWrite && currentSprint?.end_date && <button className="btn-link" disabled={!!busyAction}
                  onClick={() => void patchIssue({ due_date: currentSprint.end_date }, "Update due date")}>
                  Move due date to {formatShortIssueDate(currentSprint.end_date)}</button>}
              </div>}

              <MetaRow label="Parent" right={issue.parent_key && <button type="button" className="btn-link mono" style={{ fontSize: "11.5px" }} onClick={() => onSelectIssue(issue.parent_key!)}>Open {issue.parent_key}</button>}>
                {canWrite ? (
                  <input className={drafts.parent ? "input mono" : "input"} aria-label="Parent ticket key" value={drafts.parent} onChange={(ev) => setDrafts((d) => ({ ...d, parent: ev.target.value.toUpperCase() }))} onBlur={commitParent} onKeyDown={(ev) => { if (ev.key === "Enter") { ev.preventDefault(); commitParent(); } }} placeholder="Add parent key" />
                ) : (
                  <span className="mono" style={{ fontSize: "12.5px", color: "var(--text-primary)" }}>{issue.parent_key || "—"}</span>
                )}
              </MetaRow>

              <div style={{ display: "grid", gridTemplateColumns: "1fr 1fr", gap: "8px" }}>
                <MetaRow label="Points">
                  {canWrite ? (
                    <input type="number" min={0} max={1000} className="input num" aria-label="Story points" value={drafts.points} onChange={(ev) => setDrafts((d) => ({ ...d, points: ev.target.value }))} onBlur={() => commitIntField(drafts.points, issue.story_points, "story_points")} onKeyDown={(ev) => { if (ev.key === "Enter") { ev.preventDefault(); commitIntField(drafts.points, issue.story_points, "story_points"); } }} placeholder="—" />
                  ) : (
                    <span className="num" style={{ fontSize: "12.5px", color: "var(--text-primary)" }}>{issue.story_points != null ? issue.story_points : "—"}</span>
                  )}
                </MetaRow>
                <MetaRow label="Due date">
                  {canWrite ? (
                    <input type="date" className="input" aria-label="Due date" value={issue.due_date?.slice(0, 10) ?? ""} disabled={Boolean(busyAction)} style={isIssueOverdue(issue.due_date, issue.status_category) ? { color: "var(--danger, var(--err-ink))" } : undefined} onChange={(ev) => void patchIssue({ due_date: ev.target.value || null }, "Update due date")} />
                  ) : (
                    <span style={{ fontSize: "12.5px", color: isIssueOverdue(issue.due_date, issue.status_category) ? "var(--danger, var(--err-ink))" : "var(--text-primary)" }}>
                      {issue.due_date ? formatShortIssueDate(issue.due_date) : "—"}
                    </span>
                  )}
                </MetaRow>
              </div>

              <div style={{ display: "flex", flexDirection: "column", gap: "6px", paddingTop: "8px", borderTop: BORDER }}>
                <div style={ROW_BETWEEN}>
                  <span style={META_LABEL}>Time tracking</span>
                  {canWrite && <button type="button" className="btn-link" style={{ fontSize: "11.5px" }} onClick={() => setLogTime((l) => ({ ...l, open: !l.open }))}><Clock size={11} /> Log time</button>}
                </div>
                <div style={{ ...ROW_BETWEEN, fontSize: "12px" }}>
                  <span style={{ color: "var(--text-muted)" }}>Estimate</span>
                  {canWrite ? (
                    <input
                      type="text"
                      className="input num"
                      aria-label="Estimate duration"
                      style={{ width: "86px", textAlign: "right", padding: "2px 6px", fontSize: "12px" }}
                      value={drafts.estimate}
                      onChange={(ev) => setDrafts((d) => ({ ...d, estimate: ev.target.value }))}
                      onBlur={() => commitEstimate(drafts.estimate, issue.estimate_minutes)}
                      onKeyDown={(ev) => { if (ev.key === "Enter") { ev.preventDefault(); commitEstimate(drafts.estimate, issue.estimate_minutes); } }}
                      placeholder="e.g. 4h"
                    />
                  ) : (
                    <span className="num" style={{ color: "var(--text-primary)" }}>{formatDurationMinutes(issue.estimate_minutes)}</span>
                  )}
                </div>
                <div style={{ ...ROW_BETWEEN, fontSize: "12px" }}>
                  <span style={{ color: "var(--text-muted)" }}>Logged</span>
                  <span className="num" style={{ color: "var(--text-primary)", fontWeight: 550 }}>{formatDurationMinutes(issue.logged_minutes)}</span>
                </div>
                {canWrite && logTime.open && (
                  <form onSubmit={handleLogTime} style={{ display: "flex", gap: "5px" }}>
                    <input type="number" min={1} className="input num" value={logTime.minutes} onChange={(ev) => setLogTime((l) => ({ ...l, minutes: ev.target.value }))} placeholder="Minutes" aria-label="Log time in minutes" required />
                    <button type="submit" className="btn btn-primary btn-xs" disabled={Boolean(busyAction)}>Add</button>
                  </form>
                )}
              </div>

              <div style={{ display: "flex", flexDirection: "column", gap: "6px", paddingTop: "8px", borderTop: BORDER }}>
                {canWrite && software && !checking && !duplicate && issue.issue_type === "bug" &&
                  !original &&
                  <label className="work-line">
                    <input type="checkbox" disabled={Boolean(busyAction)}
                      checked={tracked}
                      onChange={e => void patchIssue({ labels: e.target.checked ? [...issue.labels, "support"] :
                        issue.labels.filter(l => l.toLowerCase() !== "support") }, "Track support follow-up")} />
                    Follow up after deployment
                  </label>}
                <span style={META_LABEL}>Labels</span>
                <div style={{ display: "flex", flexWrap: "wrap", gap: "5px" }}>
                  {issue.labels.length === 0 ? (
                    <span style={{ fontSize: "12px", color: "var(--text-muted)" }}>None</span>
                  ) : (
                    issue.labels.map((label) => (
                      <span key={label} className="badge badge-neutral">
                        {label}
                        {canWrite && (
                          <button type="button" onClick={() => void patchIssue({ labels: issue.labels.filter((l) => l !== label) }, "Remove label")} aria-label={`Remove label ${label}`} style={{ border: "none", background: "transparent", padding: 0, cursor: "pointer", color: "var(--text-muted)", display: "inline-flex" }}>
                            <X size={10} />
                          </button>
                        )}
                      </span>
                    ))
                  )}
                </div>
                {canWrite && (
                  <form onSubmit={handleAddLabel} style={{ display: "flex", gap: "5px" }}>
                    <input className="input" style={{ fontSize: "12px", padding: "3px 7px" }} value={newLabel} onChange={(ev) => setNewLabel(ev.target.value)} placeholder="Add label..." aria-label="Add label" />
                    <button type="submit" className="btn btn-xs" disabled={Boolean(busyAction) || !newLabel.trim()} aria-label="Confirm add label"><Plus size={12} /></button>
                  </form>
                )}
              </div>
            </aside>
          </div>
        </div>
      )}
    </DrawerModal>
  );
}
