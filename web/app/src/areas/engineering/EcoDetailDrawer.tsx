import { useEffect, useMemo, useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import {
  AlertTriangle,
  CheckCircle2,
  CheckSquare,
  Clock,
  Edit3,
  ExternalLink,
  GitBranch,
  Layers,
  ListTree,
  MessageSquare,
  Play,
  Plus,
  Send,
  ShieldAlert,
  ShieldCheck,
  Trash2,
  Wrench,
  XCircle,
} from "lucide-react";
import { BomcadApiError, bomcadApi } from "../../api/client";
import { DrawerModal } from "../../components/DrawerModal";
import { todayIsoDate } from "../../lib/format";
import { useAppState } from "../../state/AppStateContext";
import type {
  EcoBomChangeDto,
  EcoRecordDto,
  EcoRoutingChangeDto,
  EcoWorkflowDto,
  ExportEcoToJiraResponse,
  ItemRecord,
  TenantMemberDto,
} from "../../types/domain";

const BOM_ACTIONS = ["add", "remove", "change_qty", "replace_part"] as const;
const ROUTING_ACTIONS = ["add", "update", "remove"] as const;

function formatEcoStatus(raw?: string): string {
  const k = (raw ?? "draft").trim().toLowerCase();
  if (k === "in_review") return "In Review";
  if (k === "changes_requested") return "Changes Requested";
  if (k === "approved") return "Approved";
  if (k === "implemented") return "Implemented";
  if (k === "rejected") return "Rejected";
  if (k === "draft") return "Draft";
  return k.replace(/_/g, " ").replace(/\b\w/g, (c) => c.toUpperCase());
}

function statusBadgeClass(raw?: string): string {
  const k = (raw ?? "draft").trim().toLowerCase();
  if (k === "implemented") return "badge-green";
  if (k === "approved") return "badge-teal";
  if (k === "in_review") return "badge-blue";
  if (k === "changes_requested") return "badge-orange";
  if (k === "rejected") return "badge-red";
  return "badge-amber";
}

function formatLaneLabel(raw?: string | null): string {
  const k = (raw ?? "").trim().toLowerCase();
  if (k.includes("fast")) return "Special-Order Fast-Track";
  if (k.includes("capa") || k.includes("quality")) return "Quality / CAPA";
  return "Standard CCB";
}

function formatBomBadge(ch: EcoBomChangeDto): { label: string; cls: string } {
  const act = String(ch.action ?? "add").toLowerCase();
  const qty = ch.qty_per !== undefined && ch.qty_per !== null ? ` (${ch.qty_per} ${ch.unit ?? "ea"})` : "";
  if (act === "remove") return { label: `Remove ${ch.part_id}`, cls: "badge-red" };
  if (act === "change_qty" || act === "update_qty") {
    return { label: `Qty ${ch.part_id} → ${ch.qty_per ?? "1"} ${ch.unit ?? "ea"}`, cls: "badge-amber" };
  }
  if (act === "replace_part" || act === "replace") {
    return { label: `Replace ${ch.part_id} → ${ch.replacement_part_id ?? "?"}${qty}`, cls: "badge-blue" };
  }
  return { label: `+ Add ${ch.part_id}${qty}`, cls: "badge-green" };
}

function formatRoutingBadge(rc: EcoRoutingChangeDto): { label: string; cls: string } {
  const act = String(rc.action ?? "update").toLowerCase();
  const base = `Op ${rc.seq}${rc.op_name ? ` · ${rc.op_name}` : ""}${rc.work_center ? ` @ ${rc.work_center}` : ""}`;
  if (act === "remove") return { label: `Remove ${base}`, cls: "badge-red" };
  if (act === "add") return { label: `+ Add ${base}`, cls: "badge-green" };
  return { label: `Update ${base}`, cls: "badge-blue" };
}

function isSelfApprovalError(err: unknown): boolean {
  if (!(err instanceof BomcadApiError)) return false;
  if (err.status === 403) {
    const msg = `${err.code} ${err.message}`.toLowerCase();
    return msg.includes("separation") || msg.includes("self-approve") || msg.includes("self_approve") || msg.includes("author");
  }
  return false;
}

export interface EcoDetailDrawerProps {
  ecoId: string | null;
  onClose: () => void;
  onOpenImplement: (eco: EcoRecordDto) => void;
  workflows: EcoWorkflowDto[];
  members: TenantMemberDto[];
  liveItems: ItemRecord[];
}

export function EcoDetailDrawer({
  ecoId,
  onClose,
  onOpenImplement,
  workflows,
  members,
  liveItems,
}: EcoDetailDrawerProps) {
  const queryClient = useQueryClient();
  const { activeTenant, activeTenantObj, liveAuthenticated, pushToast, reportApiError } =
    useAppState();
  const activeCompany = activeTenantObj?.companies?.[0] ?? "US01";

  const detailQuery = useQuery({
    queryKey: ["ecm-eco-detail", activeTenant, ecoId],
    queryFn: () => bomcadApi.getEcoDetail(activeTenant, ecoId!, activeCompany),
    enabled: Boolean(ecoId) && liveAuthenticated,
    retry: false,
  });

  const detail = detailQuery.data ?? null;
  const eco = detail?.eco ?? null;

  const whereUsedQuery = useQuery({
    queryKey: ["item-where-used", activeTenant, eco?.part_id],
    queryFn: () => bomcadApi.getItemWhereUsed(activeTenant, eco!.part_id, activeCompany),
    enabled: Boolean(eco?.part_id) && liveAuthenticated,
    retry: false,
  });

  const commentsQuery = useQuery({
    queryKey: ["ecm-eco-comments", activeTenant, ecoId],
    queryFn: () => bomcadApi.listEcoComments(activeTenant, ecoId!, activeCompany),
    enabled: Boolean(ecoId) && liveAuthenticated,
    retry: false,
  });

  // Action states
  const [busyAction, setBusyAction] = useState<string | null>(null);
  const [sodOverrideContext, setSodOverrideContext] = useState<
    | { kind: "approve" }
    | { kind: "signoff"; stageId: string; stageName: string; role?: string; comment?: string }
    | null
  >(null);

  // Request changes / Reject inline forms
  const [showRequestChanges, setShowRequestChanges] = useState(false);
  const [requestChangesNote, setRequestChangesNote] = useState("");
  const [showRejectForm, setShowRejectForm] = useState(false);
  const [rejectReason, setRejectReason] = useState("");

  // Stage signoff comment per stage
  const [stageComments, setStageComments] = useState<Record<string, string>>({});

  // Edit draft state (`patchEco`)
  const [editingDraft, setEditingDraft] = useState(false);
  const [editTitle, setEditTitle] = useState("");
  const [editReason, setEditReason] = useState("");
  const [editFromRev, setEditFromRev] = useState("");
  const [editToRev, setEditToRev] = useState("");
  const [editLane, setEditLane] = useState("");
  const [editWorkflowId, setEditWorkflowId] = useState("");
  const [editPriority, setEditPriority] = useState("normal");
  const [editAssignee, setEditAssignee] = useState("");
  const [editDueDate, setEditDueDate] = useState("");
  const [editEffectiveDate, setEditEffectiveDate] = useState("");
  const [editBomChanges, setEditBomChanges] = useState<EcoBomChangeDto[]>([]);
  const [editRoutingChanges, setEditRoutingChanges] = useState<EcoRoutingChangeDto[]>([]);

  // Push to Open Work Orders checklist
  const [selectedWoIds, setSelectedWoIds] = useState<string[]>([]);
  const [pushWoSummary, setPushWoSummary] = useState<string | null>(null);

  // Export to JIRA inline panel
  const [showJiraPanel, setShowJiraPanel] = useState(false);
  const [jiraProjectKey, setJiraProjectKey] = useState("ENG");
  const [jiraIssueType, setJiraIssueType] = useState("Task");
  const [jiraWebhookUrl, setJiraWebhookUrl] = useState("");
  const [jiraResult, setJiraResult] = useState<ExportEcoToJiraResponse | null>(null);

  // Threaded comment input
  const [commentBody, setCommentBody] = useState("");
  const [postingComment, setPostingComment] = useState(false);

  // Reset transient panel state when switching ECOs
  useEffect(() => {
    setSodOverrideContext(null);
    setShowRequestChanges(false);
    setRequestChangesNote("");
    setShowRejectForm(false);
    setRejectReason("");
    setEditingDraft(false);
    setShowJiraPanel(false);
    setJiraResult(null);
    setPushWoSummary(null);
    setCommentBody("");
  }, [ecoId]);

  // Pre-select all open work orders when detail loads
  useEffect(() => {
    if (detail?.open_work_orders) {
      setSelectedWoIds(detail.open_work_orders.map((w) => w.id));
    }
  }, [detail?.open_work_orders]);

  const refreshEco = async () => {
    await Promise.all([
      queryClient.invalidateQueries({ queryKey: ["ecm-ecos", activeTenant] }),
      queryClient.invalidateQueries({ queryKey: ["ecm-eco-detail", activeTenant, ecoId] }),
      queryClient.invalidateQueries({ queryKey: ["ecm-eco-comments", activeTenant, ecoId] }),
    ]);
  };

  const openEditDraft = () => {
    if (!eco) return;
    setEditTitle(eco.title || "");
    setEditReason(eco.reason || "");
    setEditFromRev(eco.from_rev || "A");
    setEditToRev(eco.to_rev || "B");
    setEditLane(eco.lane || "standard_ccb");
    setEditWorkflowId(eco.workflow_id || detail?.workflow?.workflow_id || "");
    setEditPriority(eco.priority || "normal");
    setEditAssignee(eco.assignee || "");
    setEditDueDate(eco.due_date || "");
    setEditEffectiveDate(eco.effective_date || "");
    setEditBomChanges((eco.bom_changes ?? []).map((b) => ({ ...b })));
    setEditRoutingChanges((eco.routing_changes ?? []).map((r) => ({ ...r })));
    setEditingDraft(true);
  };

  const handleSaveDraft = async () => {
    if (!eco) return;
    setBusyAction("patch");
    try {
      await bomcadApi.patchEco(activeTenant, eco.eco_id, {
        company: activeCompany,
        title: editTitle.trim() || eco.title,
        reason: editReason.trim() || undefined,
        from_rev: editFromRev.trim() || eco.from_rev,
        to_rev: editToRev.trim() || eco.to_rev,
        lane: editLane || undefined,
        workflow_id: editWorkflowId || undefined,
        priority: editPriority || undefined,
        assignee: editAssignee.trim() || undefined,
        due_date: editDueDate.trim() || undefined,
        effective_date: editEffectiveDate.trim() || undefined,
        bom_changes: editBomChanges.filter((b) => b.part_id.trim().length > 0),
        routing_changes: editRoutingChanges.filter((r) => Number(r.seq) > 0),
      });
      await refreshEco();
      setEditingDraft(false);
      pushToast({ tone: "ok", title: `Saved changes to ${eco.eco_id}` });
    } catch (err) {
      reportApiError(`Update ${eco.eco_id}`, err);
    } finally {
      setBusyAction(null);
    }
  };

  const handleSubmitForReview = async () => {
    if (!eco) return;
    setBusyAction("submit");
    try {
      const res = await bomcadApi.submitEco(activeTenant, eco.eco_id, {
        company: activeCompany,
        workflow_id: eco.workflow_id || detail?.workflow?.workflow_id || undefined,
      });
      await refreshEco();
      pushToast({
        tone: "ok",
        title: `Submitted ${eco.eco_id} for CCB review`,
        detail: res.workflow ? `Routed to "${res.workflow.name}" (${res.checklist.length} checklist items).` : undefined,
      });
    } catch (err) {
      reportApiError(`Submit ${eco.eco_id}`, err);
    } finally {
      setBusyAction(null);
    }
  };

  const handleApprove = async (singleOwnerOverride = false) => {
    if (!eco) return;
    setBusyAction("approve");
    setSodOverrideContext(null);
    try {
      const res = await bomcadApi.approveEco(activeTenant, eco.eco_id, {
        company: activeCompany,
        note: singleOwnerOverride
          ? "Approved via Single-Owner Admin Override"
          : "Approved in Engineering Review",
        single_owner_override: singleOwnerOverride,
      });
      await refreshEco();
      pushToast({
        tone: "ok",
        title: `Approved ${eco.eco_id}`,
        detail: res.single_owner_override
          ? "Single-Owner Admin Override logged in ECO audit comments."
          : "Ready to implement and release.",
      });
    } catch (err) {
      if (!singleOwnerOverride && isSelfApprovalError(err)) {
        setSodOverrideContext({ kind: "approve" });
        pushToast({
          tone: "warn",
          title: "Independent reviewer required",
          detail: "You drafted this ECO. Another reviewer can approve, or use Single-Owner Admin Override if you are the sole owner.",
        });
      } else {
        reportApiError(`Approve ${eco.eco_id}`, err);
      }
    } finally {
      setBusyAction(null);
    }
  };

  const handleRequestChanges = async () => {
    if (!eco || !requestChangesNote.trim()) {
      pushToast({ tone: "warn", title: "Enter a note describing the requested changes" });
      return;
    }
    setBusyAction("request_changes");
    try {
      await bomcadApi.requestEcoChanges(activeTenant, eco.eco_id, {
        company: activeCompany,
        note: requestChangesNote.trim(),
      });
      await refreshEco();
      setShowRequestChanges(false);
      setRequestChangesNote("");
      pushToast({ tone: "ok", title: `Returned ${eco.eco_id} for changes` });
    } catch (err) {
      reportApiError(`Request changes on ${eco.eco_id}`, err);
    } finally {
      setBusyAction(null);
    }
  };

  const handleReject = async () => {
    if (!eco || !rejectReason.trim()) {
      pushToast({ tone: "warn", title: "A rejection reason is required" });
      return;
    }
    setBusyAction("reject");
    try {
      await bomcadApi.rejectEco(activeTenant, eco.eco_id, {
        company: activeCompany,
        reason: rejectReason.trim(),
      });
      await refreshEco();
      setShowRejectForm(false);
      setRejectReason("");
      pushToast({ tone: "ok", title: `Rejected ${eco.eco_id}` });
    } catch (err) {
      reportApiError(`Reject ${eco.eco_id}`, err);
    } finally {
      setBusyAction(null);
    }
  };

  const handleStageSignoff = async (
    stageId: string,
    stageName: string,
    decision: "approved" | "changes_requested" | "rejected",
    role?: string,
    singleOwnerOverride = false,
  ) => {
    if (!eco) return;
    const comment = stageComments[stageId]?.trim() || undefined;
    setBusyAction(`signoff-${stageId}`);
    setSodOverrideContext(null);
    try {
      const res = await bomcadApi.signoffEco(activeTenant, eco.eco_id, {
        company: activeCompany,
        stage_id: stageId,
        stage_name: stageName,
        role,
        decision,
        comment,
        single_owner_override: singleOwnerOverride,
      });
      await refreshEco();
      setStageComments((prev) => ({ ...prev, [stageId]: "" }));
      pushToast({
        tone: "ok",
        title: `Recorded ${decision.replace(/_/g, " ")} for ${stageName}`,
        detail: res.auto_approved
          ? `All required CCB stages & checklist items complete — ${eco.eco_id} is now Approved!`
          : res.remaining_stages.length > 0
            ? `${res.remaining_stages.length} stage(s) remaining.`
            : undefined,
      });
    } catch (err) {
      if (!singleOwnerOverride && decision === "approved" && isSelfApprovalError(err)) {
        setSodOverrideContext({ kind: "signoff", stageId, stageName, role, comment });
        pushToast({
          tone: "warn",
          title: "Independent reviewer required for this stage",
          detail: "Use Single-Owner Admin Override below if you are the sole workspace owner.",
        });
      } else {
        reportApiError(`Sign-off ${stageName}`, err);
      }
    } finally {
      setBusyAction(null);
    }
  };

  const handleToggleChecklist = async (itemId: string, nextCompleted: boolean) => {
    if (!eco) return;
    setBusyAction(`chk-${itemId}`);
    try {
      const res = await bomcadApi.updateEcoChecklistItem(activeTenant, eco.eco_id, itemId, {
        company: activeCompany,
        completed: nextCompleted,
      });
      await refreshEco();
      if (res.auto_approved) {
        pushToast({
          tone: "ok",
          title: `Checklist complete — ${eco.eco_id} Approved!`,
          detail: "All required checklist items and CCB stages are now satisfied.",
        });
      }
    } catch (err) {
      reportApiError("Update checklist item", err);
    } finally {
      setBusyAction(null);
    }
  };

  const handlePushToWorkOrders = async () => {
    if (!eco || selectedWoIds.length === 0) {
      pushToast({ tone: "warn", title: "Select at least one open work order" });
      return;
    }
    setBusyAction("push-wo");
    try {
      const res = await bomcadApi.pushEcoToWorkOrders(activeTenant, eco.eco_id, {
        company: activeCompany,
        work_order_ids: selectedWoIds,
      });
      await Promise.all([
        refreshEco(),
        queryClient.invalidateQueries({ queryKey: ["master", activeTenant, "work-orders"] }),
      ]);
      const summary = `Updated ${res.updated_count} work order(s)${
        res.updated_work_order_ids.length > 0 ? `: ${res.updated_work_order_ids.join(", ")}` : ""
      }${res.skipped_work_order_ids.length > 0 ? ` (${res.skipped_work_order_ids.length} skipped)` : ""}.`;
      setPushWoSummary(summary);
      pushToast({
        tone: "ok",
        title: "Pushed BOM redlines to open work orders",
        detail: summary,
      });
    } catch (err) {
      reportApiError("Push BOM redlines to work orders", err);
    } finally {
      setBusyAction(null);
    }
  };

  const handleExportJira = async () => {
    if (!eco) return;
    setBusyAction("jira");
    try {
      const res = await bomcadApi.exportEcoToJira(activeTenant, {
        company: activeCompany,
        eco_id: eco.eco_id,
        project_key: jiraProjectKey.trim() || "ENG",
        issue_type: jiraIssueType.trim() || "Task",
        webhook_url: jiraWebhookUrl.trim() || undefined,
        stamp_issue_key: true,
      });
      setJiraResult(res);
      await refreshEco();
      pushToast({
        tone: "ok",
        title: `Exported ${eco.eco_id} to JIRA`,
        detail: res.external_issue_key
          ? `Issue key ${res.external_issue_key} stamped (${res.export_status}).`
          : `Status: ${res.export_status}.`,
      });
    } catch (err) {
      reportApiError("Export ECO to JIRA", err);
    } finally {
      setBusyAction(null);
    }
  };

  const handlePostComment = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!eco || !commentBody.trim()) return;
    setPostingComment(true);
    try {
      await bomcadApi.postEcoComment(activeTenant, eco.eco_id, {
        company: activeCompany,
        body: commentBody.trim(),
      });
      setCommentBody("");
      await refreshEco();
    } catch (err) {
      reportApiError("Post ECO comment", err);
    } finally {
      setPostingComment(false);
    }
  };

  const comments = Array.isArray(commentsQuery.data?.comments)
    ? commentsQuery.data.comments
    : Array.isArray(detail?.comments)
      ? detail.comments
      : [];
  const signoffs = Array.isArray(detail?.signoffs) ? detail.signoffs : [];
  const checklist = Array.isArray(detail?.checklist) ? detail.checklist : [];
  const currentBomLines = Array.isArray(detail?.current_bom_lines) ? detail.current_bom_lines : [];
  const openWorkOrders = Array.isArray(detail?.open_work_orders) ? detail.open_work_orders : [];
  const approvalProgress = detail?.approval_progress ?? {
    ready_to_approve: false,
    remaining_stages: [],
    incomplete_required_checklist_count: 0,
  };
  const whereUsedParents = Array.isArray(whereUsedQuery.data?.parents)
    ? whereUsedQuery.data.parents
    : [];
  const statusLower = String(eco?.status ?? "draft").toLowerCase();
  const isOverdue = useMemo(() => {
    if (!eco?.due_date) return false;
    if (statusLower === "implemented" || statusLower === "rejected") return false;
    return eco.due_date < todayIsoDate();
  }, [eco?.due_date, statusLower]);

  return (
    <DrawerModal
      open={Boolean(ecoId)}
      onClose={onClose}
      title={eco ? `${eco.eco_id} · ${eco.title}` : `ECO ${ecoId ?? ""}`}
      subtitle={
        eco
          ? `${eco.part_id} · Rev ${eco.from_rev} → ${eco.to_rev} · ${formatLaneLabel(eco.lane)}${
              eco.effective_date ? ` · Effective ${eco.effective_date}` : ""
            }`
          : "Loading engineering change details…"
      }
      variant="drawer"
      width="xl"
      testId="eco-detail-drawer"
    >
      {detailQuery.isLoading || !detail || !eco ? (
        <div style={{ fontSize: "var(--text-sm)", color: "var(--text-secondary)", padding: 12 }}>
          Loading engineering review package…
        </div>
      ) : (
        <div style={{ display: "flex", flexDirection: "column", gap: 16 }}>
          {/* Status, Metadata & Origin Strip */}
          <div style={{ display: "flex", flexWrap: "wrap", gap: 6, alignItems: "center" }}>
            <span className={`badge ${statusBadgeClass(eco.status)}`} data-testid="eco-detail-status">
              {formatEcoStatus(eco.status)}
            </span>
            <span className="badge badge-teal">{formatLaneLabel(eco.lane)}</span>
            {eco.priority && (
              <span
                className={`badge ${
                  eco.priority === "critical" || eco.priority === "high"
                    ? "badge-red"
                    : "badge-neutral"
                }`}
              >
                Priority: {eco.priority}
              </span>
            )}
            {eco.assignee && <span className="badge badge-neutral">Assignee: {eco.assignee}</span>}
            {eco.due_date && (
              <span className={`badge ${isOverdue ? "badge-red" : "badge-neutral"} mono`}>
                <Clock size={11} />
                <span>{isOverdue ? `Overdue SLA (${eco.due_date})` : `Due ${eco.due_date}`}</span>
              </span>
            )}
            {eco.effective_date && (
              <span className="badge badge-blue mono">DATUV {eco.effective_date}</span>
            )}
            {eco.external_issue_key && (
              <span className="badge badge-teal mono" data-testid="eco-detail-jira-key">
                JIRA {eco.external_issue_key}
              </span>
            )}
            {eco.source_ncr_id && (
              <span className="badge badge-orange mono">From {eco.source_ncr_id}</span>
            )}
            {eco.source_capa_id && (
              <span className="badge badge-orange mono">From {eco.source_capa_id}</span>
            )}
          </div>

          {eco.reason && (
            <div style={{ fontSize: "var(--text-sm)", color: "var(--text-secondary)" }}>
              <strong>Change Reason:</strong> {eco.reason}
            </div>
          )}

          {eco.changes_requested_note && (
            <div className="banner banner-warn">
              <AlertTriangle size={15} style={{ color: "var(--status-orange)", flexShrink: 0 }} />
              <span>
                <strong>Changes Requested:</strong> {eco.changes_requested_note}
              </span>
            </div>
          )}

          {eco.rejected_reason && (
            <div className="banner banner-error">
              <XCircle size={15} style={{ color: "var(--status-red)", flexShrink: 0 }} />
              <span>
                <strong>Rejected:</strong> {eco.rejected_reason}
              </span>
            </div>
          )}

          {/* Lifecycle Action Bar */}
          <div
            style={{
              display: "flex",
              flexWrap: "wrap",
              gap: 6,
              padding: 10,
              borderRadius: "var(--radius-sm)",
              border: "1px solid var(--border-hairline)",
              background: "var(--bg-panel)",
            }}
          >
            {(statusLower === "draft" || statusLower === "changes_requested") && (
              <button
                type="button"
                className="btn btn-primary"
                disabled={busyAction !== null}
                onClick={() => void handleSubmitForReview()}
                data-testid="eco-detail-submit-btn"
              >
                <Send size={12} />
                <span>{busyAction === "submit" ? "Submitting…" : "Submit for Review"}</span>
              </button>
            )}
            {(statusLower === "draft" || statusLower === "in_review" || statusLower === "changes_requested") && (
              <button
                type="button"
                className="btn"
                disabled={busyAction !== null}
                onClick={() => void handleApprove(false)}
                data-testid="eco-detail-approve-btn"
              >
                <CheckCircle2 size={12} />
                <span>{busyAction === "approve" ? "Approving…" : "Approve"}</span>
              </button>
            )}
            {statusLower !== "implemented" && statusLower !== "rejected" && (
              <>
                <button
                  type="button"
                  className="btn"
                  disabled={busyAction !== null}
                  onClick={() => {
                    setShowRequestChanges((v) => !v);
                    setShowRejectForm(false);
                  }}
                  data-testid="eco-detail-request-changes-btn"
                >
                  <AlertTriangle size={12} />
                  <span>Request Changes</span>
                </button>
                <button
                  type="button"
                  className="btn btn-danger"
                  disabled={busyAction !== null}
                  onClick={() => {
                    setShowRejectForm((v) => !v);
                    setShowRequestChanges(false);
                  }}
                  data-testid="eco-detail-reject-btn"
                >
                  <XCircle size={12} />
                  <span>Reject</span>
                </button>
              </>
            )}
            {statusLower !== "implemented" && (
              <button
                type="button"
                className={`btn ${statusLower === "approved" ? "btn-primary" : ""}`}
                disabled={statusLower !== "approved" || busyAction !== null}
                title={statusLower === "approved" ? "Implement ECO and apply BOM/routing redlines" : "Approve ECO first"}
                onClick={() => onOpenImplement(eco)}
                data-testid="eco-detail-implement-btn"
              >
                <Play size={12} />
                <span>{statusLower === "approved" ? "Implement ECO" : "Approve to Implement"}</span>
              </button>
            )}
            {statusLower !== "implemented" && (
              <button
                type="button"
                className="btn"
                onClick={() => (editingDraft ? setEditingDraft(false) : openEditDraft())}
                data-testid="eco-detail-edit-btn"
              >
                <Edit3 size={12} />
                <span>{editingDraft ? "Cancel Edit" : "Edit Draft"}</span>
              </button>
            )}
            <button
              type="button"
              className="btn"
              onClick={() => setShowJiraPanel((v) => !v)}
              data-testid="eco-detail-export-jira-btn"
            >
              <ExternalLink size={12} />
              <span>Export to JIRA</span>
            </button>
          </div>

          {/* Explicit Single-Owner Admin Override Callout (triggered on separation-of-duties 403) */}
          {sodOverrideContext && (
            <div
              className="banner banner-warn"
              data-testid="eco-self-approval-override-box"
              style={{ flexDirection: "column", alignItems: "flex-start", gap: 8 }}
            >
              <div style={{ display: "flex", alignItems: "center", gap: 6, fontWeight: 650 }}>
                <ShieldAlert size={15} style={{ color: "var(--status-orange)" }} />
                <span>Separation of Duties Blocked Self-Approval</span>
              </div>
              <div style={{ fontSize: "var(--text-xs)", color: "var(--text-secondary)" }}>
                You drafted this ECO, so the active workflow expects an independent reviewer. If you are operating as a sole workspace owner, you can record an audited Single-Owner Admin Override.
              </div>
              <div style={{ display: "flex", gap: 8 }}>
                <button
                  type="button"
                  className="btn btn-primary"
                  data-testid="eco-single-owner-override-btn"
                  disabled={busyAction !== null}
                  onClick={() => {
                    if (sodOverrideContext.kind === "approve") {
                      void handleApprove(true);
                    } else {
                      void handleStageSignoff(
                        sodOverrideContext.stageId,
                        sodOverrideContext.stageName,
                        "approved",
                        sodOverrideContext.role,
                        true,
                      );
                    }
                  }}
                >
                  <ShieldCheck size={13} />
                  <span>Approve with Single-Owner Admin Override</span>
                </button>
                <button
                  type="button"
                  className="btn"
                  onClick={() => setSodOverrideContext(null)}
                >
                  Dismiss
                </button>
              </div>
            </div>
          )}

          {/* Inline Request Changes Form */}
          {showRequestChanges && (
            <div className="card" style={{ padding: 10 }}>
              <div style={{ display: "flex", flexDirection: "column", gap: 8 }}>
                <label className="form-field">
                  <span>Changes Requested Note</span>
                  <textarea
                    className="textarea"
                    rows={2}
                    placeholder="Describe what needs to be updated before approval (supports @mentions)…"
                    value={requestChangesNote}
                    onChange={(e) => setRequestChangesNote(e.target.value)}
                    data-testid="eco-request-changes-input"
                  />
                </label>
                <div style={{ display: "flex", justifyContent: "flex-end", gap: 6 }}>
                  <button type="button" className="btn" onClick={() => setShowRequestChanges(false)}>
                    Cancel
                  </button>
                  <button
                    type="button"
                    className="btn btn-primary"
                    disabled={busyAction !== null}
                    onClick={() => void handleRequestChanges()}
                    data-testid="eco-request-changes-confirm-btn"
                  >
                    Return for Changes
                  </button>
                </div>
              </div>
            </div>
          )}

          {/* Inline Reject Form */}
          {showRejectForm && (
            <div className="card" style={{ padding: 10 }}>
              <div style={{ display: "flex", flexDirection: "column", gap: 8 }}>
                <label className="form-field">
                  <span>Rejection Reason (required)</span>
                  <textarea
                    className="textarea"
                    rows={2}
                    placeholder="State why this engineering change is rejected…"
                    value={rejectReason}
                    onChange={(e) => setRejectReason(e.target.value)}
                    data-testid="eco-reject-reason-input"
                  />
                </label>
                <div style={{ display: "flex", justifyContent: "flex-end", gap: 6 }}>
                  <button type="button" className="btn" onClick={() => setShowRejectForm(false)}>
                    Cancel
                  </button>
                  <button
                    type="button"
                    className="btn btn-danger"
                    disabled={busyAction !== null}
                    onClick={() => void handleReject()}
                    data-testid="eco-reject-confirm-btn"
                  >
                    Confirm Rejection
                  </button>
                </div>
              </div>
            </div>
          )}

          {/* Inline JIRA Export Panel */}
          {showJiraPanel && (
            <div className="card" data-testid="eco-jira-export-panel">
              <div className="card-header">
                <h3 className="card-title">
                  <ExternalLink size={13} />
                  <span>Export ECO to JIRA</span>
                </h3>
              </div>
              <div className="card-body" style={{ display: "flex", flexDirection: "column", gap: 10 }}>
                <div style={{ display: "grid", gridTemplateColumns: "1fr 1fr 1.6fr", gap: 8 }}>
                  <label className="form-field">
                    <span>Project Key</span>
                    <input
                      className="input mono"
                      value={jiraProjectKey}
                      onChange={(e) => setJiraProjectKey(e.target.value)}
                      data-testid="eco-jira-project-input"
                    />
                  </label>
                  <label className="form-field">
                    <span>Issue Type</span>
                    <input
                      className="input"
                      value={jiraIssueType}
                      onChange={(e) => setJiraIssueType(e.target.value)}
                    />
                  </label>
                  <label className="form-field">
                    <span>Webhook URL (optional)</span>
                    <input
                      className="input mono"
                      placeholder="https://… (blank generates payload + key)"
                      value={jiraWebhookUrl}
                      onChange={(e) => setJiraWebhookUrl(e.target.value)}
                    />
                  </label>
                </div>
                <div style={{ display: "flex", justifyContent: "flex-end", gap: 6 }}>
                  <button type="button" className="btn" onClick={() => setShowJiraPanel(false)}>
                    Close
                  </button>
                  <button
                    type="button"
                    className="btn btn-primary"
                    disabled={busyAction === "jira"}
                    onClick={() => void handleExportJira()}
                    data-testid="eco-jira-export-submit-btn"
                  >
                    <ExternalLink size={12} />
                    <span>{busyAction === "jira" ? "Exporting…" : "Export & Stamp Key"}</span>
                  </button>
                </div>
                {jiraResult && (
                  <div className="banner banner-ok" data-testid="eco-jira-export-result">
                    <span>
                      Stamped <strong className="mono">{jiraResult.external_issue_key || jiraResult.project_key}</strong> ({jiraResult.export_status}) · Deep link{" "}
                      <span className="mono">{jiraResult.deep_link}</span>
                    </span>
                  </div>
                )}
              </div>
            </div>
          )}

          {/* Inline Draft Editor (`patchEco`) */}
          {editingDraft && (
            <div className="card" data-testid="eco-edit-draft-panel">
              <div className="card-header">
                <h3 className="card-title">
                  <Edit3 size={13} />
                  <span>Edit ECO Draft &amp; Redlines</span>
                </h3>
              </div>
              <div className="card-body" style={{ display: "flex", flexDirection: "column", gap: 10 }}>
                <div style={{ display: "grid", gridTemplateColumns: "2fr 1fr 1fr", gap: 8 }}>
                  <label className="form-field">
                    <span>Title</span>
                    <input className="input" value={editTitle} onChange={(e) => setEditTitle(e.target.value)} />
                  </label>
                  <label className="form-field">
                    <span>From Rev</span>
                    <input className="input mono" value={editFromRev} onChange={(e) => setEditFromRev(e.target.value)} />
                  </label>
                  <label className="form-field">
                    <span>To Rev</span>
                    <input className="input mono" value={editToRev} onChange={(e) => setEditToRev(e.target.value)} />
                  </label>
                </div>
                <label className="form-field">
                  <span>Reason</span>
                  <input className="input" value={editReason} onChange={(e) => setEditReason(e.target.value)} />
                </label>
                <div style={{ display: "grid", gridTemplateColumns: "repeat(auto-fit, minmax(145px, 1fr))", gap: 8 }}>
                  <label className="form-field">
                    <span>Workflow</span>
                    <select className="select" value={editWorkflowId} onChange={(e) => setEditWorkflowId(e.target.value)}>
                      <option value="">Default for lane</option>
                      {workflows.map((wf) => (
                        <option key={wf.workflow_id} value={wf.workflow_id}>
                          {wf.name}
                        </option>
                      ))}
                    </select>
                  </label>
                  <label className="form-field">
                    <span>Lane</span>
                    <select className="select" value={editLane} onChange={(e) => setEditLane(e.target.value)}>
                      <option value="standard_ccb">Standard CCB</option>
                      <option value="special_order_fast_track">Special-Order Fast-Track</option>
                      <option value="quality_capa_fix">Quality / CAPA</option>
                    </select>
                  </label>
                  <label className="form-field">
                    <span>Priority</span>
                    <select className="select" value={editPriority} onChange={(e) => setEditPriority(e.target.value)}>
                      <option value="low">Low</option>
                      <option value="normal">Normal</option>
                      <option value="high">High</option>
                      <option value="critical">Critical</option>
                    </select>
                  </label>
                  <label className="form-field">
                    <span>Assignee</span>
                    <input
                      className="input"
                      list="eco-detail-member-options"
                      value={editAssignee}
                      onChange={(e) => setEditAssignee(e.target.value)}
                      placeholder="Assign engineer"
                    />
                  </label>
                  <label className="form-field">
                    <span>Due Date (SLA)</span>
                    <input type="date" className="input mono" value={editDueDate} onChange={(e) => setEditDueDate(e.target.value)} />
                  </label>
                  <label className="form-field">
                    <span>Effective Date (DATUV)</span>
                    <input type="date" className="input mono" value={editEffectiveDate} onChange={(e) => setEditEffectiveDate(e.target.value)} />
                  </label>
                </div>

                {/* Edit BOM Redlines */}
                <div style={{ borderTop: "1px solid var(--border-hairline)", paddingTop: 8, display: "flex", flexDirection: "column", gap: 6 }}>
                  <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center" }}>
                    <strong style={{ fontSize: "var(--text-xs)" }}>BOM Redlines ({editBomChanges.length})</strong>
                    <button
                      type="button"
                      className="btn"
                      style={{ padding: "2px 8px", fontSize: "var(--text-xs)" }}
                      onClick={() =>
                        setEditBomChanges((prev) => [
                          ...prev,
                          { action: "add", part_id: "", qty_per: "1", unit: "ea" },
                        ])
                      }
                    >
                      <Plus size={11} />
                      <span>Add BOM Line</span>
                    </button>
                  </div>
                  {editBomChanges.map((ch, idx) => (
                    <div key={idx} style={{ display: "grid", gridTemplateColumns: "110px 1fr 1fr 70px auto", gap: 6, alignItems: "center" }}>
                      <select
                        className="select"
                        value={ch.action}
                        onChange={(e) =>
                          setEditBomChanges((prev) =>
                            prev.map((row, i) => (i === idx ? { ...row, action: e.target.value } : row)),
                          )
                        }
                      >
                        {BOM_ACTIONS.map((a) => (
                          <option key={a} value={a}>
                            {a.replace(/_/g, " ")}
                          </option>
                        ))}
                      </select>
                      <input
                        className="input mono"
                        list="eco-detail-item-options"
                        placeholder="Part ID"
                        value={ch.part_id}
                        onChange={(e) =>
                          setEditBomChanges((prev) =>
                            prev.map((row, i) => (i === idx ? { ...row, part_id: e.target.value } : row)),
                          )
                        }
                      />
                      <input
                        className="input mono"
                        list="eco-detail-item-options"
                        placeholder={ch.action === "replace_part" ? "Replacement Part ID" : "Note"}
                        value={ch.action === "replace_part" ? ch.replacement_part_id ?? "" : ch.note ?? ""}
                        onChange={(e) =>
                          setEditBomChanges((prev) =>
                            prev.map((row, i) =>
                              i === idx
                                ? ch.action === "replace_part"
                                  ? { ...row, replacement_part_id: e.target.value }
                                  : { ...row, note: e.target.value }
                                : row,
                            ),
                          )
                        }
                      />
                      <input
                        className="input mono num"
                        placeholder="Qty"
                        disabled={ch.action === "remove"}
                        value={String(ch.qty_per ?? "1")}
                        onChange={(e) =>
                          setEditBomChanges((prev) =>
                            prev.map((row, i) => (i === idx ? { ...row, qty_per: e.target.value } : row)),
                          )
                        }
                      />
                      <button
                        type="button"
                        className="btn-icon btn-ghost"
                        style={{ color: "var(--status-red)" }}
                        onClick={() => setEditBomChanges((prev) => prev.filter((_, i) => i !== idx))}
                      >
                        <Trash2 size={12} />
                      </button>
                    </div>
                  ))}
                </div>

                {/* Edit Routing Changes */}
                <div style={{ borderTop: "1px solid var(--border-hairline)", paddingTop: 8, display: "flex", flexDirection: "column", gap: 6 }}>
                  <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center" }}>
                    <strong style={{ fontSize: "var(--text-xs)" }}>Routing Changes ({editRoutingChanges.length})</strong>
                    <button
                      type="button"
                      className="btn"
                      style={{ padding: "2px 8px", fontSize: "var(--text-xs)" }}
                      onClick={() =>
                        setEditRoutingChanges((prev) => [
                          ...prev,
                          {
                            action: "update",
                            seq: (prev.length + 1) * 10,
                            op_name: "",
                            work_center: "",
                            setup_min: "15",
                            run_min_per_unit: "5",
                          },
                        ])
                      }
                    >
                      <Plus size={11} />
                      <span>Add Routing Step</span>
                    </button>
                  </div>
                  {editRoutingChanges.map((rc, idx) => (
                    <div key={idx} style={{ display: "grid", gridTemplateColumns: "92px 62px 1fr 110px 68px 68px auto", gap: 6, alignItems: "center" }}>
                      <select
                        className="select"
                        value={rc.action}
                        onChange={(e) =>
                          setEditRoutingChanges((prev) =>
                            prev.map((row, i) => (i === idx ? { ...row, action: e.target.value } : row)),
                          )
                        }
                      >
                        {ROUTING_ACTIONS.map((a) => (
                          <option key={a} value={a}>
                            {a}
                          </option>
                        ))}
                      </select>
                      <input
                        type="number"
                        className="input mono num"
                        placeholder="Seq"
                        value={rc.seq}
                        onChange={(e) =>
                          setEditRoutingChanges((prev) =>
                            prev.map((row, i) => (i === idx ? { ...row, seq: Number(e.target.value) || 10 } : row)),
                          )
                        }
                      />
                      <input
                        className="input"
                        placeholder="Operation name"
                        value={rc.op_name ?? ""}
                        onChange={(e) =>
                          setEditRoutingChanges((prev) =>
                            prev.map((row, i) => (i === idx ? { ...row, op_name: e.target.value } : row)),
                          )
                        }
                      />
                      <input
                        className="input mono"
                        placeholder="Work Center"
                        value={rc.work_center ?? ""}
                        onChange={(e) =>
                          setEditRoutingChanges((prev) =>
                            prev.map((row, i) => (i === idx ? { ...row, work_center: e.target.value } : row)),
                          )
                        }
                      />
                      <input
                        className="input mono num"
                        placeholder="Setup"
                        title="Setup minutes"
                        value={String(rc.setup_min ?? "")}
                        onChange={(e) =>
                          setEditRoutingChanges((prev) =>
                            prev.map((row, i) => (i === idx ? { ...row, setup_min: e.target.value } : row)),
                          )
                        }
                      />
                      <input
                        className="input mono num"
                        placeholder="Run"
                        title="Run minutes per unit"
                        value={String(rc.run_min_per_unit ?? "")}
                        onChange={(e) =>
                          setEditRoutingChanges((prev) =>
                            prev.map((row, i) => (i === idx ? { ...row, run_min_per_unit: e.target.value } : row)),
                          )
                        }
                      />
                      <button
                        type="button"
                        className="btn-icon btn-ghost"
                        style={{ color: "var(--status-red)" }}
                        onClick={() => setEditRoutingChanges((prev) => prev.filter((_, i) => i !== idx))}
                      >
                        <Trash2 size={12} />
                      </button>
                    </div>
                  ))}
                </div>

                <div style={{ display: "flex", justifyContent: "flex-end", gap: 6 }}>
                  <button type="button" className="btn" onClick={() => setEditingDraft(false)}>
                    Cancel
                  </button>
                  <button
                    type="button"
                    className="btn btn-primary"
                    disabled={busyAction === "patch"}
                    onClick={() => void handleSaveDraft()}
                    data-testid="eco-edit-save-btn"
                  >
                    {busyAction === "patch" ? "Saving…" : "Save ECO Draft"}
                  </button>
                </div>

                <datalist id="eco-detail-member-options">
                  {members.map((m) => (
                    <option key={m.user_id} value={m.display_name || m.email}>
                      {m.email}
                    </option>
                  ))}
                </datalist>
                <datalist id="eco-detail-item-options">
                  {liveItems.map((it) => (
                    <option key={it.id} value={it.id}>
                      {it.name}
                    </option>
                  ))}
                </datalist>
              </div>
            </div>
          )}

          {/* CCB Stage Sign-Off Matrix */}
          <div className="card" data-testid="eco-ccb-signoff-matrix">
            <div className="card-header">
              <h3 className="card-title">
                <ShieldCheck size={14} />
                <span>
                  CCB Approval Stages{detail.workflow ? ` · ${detail.workflow.name}` : ""}
                </span>
              </h3>
              <span className={`badge ${approvalProgress.ready_to_approve ? "badge-green" : "badge-amber"}`}>
                {approvalProgress.ready_to_approve
                  ? "All Stages Satisfied"
                  : `${approvalProgress.remaining_stages.length} stage(s) pending`}
              </span>
            </div>
            <div className="card-body" style={{ display: "flex", flexDirection: "column", gap: 10 }}>
              {(!detail.workflow || !Array.isArray(detail.workflow.stages) || detail.workflow.stages.length === 0) ? (
                <div style={{ fontSize: "var(--text-xs)", color: "var(--text-secondary)" }}>
                  No multi-stage workflow linked yet. Submit for review or assign a workflow to enable stage sign-offs.
                </div>
              ) : (
                detail.workflow.stages
                  .slice()
                  .sort((a, b) => (a.order ?? 0) - (b.order ?? 0))
                  .map((stage) => {
                    const stageSignoffs = signoffs.filter((s) => s.stage_id === stage.stage_id);
                    const approvedCount = stageSignoffs.filter((s) => s.decision === "approved").length;
                    const minNeeded = stage.min_approvals ?? 1;
                    const satisfied = approvedCount >= minNeeded;
                    const canAct = statusLower !== "implemented" && statusLower !== "rejected";
                    return (
                      <div
                        key={stage.stage_id}
                        data-testid={`eco-stage-${stage.stage_id}`}
                        style={{
                          border: "1px solid var(--border-hairline)",
                          borderRadius: "var(--radius-sm)",
                          padding: 10,
                          background: "var(--bg-panel)",
                          display: "flex",
                          flexDirection: "column",
                          gap: 8,
                        }}
                      >
                        <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", flexWrap: "wrap", gap: 6 }}>
                          <div>
                            <strong style={{ fontSize: "var(--text-sm)" }}>
                              Step {stage.order ?? 1}: {stage.name}
                            </strong>
                            <span className="badge badge-neutral" style={{ marginLeft: 6 }}>
                              {(stage.mode || "parallel") === "parallel" ? "Parallel" : "Sequential"}
                            </span>
                            <span style={{ fontSize: "var(--text-xs)", color: "var(--text-secondary)", marginLeft: 8 }}>
                              Roles: {stage.roles.join(", ")} · Need {minNeeded}
                            </span>
                          </div>
                          <span className={`badge ${satisfied ? "badge-green" : "badge-amber"}`}>
                            {satisfied ? `Approved (${approvedCount}/${minNeeded})` : `Pending (${approvedCount}/${minNeeded})`}
                          </span>
                        </div>

                        {stageSignoffs.length > 0 && (
                          <div style={{ display: "flex", flexDirection: "column", gap: 4 }}>
                            {stageSignoffs.map((s) => (
                              <div
                                key={s.id}
                                style={{
                                  display: "flex",
                                  justifyContent: "space-between",
                                  alignItems: "center",
                                  fontSize: "var(--text-xs)",
                                  padding: "4px 8px",
                                  borderRadius: "var(--radius-sm)",
                                  background: "var(--bg-card)",
                                }}
                              >
                                <span>
                                  <strong>{s.actor_name}</strong> ({s.role})
                                  {s.comment ? ` — ${s.comment}` : ""}
                                </span>
                                <span
                                  className={`badge ${
                                    s.decision === "approved"
                                      ? "badge-green"
                                      : s.decision === "rejected"
                                        ? "badge-red"
                                        : "badge-orange"
                                  }`}
                                >
                                  {s.decision.replace(/_/g, " ")}
                                </span>
                              </div>
                            ))}
                          </div>
                        )}

                        {canAct && (
                          <div style={{ display: "flex", gap: 6, flexWrap: "wrap", alignItems: "center" }}>
                            <input
                              className="input"
                              style={{ flex: 1, minWidth: 160, fontSize: "var(--text-xs)" }}
                              placeholder="Optional sign-off comment…"
                              value={stageComments[stage.stage_id] ?? ""}
                              onChange={(e) =>
                                setStageComments((prev) => ({ ...prev, [stage.stage_id]: e.target.value }))
                              }
                            />
                            <button
                              type="button"
                              className="btn btn-primary"
                              style={{ padding: "3px 8px", fontSize: "var(--text-xs)" }}
                              disabled={busyAction !== null}
                              data-testid={`eco-signoff-approve-${stage.stage_id}`}
                              onClick={() =>
                                void handleStageSignoff(
                                  stage.stage_id,
                                  stage.name,
                                  "approved",
                                  stage.roles[0],
                                )
                              }
                            >
                              Approve
                            </button>
                            <button
                              type="button"
                              className="btn"
                              style={{ padding: "3px 8px", fontSize: "var(--text-xs)" }}
                              disabled={busyAction !== null}
                              data-testid={`eco-signoff-changes-${stage.stage_id}`}
                              onClick={() =>
                                void handleStageSignoff(
                                  stage.stage_id,
                                  stage.name,
                                  "changes_requested",
                                  stage.roles[0],
                                )
                              }
                            >
                              Request Changes
                            </button>
                            <button
                              type="button"
                              className="btn btn-danger"
                              style={{ padding: "3px 8px", fontSize: "var(--text-xs)" }}
                              disabled={busyAction !== null}
                              data-testid={`eco-signoff-reject-${stage.stage_id}`}
                              onClick={() =>
                                void handleStageSignoff(
                                  stage.stage_id,
                                  stage.name,
                                  "rejected",
                                  stage.roles[0],
                                )
                              }
                            >
                              Reject
                            </button>
                          </div>
                        )}
                      </div>
                    );
                  })
              )}
            </div>
          </div>

          {/* Interactive Pre-Approval Checklist */}
          <div className="card" data-testid="eco-checklist-section">
            <div className="card-header">
              <h3 className="card-title">
                <CheckSquare size={14} />
                <span>Release Checklist ({checklist.filter((c) => c.completed).length}/{checklist.length})</span>
              </h3>
              {approvalProgress.incomplete_required_checklist_count > 0 && (
                <span className="badge badge-amber">
                  {approvalProgress.incomplete_required_checklist_count} required remaining
                </span>
              )}
            </div>
            <div className="card-body" style={{ display: "flex", flexDirection: "column", gap: 6 }}>
              {checklist.length === 0 ? (
                <div style={{ fontSize: "var(--text-xs)", color: "var(--text-secondary)" }}>
                  Checklist items are seeded automatically when an ECO is submitted for review.
                </div>
              ) : (
                checklist.map((item) => (
                  <label
                    key={item.id}
                    style={{
                      display: "flex",
                      alignItems: "center",
                      justifyContent: "space-between",
                      gap: 10,
                      padding: "6px 8px",
                      borderRadius: "var(--radius-sm)",
                      border: "1px solid var(--border-hairline)",
                      cursor: statusLower === "implemented" ? "default" : "pointer",
                      background: item.completed ? "var(--bg-panel)" : undefined,
                    }}
                  >
                    <span style={{ display: "inline-flex", alignItems: "center", gap: 8, fontSize: "var(--text-sm)" }}>
                      <input
                        type="checkbox"
                        checked={item.completed}
                        disabled={statusLower === "implemented" || busyAction === `chk-${item.id}`}
                        data-testid={`eco-checklist-item-${item.id}`}
                        onChange={(e) => void handleToggleChecklist(item.id, e.target.checked)}
                      />
                      <span style={{ textDecoration: item.completed ? "line-through" : undefined }}>
                        {item.label}
                      </span>
                      {item.required && <span className="badge badge-amber">Required</span>}
                    </span>
                    {item.completed && item.completed_by && (
                      <span className="mono" style={{ fontSize: "var(--text-xs)", color: "var(--text-muted)" }}>
                        {item.completed_by}
                      </span>
                    )}
                  </label>
                ))
              )}
            </div>
          </div>

          {/* Current BOM Lines + BOM Redlines + Routing Changes */}
          <div className="card" data-testid="eco-bom-routing-section">
            <div className="card-header">
              <h3 className="card-title">
                <Layers size={14} />
                <span>BOM Redlines, Current BOM &amp; Routing Changes</span>
              </h3>
              <span className="badge badge-neutral mono">
                DATUV: {eco.effective_date || "Immediate"}
              </span>
            </div>
            <div className="card-body" style={{ display: "flex", flexDirection: "column", gap: 12 }}>
              {/* Current BOM Lines */}
              <div>
                <div style={{ fontSize: "var(--text-xs)", fontWeight: 650, color: "var(--text-muted)", marginBottom: 6 }}>
                  CURRENT RELEASED BOM FOR {eco.part_id} ({currentBomLines.length} LINES)
                </div>
                {currentBomLines.length === 0 ? (
                  <div style={{ fontSize: "var(--text-xs)", color: "var(--text-secondary)" }}>
                    No existing BOM lines found for {eco.part_id}. Adding BOM redlines will create the revision BOM upon implementation.
                  </div>
                ) : (
                  <div className="table-wrap">
                    <table className="data-table">
                      <thead>
                        <tr>
                          <th>Component</th>
                          <th className="align-right">Qty Per</th>
                          <th>Unit</th>
                          <th>Op Seq</th>
                        </tr>
                      </thead>
                      <tbody>
                        {currentBomLines.map((line, i) => (
                          <tr key={`${line.component_item_id}-${i}`}>
                            <td className="mono" style={{ fontWeight: 650 }}>{line.component_item_id}</td>
                            <td className="align-right mono num">{line.qty_per}</td>
                            <td className="mono">{line.unit}</td>
                            <td className="mono">{line.operation_seq ?? "—"}</td>
                          </tr>
                        ))}
                      </tbody>
                    </table>
                  </div>
                )}
              </div>

              {/* Proposed BOM Redlines */}
              <div>
                <div style={{ fontSize: "var(--text-xs)", fontWeight: 650, color: "var(--text-muted)", marginBottom: 6 }}>
                  PROPOSED BOM REDLINES ({(eco.bom_changes ?? []).length})
                </div>
                {(!eco.bom_changes || eco.bom_changes.length === 0) ? (
                  <div style={{ fontSize: "var(--text-xs)", color: "var(--text-secondary)" }}>No BOM line changes attached.</div>
                ) : (
                  <div style={{ display: "flex", flexWrap: "wrap", gap: 6 }}>
                    {eco.bom_changes.map((ch, idx) => {
                      const b = formatBomBadge(ch);
                      return (
                        <span key={idx} className={`badge ${b.cls} mono`}>
                          {b.label}
                          {ch.note ? ` · ${ch.note}` : ""}
                        </span>
                      );
                    })}
                  </div>
                )}
              </div>

              {/* Proposed Routing Changes */}
              <div>
                <div style={{ fontSize: "var(--text-xs)", fontWeight: 650, color: "var(--text-muted)", marginBottom: 6, display: "flex", alignItems: "center", gap: 4 }}>
                  <Wrench size={12} />
                  <span>PROPOSED ROUTING CHANGES ({(eco.routing_changes ?? []).length})</span>
                </div>
                {(!eco.routing_changes || eco.routing_changes.length === 0) ? (
                  <div style={{ fontSize: "var(--text-xs)", color: "var(--text-secondary)" }}>No routing operation changes attached.</div>
                ) : (
                  <div style={{ display: "flex", flexDirection: "column", gap: 6 }}>
                    {eco.routing_changes.map((rc, idx) => {
                      const b = formatRoutingBadge(rc);
                      return (
                        <div
                          key={idx}
                          style={{
                            display: "flex",
                            justifyContent: "space-between",
                            alignItems: "center",
                            flexWrap: "wrap",
                            gap: 6,
                            padding: "5px 8px",
                            borderRadius: "var(--radius-sm)",
                            border: "1px solid var(--border-hairline)",
                            fontSize: "var(--text-xs)",
                          }}
                        >
                          <span className={`badge ${b.cls} mono`}>{b.label}</span>
                          <span className="mono" style={{ color: "var(--text-secondary)" }}>
                            {rc.setup_min !== undefined ? `Setup ${rc.setup_min}m` : ""}
                            {rc.run_min_per_unit !== undefined ? ` · Run ${rc.run_min_per_unit}m/ea` : ""}
                            {rc.instructions ? ` · ${rc.instructions}` : ""}
                          </span>
                        </div>
                      );
                    })}
                  </div>
                )}
              </div>
            </div>
          </div>

          {/* Open Work Orders & 1-Click Push BOM Redlines */}
          <div className="card" data-testid="eco-push-wo-section">
            <div className="card-header">
              <h3 className="card-title">
                <GitBranch size={14} />
                <span>Open Work Orders ({openWorkOrders.length})</span>
              </h3>
              {openWorkOrders.length > 0 && (
                <button
                  type="button"
                  className="btn btn-primary"
                  style={{ padding: "4px 10px", fontSize: "var(--text-xs)" }}
                  disabled={busyAction === "push-wo" || selectedWoIds.length === 0}
                  onClick={() => void handlePushToWorkOrders()}
                  data-testid="eco-push-work-orders-btn"
                >
                  <Play size={11} />
                  <span>
                    {busyAction === "push-wo"
                      ? "Pushing…"
                      : `Push BOM Redlines to ${selectedWoIds.length} Work Order(s)`}
                  </span>
                </button>
              )}
            </div>
            <div className="card-body" style={{ display: "flex", flexDirection: "column", gap: 6 }}>
              {pushWoSummary && (
                <div className="banner banner-ok" data-testid="eco-push-wo-summary">
                  <span>{pushWoSummary}</span>
                </div>
              )}
              {openWorkOrders.length === 0 ? (
                <div style={{ fontSize: "var(--text-xs)", color: "var(--text-secondary)" }}>
                  No open work orders currently reference {eco.part_id}.
                </div>
              ) : (
                openWorkOrders.map((wo) => {
                  const checked = selectedWoIds.includes(wo.id);
                  return (
                    <label
                      key={wo.id}
                      style={{
                        display: "flex",
                        alignItems: "center",
                        justifyContent: "space-between",
                        gap: 8,
                        padding: "6px 8px",
                        borderRadius: "var(--radius-sm)",
                        border: "1px solid var(--border-hairline)",
                        fontSize: "var(--text-xs)",
                        cursor: "pointer",
                      }}
                    >
                      <span style={{ display: "inline-flex", alignItems: "center", gap: 8 }}>
                        <input
                          type="checkbox"
                          checked={checked}
                          onChange={(e) =>
                            setSelectedWoIds((prev) =>
                              e.target.checked
                                ? [...prev, wo.id]
                                : prev.filter((id) => id !== wo.id),
                            )
                          }
                        />
                        <strong className="mono">{wo.id}</strong>
                        <span className="mono">{wo.item_id} (Rev {wo.revision || "—"})</span>
                        <span>Qty {wo.qty_ordered}</span>
                      </span>
                      <span className="badge badge-neutral">{wo.status || "open"}</span>
                    </label>
                  );
                })
              )}
            </div>
          </div>

          {/* Where Used (CS15) Summary */}
          <div className="card" data-testid="eco-where-used-section">
            <div className="card-header">
              <h3 className="card-title">
                <ListTree size={14} />
                <span>Where Used (CS15) · {eco.part_id}</span>
              </h3>
              <span className="badge badge-teal mono">
                {whereUsedQuery.isLoading
                  ? "Checking…"
                  : `${whereUsedQuery.data?.total_parents ?? 0} parent assemblies`}
              </span>
            </div>
            <div className="card-body">
              {whereUsedParents.length === 0 ? (
                <div style={{ fontSize: "var(--text-xs)", color: "var(--text-secondary)" }}>
                  Top-level assembly or not referenced as a component in any parent BOM.
                </div>
              ) : (
                <div className="table-wrap">
                  <table className="data-table">
                    <thead>
                      <tr>
                        <th>Parent Assembly</th>
                        <th>Depth</th>
                        <th className="align-right">Qty / Cumul.</th>
                        <th className="align-right">Open WOs / SOs</th>
                      </tr>
                    </thead>
                    <tbody>
                      {whereUsedParents.map((p, idx) => (
                        <tr key={`${p.parent_part_id}-${idx}`}>
                          <td>
                            <div className="mono" style={{ fontWeight: 650 }}>
                              {p.parent_part_id}{" "}
                              <span className="badge badge-neutral">Rev {p.parent_rev || "—"}</span>
                            </div>
                            <div style={{ fontSize: "var(--text-xs)", color: "var(--text-secondary)" }}>
                              {p.parent_name}
                            </div>
                          </td>
                          <td className="mono">L{p.depth}</td>
                          <td className="align-right mono num">
                            {p.qty_per} / {p.cumulative_qty_per} {p.unit}
                          </td>
                          <td className="align-right mono num">
                            {p.open_work_orders} WO · {p.open_sales_orders} SO
                          </td>
                        </tr>
                      ))}
                    </tbody>
                  </table>
                </div>
              )}
            </div>
          </div>

          {/* Threaded @mention Comments */}
          <div className="card" data-testid="eco-comments-section">
            <div className="card-header">
              <h3 className="card-title">
                <MessageSquare size={14} />
                <span>Review Discussion &amp; Audit Thread ({comments.length})</span>
              </h3>
            </div>
            <div className="card-body" style={{ display: "flex", flexDirection: "column", gap: 10 }}>
              {comments.length === 0 ? (
                <div style={{ fontSize: "var(--text-xs)", color: "var(--text-secondary)" }}>
                  No review comments yet. Use <span className="mono">@name</span> to notify engineers or quality reviewers.
                </div>
              ) : (
                <div style={{ display: "flex", flexDirection: "column", gap: 8 }}>
                  {comments.map((c) => (
                    <div
                      key={c.id}
                      style={{
                        padding: 8,
                        borderRadius: "var(--radius-sm)",
                        border: "1px solid var(--border-hairline)",
                        background: "var(--bg-panel)",
                        fontSize: "var(--text-sm)",
                      }}
                    >
                      <div style={{ display: "flex", justifyContent: "space-between", fontSize: "var(--text-xs)", marginBottom: 4 }}>
                        <strong>{c.author_name}</strong>
                        <span className="mono" style={{ color: "var(--text-muted)" }}>
                          {c.created_at.slice(0, 16).replace("T", " ")}
                        </span>
                      </div>
                      <div style={{ whiteSpace: "pre-wrap" }}>{c.body}</div>
                      {c.mentions && c.mentions.length > 0 && (
                        <div style={{ display: "flex", gap: 4, flexWrap: "wrap", marginTop: 4 }}>
                          {c.mentions.map((m) => (
                            <span key={m} className="badge badge-blue mono">
                              @{m}
                            </span>
                          ))}
                        </div>
                      )}
                    </div>
                  ))}
                </div>
              )}

              <form onSubmit={(e) => void handlePostComment(e)} style={{ display: "flex", flexDirection: "column", gap: 6 }}>
                {members.length > 0 && (
                  <div style={{ display: "flex", flexWrap: "wrap", gap: 4, alignItems: "center" }}>
                    <span style={{ fontSize: "var(--text-xs)", color: "var(--text-muted)" }}>Mention:</span>
                    {members.slice(0, 6).map((m) => {
                      const handle = m.email.split("@")[0];
                      return (
                        <button
                          key={m.user_id}
                          type="button"
                          className="btn"
                          style={{ padding: "1px 6px", fontSize: "var(--text-xs)" }}
                          onClick={() =>
                            setCommentBody((prev) => `${prev}${prev && !prev.endsWith(" ") ? " " : ""}@${handle} `)
                          }
                        >
                          @{handle}
                        </button>
                      );
                    })}
                  </div>
                )}
                <div style={{ display: "flex", gap: 6 }}>
                  <input
                    className="input"
                    style={{ flex: 1 }}
                    placeholder="Add a review comment (supports @mentions)…"
                    value={commentBody}
                    onChange={(e) => setCommentBody(e.target.value)}
                    data-testid="eco-comment-input"
                  />
                  <button
                    type="submit"
                    className="btn btn-primary"
                    disabled={postingComment || !commentBody.trim()}
                    data-testid="eco-comment-submit-btn"
                  >
                    <Send size={12} />
                    <span>{postingComment ? "Posting…" : "Post"}</span>
                  </button>
                </div>
              </form>
            </div>
          </div>
        </div>
      )}
    </DrawerModal>
  );
}
