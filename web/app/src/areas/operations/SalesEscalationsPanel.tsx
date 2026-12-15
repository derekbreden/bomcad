import React, { useEffect, useMemo, useRef, useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import {
  AlertTriangle,
  ArrowRight,
  CheckCircle2,
  Clock,
  Download,
  Link2,
  MessageSquare,
  Paperclip,
  Plus,
  RefreshCw,
  Reply,
  Send,
  Upload,
} from "lucide-react";
import { apiDownloadBinary, bomcadApi } from "../../api/client";
import { DrawerModal } from "../../components/DrawerModal";
import { RowActionMenu } from "../../components/RowActionMenu";
import { formatEnumLabel, formatStatusLabel } from "../../lib/enumLabels";
import { triggerBlobDownload } from "../../lib/format";
import { consumeNavHint, useNavHintListener } from "../../lib/navHints";
import { useAppState, useCapabilities } from "../../state/AppStateContext";
import type { InspectedRecord } from "../../types/domain";

export interface SalesEscalationsPanelProps {
  tenant: string;
  company: string;
  isLiveServerConnected: boolean;
  focusEscalationId?: string | null;
  onFocusConsumed?: () => void;
  autoOpenCreate?: boolean;
  initialCreateDepartment?: string | null;
  onAutoOpenCreateConsumed?: () => void;
  onOpenOrder: (orderId: string) => void;
  onOpenProposal: (proposalId: string) => void;
  onInspect: (rec: InspectedRecord) => void;
  onToast: (toast: { tone: "ok" | "warn" | "error" | "info"; title: string; detail?: string }) => void;
  onError: (context: string, err: unknown) => void;
}

interface HubAssignee {
  user_id: string;
  display_name: string;
  email: string;
  roles: string[];
  role_labels?: string[];
}

interface HubComment {
  id: string;
  escalation_id: string;
  parent_comment_id?: string | null;
  body: string;
  internal_only: boolean;
  author_user_id: string;
  author_name: string;
  author_email?: string | null;
  created_at: string;
}

interface HubAttachment {
  id: string;
  escalation_id: string;
  file_id: string;
  filename: string;
  mime_type: string;
  byte_size: number;
  label?: string | null;
  uploaded_by: string;
  uploaded_by_name: string;
  uploaded_at: string;
  download_url?: string;
}

interface HubEscalation {
  id: string;
  company: string;
  department: string;
  title: string;
  summary: string;
  status: string;
  priority: string;
  pre_order: boolean;
  entity_kind: string;
  entity_id?: string | null;
  customer_id?: string | null;
  customer_name?: string | null;
  quote_id?: string | null;
  assignee_user_id?: string | null;
  assignee_user_name?: string | null;
  assignee_user_email?: string | null;
  assignee_role?: string | null;
  created_by: string;
  created_by_name: string;
  created_at: string;
  updated_at: string;
  sla_hours: number;
  sla_due_at: string;
  is_overdue: boolean;
  hours_remaining: number;
  comment_count: number;
  attachment_count: number;
  resolved_at?: string | null;
  resolved_by?: string | null;
  resolved_by_name?: string | null;
  resolution_note?: string | null;
  comments?: HubComment[];
  attachments?: HubAttachment[];
  available_assignees?: HubAssignee[];
}

interface HubListResponse {
  company: string;
  total: number;
  overdue_count: number;
  pre_order_count: number;
  department_counts: Record<string, number>;
  escalations: HubEscalation[];
}

const DEPARTMENTS = [
  { key: "All", label: "All" },
  { key: "finance", label: "Finance" },
  { key: "engineering", label: "Engineering" },
  { key: "operations", label: "Operations" },
  { key: "quality", label: "Quality" },
  { key: "sales", label: "Sales" },
] as const;

type DepartmentKey = (typeof DEPARTMENTS)[number]["key"];

function resolveDepartmentFilterKey(raw: string | null): DepartmentKey | null {
  if (!raw) return null;
  const key = raw.trim().toLowerCase();
  if (!key) return null;
  if (key === "all") return "All";
  if (key === "finance" || key === "books") return "finance";
  if (key === "engineering" || key === "eng") return "engineering";
  if (
    key === "operations" ||
    key === "ops" ||
    key === "planning" ||
    key === "purchasing" ||
    key === "warehouse" ||
    key === "shop_floor"
  ) {
    return "operations";
  }
  if (key === "quality" || key === "qa") return "quality";
  if (key === "sales") return "sales";
  return null;
}

function normalizeRoleKey(raw: string): string {
  return raw
    .trim()
    .replace(/([a-z0-9])([A-Z])/g, "$1_$2")
    .toLowerCase()
    .replace(/[^a-z0-9]+/g, "_")
    .replace(/^_+|_+$/g, "");
}

const ENTITY_KINDS = [
  { value: "pre_order", label: "Pre-order" },
  { value: "sales_order", label: "Sales Order" },
  { value: "quote", label: "Quote" },
  { value: "customer", label: "Customer" },
  { value: "purchase_order", label: "Purchase Order" },
  { value: "work_order", label: "Work Order" },
  { value: "eco", label: "Engineering Change (ECO)" },
  { value: "ncr", label: "Non-Conformance (NCR)" },
  { value: "general", label: "General" },
] as const;

const MAX_ATTACHMENT_BYTES = 10 * 1024 * 1024;

function deptLabel(dept?: string | null): string {
  switch ((dept ?? "").toLowerCase()) {
    case "finance":
      return "Finance";
    case "engineering":
      return "Engineering";
    case "operations":
      return "Operations";
    case "quality":
      return "Quality";
    case "sales":
      return "Sales";
    default:
      return formatEnumLabel(dept ?? "sales");
  }
}

function deptBadgeClass(dept?: string | null): string {
  switch ((dept ?? "").toLowerCase()) {
    case "finance":
      return "badge-orange";
    case "engineering":
      return "badge-blue";
    case "operations":
      return "badge-teal";
    case "quality":
      return "badge-amber";
    default:
      return "badge-neutral";
  }
}

function priorityBadgeClass(prio?: string | null): string {
  switch ((prio ?? "normal").toLowerCase()) {
    case "urgent":
      return "badge-red";
    case "high":
      return "badge-orange";
    case "low":
      return "badge-neutral";
    default:
      return "badge-teal";
  }
}

function statusMeta(status?: string | null): { label: string; signal: "ok" | "run" | "warn" | "err" | "neutral" } {
  switch ((status ?? "open").toLowerCase()) {
    case "in_progress":
      return { label: "In Progress", signal: "run" };
    case "waiting_on_requester":
      return { label: "Waiting on Requester", signal: "warn" };
    case "resolved":
      return { label: "Resolved", signal: "ok" };
    case "closed":
      return { label: "Closed", signal: "neutral" };
    default:
      return { label: "Open", signal: "err" };
  }
}

function entityKindLabel(kind?: string | null): string {
  const found = ENTITY_KINDS.find((k) => k.value === (kind ?? "").toLowerCase());
  return found ? found.label : formatEnumLabel(kind ?? "general");
}

function formatTs(iso?: string | null): string {
  if (!iso) return "—";
  const d = new Date(iso);
  if (Number.isNaN(d.getTime())) return iso;
  return d.toLocaleString(undefined, {
    month: "short",
    day: "numeric",
    hour: "numeric",
    minute: "2-digit",
  });
}

function formatSlaLabel(item: HubEscalation): { text: string; tone: "err" | "warn" | "ok" | "neutral" } {
  if (item.status === "resolved" || item.status === "closed") {
    return { text: "Completed", tone: "ok" };
  }
  if (item.is_overdue) {
    const past = Math.abs(item.hours_remaining);
    return { text: `Overdue ${past.toFixed(1)}h`, tone: "err" };
  }
  if (item.hours_remaining <= 4) {
    return { text: `${item.hours_remaining.toFixed(1)}h left`, tone: "warn" };
  }
  return { text: `${item.hours_remaining.toFixed(1)}h left`, tone: "neutral" };
}

function formatBytes(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes <= 0) return "0 B";
  if (bytes >= 1024 * 1024) return `${(bytes / (1024 * 1024)).toFixed(2)} MB`;
  if (bytes >= 1024) return `${Math.round(bytes / 1024)} KB`;
  return `${bytes} B`;
}

function fileToBase64(file: File): Promise<string> {
  return new Promise((resolve, reject) => {
    const reader = new FileReader();
    reader.onload = () => {
      const raw = typeof reader.result === "string" ? reader.result : "";
      const idx = raw.indexOf(";base64,");
      resolve(idx >= 0 ? raw.slice(idx + 8) : raw);
    };
    reader.onerror = () => reject(new Error("Could not read selected file"));
    reader.readAsDataURL(file);
  });
}

function isTerminalEscalationStatus(status?: string): boolean {
  const normalized = (status ?? "").trim().toLowerCase();
  return normalized === "resolved" || normalized === "closed";
}

export function SalesEscalationsPanel({
  tenant,
  company,
  isLiveServerConnected,
  focusEscalationId,
  onFocusConsumed,
  autoOpenCreate,
  initialCreateDepartment,
  onAutoOpenCreateConsumed,
  onOpenOrder,
  onInspect,
  onToast,
  onError,
}: SalesEscalationsPanelProps) {
  const { activeRoles } = useAppState();
  const caps = useCapabilities();
  const normalizedRoles = useMemo(
    () => activeRoles.map(normalizeRoleKey).filter(Boolean),
    [activeRoles],
  );
  const isAuditor =
    !caps.is_admin &&
    ((normalizedRoles.length > 0 && normalizedRoles.every((r) => r === "auditor")) ||
      (!caps.is_agent && !caps.can_write_draft));
  const canMutateEscalations =
    !caps.is_agent &&
    !isAuditor &&
    (caps.can_write_draft ||
      caps.can_write_sales ||
      caps.can_edit_engineering_master ||
      caps.can_edit_planning_params ||
      caps.can_manage_procurement ||
      caps.can_post_stock ||
      caps.can_release_production ||
      caps.can_manage_quality ||
      caps.can_manage_finance_master ||
      caps.is_admin);
  const queryClient = useQueryClient();

  const [department, setDepartment] = useState<DepartmentKey>("All");
  const [statusMode, setStatusMode] = useState<"active" | "all" | "resolved">("active");
  const [overdueOnly, setOverdueOnly] = useState(false);
  const [preOrderOnly, setPreOrderOnly] = useState(false);

  const [selectedId, setSelectedId] = useState<string | null>(null);
  const [createOpen, setCreateOpen] = useState(false);

  // New escalation form state
  const [newDept, setNewDept] = useState<string>("finance");
  const [newTitle, setNewTitle] = useState("");
  const [newSummary, setNewSummary] = useState("");
  const [newPriority, setNewPriority] = useState("normal");
  const [newSlaHours, setNewSlaHours] = useState("");
  const [newPreOrder, setNewPreOrder] = useState(true);
  const [newEntityKind, setNewEntityKind] = useState("sales_order");
  const [newEntityId, setNewEntityId] = useState("");
  const [newCustomerId, setNewCustomerId] = useState("");
  const [newCustomerName, setNewCustomerName] = useState("");
  const [newQuoteId, setNewQuoteId] = useState("");
  const [newAssigneeId, setNewAssigneeId] = useState("");
  const [creating, setCreating] = useState(false);

  // Detail drawer state
  const [patchingDetail, setPatchingDetail] = useState(false);
  const [linkOrderId, setLinkOrderId] = useState("");
  const [commentBody, setCommentBody] = useState("");
  const [commentInternal, setCommentInternal] = useState(false);
  const [replyParentId, setReplyParentId] = useState<string | null>(null);
  const [postingComment, setPostingComment] = useState(false);

  const [attachMode, setAttachMode] = useState<"upload" | "existing">("upload");
  const [attachLabel, setAttachLabel] = useState("");
  const [attachFileId, setAttachFileId] = useState("");
  const [uploadingAttachment, setUploadingAttachment] = useState(false);
  const [downloadingAttachmentId, setDownloadingAttachmentId] = useState<string | null>(null);
  const fileInputRef = useRef<HTMLInputElement | null>(null);

  useNavHintListener(() => {
    const deptHint = consumeNavHint("bomcad.sales.escalationDept");
    const resolved = resolveDepartmentFilterKey(deptHint);
    if (resolved) {
      setDepartment(resolved);
    }
  });

  useEffect(() => {
    if (!focusEscalationId) return;
    setSelectedId(focusEscalationId);
    onFocusConsumed?.();
  }, [focusEscalationId, onFocusConsumed]);

  useEffect(() => {
    if (!autoOpenCreate) return;
    if (canMutateEscalations) {
      const resolved = resolveDepartmentFilterKey(initialCreateDepartment ?? null);
      if (resolved && resolved !== "All") {
        setNewDept(resolved);
      }
      setCreateOpen(true);
    }
    onAutoOpenCreateConsumed?.();
  }, [autoOpenCreate, initialCreateDepartment, canMutateEscalations, onAutoOpenCreateConsumed]);

  const handleDownloadAttachment = async (att: HubAttachment) => {
    setDownloadingAttachmentId(att.id);
    try {
      const { blob, filename } = await apiDownloadBinary(
        `/tenants/${encodeURIComponent(tenant)}/files/${encodeURIComponent(att.file_id)}`,
        { method: "GET", accept: "*/*" },
      );
      triggerBlobDownload(blob, att.filename || filename);
    } catch (err) {
      onError(`Download attachment ${att.filename}`, err);
    } finally {
      setDownloadingAttachmentId(null);
    }
  };

  const [resolveNote, setResolveNote] = useState("");
  const [resolveStatus, setResolveStatus] = useState<"resolved" | "closed">("resolved");
  const [resolving, setResolving] = useState(false);

  // Unfiltered summary query keeps department, overdue, and pre-order counts accurate across filters
  const summaryQuery = useQuery({
    queryKey: ["hub-escalations-summary", tenant, company],
    queryFn: async () =>
      (await bomcadApi.listHubEscalations(tenant, { company })) as unknown as HubListResponse,
    enabled: isLiveServerConnected,
    retry: false,
  });

  const listQuery = useQuery({
    queryKey: ["hub-escalations", tenant, company, department, overdueOnly, preOrderOnly],
    queryFn: async () =>
      (await bomcadApi.listHubEscalations(tenant, {
        company,
        department: department === "All" ? undefined : department,
        overdue_only: overdueOnly ? true : undefined,
        pre_order_only: preOrderOnly ? true : undefined,
      })) as unknown as HubListResponse,
    enabled: isLiveServerConnected,
    retry: false,
  });

  const detailQuery = useQuery({
    queryKey: ["hub-escalation-detail", tenant, selectedId],
    queryFn: async () =>
      (await bomcadApi.getHubEscalation(tenant, selectedId!)) as unknown as HubEscalation,
    enabled: isLiveServerConnected && Boolean(selectedId),
    retry: false,
  });

  const membersQuery = useQuery({
    queryKey: ["tenant-members-escalations", tenant],
    queryFn: async () => {
      try {
        return await bomcadApi.listTenantMembers(tenant);
      } catch {
        return { tenant, members: [] };
      }
    },
    enabled: isLiveServerConnected && (createOpen || Boolean(selectedId)),
    retry: false,
  });

  const tenantFilesQuery = useQuery({
    queryKey: ["tenant-files-escalations", tenant, company],
    queryFn: async () => {
      try {
        return await bomcadApi.listTenantFiles(tenant, { company });
      } catch {
        return { files: [] };
      }
    },
    enabled: isLiveServerConnected && Boolean(selectedId) && attachMode === "existing",
    retry: false,
  });

  const summary = summaryQuery.data;
  const listData = listQuery.data;

  const visibleItems = useMemo(() => {
    const raw = listData?.escalations ?? [];
    if (statusMode === "active") {
      return raw.filter((item) => !isTerminalEscalationStatus(item.status));
    }
    if (statusMode === "resolved") {
      return raw.filter((item) => isTerminalEscalationStatus(item.status));
    }
    return raw;
  }, [listData, statusMode]);

  const summaryItems = useMemo(
    () =>
      Array.isArray(summary?.escalations)
        ? summary.escalations
        : Array.isArray(listData?.escalations)
          ? listData.escalations
          : null,
    [summary, listData],
  );

  const statusScopedSummary = useMemo(() => {
    if (!summaryItems) return null;
    if (statusMode === "active") {
      return summaryItems.filter((item) => !isTerminalEscalationStatus(item.status));
    }
    if (statusMode === "resolved") {
      return summaryItems.filter((item) => isTerminalEscalationStatus(item.status));
    }
    return summaryItems;
  }, [summaryItems, statusMode]);

  const deptCounts = useMemo(() => {
    if (!statusScopedSummary) {
      return summary?.department_counts ?? listData?.department_counts ?? {};
    }
    const counts: Record<string, number> = {};
    for (const item of statusScopedSummary) {
      counts[item.department] = (counts[item.department] ?? 0) + 1;
    }
    return counts;
  }, [statusScopedSummary, summary, listData]);

  const totalCount = useMemo(() => {
    if (statusScopedSummary) {
      return statusScopedSummary.length;
    }
    return summary?.total ?? listData?.total ?? 0;
  }, [statusScopedSummary, summary, listData]);

  const activeCount = useMemo(
    () => (summaryItems ? summaryItems.filter((t) => !isTerminalEscalationStatus(t.status)).length : 0),
    [summaryItems],
  );

  const resolvedCount = useMemo(
    () => (summaryItems ? summaryItems.filter((t) => isTerminalEscalationStatus(t.status)).length : 0),
    [summaryItems],
  );

  const allCount = summaryItems ? summaryItems.length : (summary?.total ?? listData?.total ?? 0);

  const detail = detailQuery.data ?? null;

  const availableAssignees = useMemo<HubAssignee[]>(() => {
    if (detail?.available_assignees && detail.available_assignees.length > 0) {
      return detail.available_assignees;
    }
    const members = membersQuery.data?.members ?? [];
    return members
      .filter((m) => m.is_active !== false)
      .map((m) => ({
        user_id: m.user_id,
        display_name: m.display_name || m.email,
        email: m.email,
        roles: m.roles ?? [],
      }));
  }, [detail, membersQuery.data]);

  const invalidateHub = async (ticketId?: string) => {
    const tasks: Promise<unknown>[] = [
      queryClient.invalidateQueries({ queryKey: ["hub-escalations", tenant] }),
      queryClient.invalidateQueries({ queryKey: ["hub-escalations-summary", tenant] }),
      queryClient.invalidateQueries({ queryKey: ["sales-escalations", tenant] }),
    ];
    if (ticketId) {
      tasks.push(queryClient.invalidateQueries({ queryKey: ["hub-escalation-detail", tenant, ticketId] }));
    }
    await Promise.all(tasks);
  };

  const handleCreate = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!newTitle.trim()) {
      onToast({ tone: "error", title: "Enter an escalation title." });
      return;
    }
    setCreating(true);
    try {
      const parsedSla = Number.parseInt(newSlaHours, 10);
      const created = (await bomcadApi.createHubEscalation(tenant, {
        company,
        department: newDept,
        title: newTitle.trim(),
        summary: newSummary.trim(),
        priority: newPriority,
        sla_hours: Number.isFinite(parsedSla) && parsedSla > 0 ? parsedSla : undefined,
        pre_order: newPreOrder,
        entity_kind: newPreOrder ? "pre_order" : newEntityKind,
        entity_id: !newPreOrder && newEntityId.trim() ? newEntityId.trim() : undefined,
        customer_id: newCustomerId.trim() || undefined,
        customer_name: newCustomerName.trim() || undefined,
        quote_id: newQuoteId.trim() || undefined,
        assignee_user_id: newAssigneeId || undefined,
      })) as unknown as HubEscalation;
      await invalidateHub(created?.id);
      setCreateOpen(false);
      setNewTitle("");
      setNewSummary("");
      setNewSlaHours("");
      setNewEntityId("");
      setNewCustomerId("");
      setNewCustomerName("");
      setNewQuoteId("");
      setNewAssigneeId("");
      if (created?.id) setSelectedId(created.id);
      onToast({
        tone: "ok",
        title: `Created escalation ${created?.id ?? ""}`.trim(),
        detail: `Routed to ${deptLabel(newDept)}.`,
      });
    } catch (err) {
      onError("Create escalation", err);
    } finally {
      setCreating(false);
    }
  };

  const handlePatchTicket = async (
    ticketId: string,
    patch: Record<string, unknown>,
    successTitle: string,
  ) => {
    setPatchingDetail(true);
    try {
      await bomcadApi.patchHubEscalation(tenant, ticketId, { company, ...patch });
      await invalidateHub(ticketId);
      onToast({ tone: "ok", title: successTitle });
    } catch (err) {
      onError("Update escalation", err);
    } finally {
      setPatchingDetail(false);
    }
  };

  const handlePostComment = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!detail || !commentBody.trim()) return;
    setPostingComment(true);
    try {
      await bomcadApi.addHubEscalationComment(tenant, detail.id, {
        body: commentBody.trim(),
        parent_comment_id: replyParentId || null,
        internal_only: commentInternal,
      });
      await invalidateHub(detail.id);
      setCommentBody("");
      setReplyParentId(null);
      setCommentInternal(false);
      onToast({ tone: "ok", title: "Comment posted" });
    } catch (err) {
      onError("Post escalation comment", err);
    } finally {
      setPostingComment(false);
    }
  };

  const handleFileUpload = async (file: File | null) => {
    if (!detail || !file) return;
    if (file.size > MAX_ATTACHMENT_BYTES) {
      onToast({ tone: "error", title: "File exceeds the 10 MB attachment limit." });
      return;
    }
    setUploadingAttachment(true);
    try {
      const contentBase64 = await fileToBase64(file);
      await bomcadApi.addHubEscalationAttachment(tenant, detail.id, {
        company,
        filename: file.name,
        mime_type: file.type || undefined,
        content_base64: contentBase64,
        label: attachLabel.trim() || undefined,
      });
      await invalidateHub(detail.id);
      setAttachLabel("");
      if (fileInputRef.current) fileInputRef.current.value = "";
      onToast({ tone: "ok", title: `Attached ${file.name}` });
    } catch (err) {
      onError("Upload escalation attachment", err);
    } finally {
      setUploadingAttachment(false);
    }
  };

  const handleAttachExistingFile = async () => {
    if (!detail || !attachFileId.trim()) return;
    setUploadingAttachment(true);
    try {
      await bomcadApi.addHubEscalationAttachment(tenant, detail.id, {
        company,
        file_id: attachFileId.trim(),
        label: attachLabel.trim() || undefined,
      });
      await invalidateHub(detail.id);
      setAttachFileId("");
      setAttachLabel("");
      onToast({ tone: "ok", title: "Attached workspace file" });
    } catch (err) {
      onError("Attach workspace file", err);
    } finally {
      setUploadingAttachment(false);
    }
  };

  const handleResolve = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!detail || !resolveNote.trim()) {
      onToast({ tone: "error", title: "Enter a resolution note before resolving." });
      return;
    }
    setResolving(true);
    try {
      await bomcadApi.resolveHubEscalation(tenant, detail.id, {
        resolution_note: resolveNote.trim(),
        status: resolveStatus,
      });
      await invalidateHub(detail.id);
      setResolveNote("");
      onToast({
        tone: "ok",
        title: `Escalation ${detail.id} ${resolveStatus === "closed" ? "closed" : "resolved"}`,
      });
    } catch (err) {
      onError("Resolve escalation", err);
    } finally {
      setResolving(false);
    }
  };

  const inspectTicket = (item: HubEscalation) => {
    const st = statusMeta(item.status);
    const sla = formatSlaLabel(item);
    onInspect({
      id: item.id,
      kind: item.pre_order ? "Pre-order Escalation" : "Department Escalation",
      area: "operations",
      title: item.title,
      subtitle: `${deptLabel(item.department)} · ${item.customer_name || item.entity_id || "General"}`,
      status: {
        label: st.label,
        tone: item.is_overdue ? "red" : st.signal === "ok" ? "green" : "orange",
      },
      deepLink: `bomcad://${tenant}/operations/sales/escalations/${item.id}`,
      sections: [
        {
          title: "Ticket & SLA",
          items: [
            { label: "Ticket ID", value: item.id, mono: true },
            { label: "Department", value: deptLabel(item.department) },
            { label: "Priority", value: formatStatusLabel(item.priority) },
            { label: "SLA", value: `${sla.text} (due ${formatTs(item.sla_due_at)})` },
            {
              label: "Assignee",
              value:
                item.assignee_user_name ||
                (item.assignee_role ? formatEnumLabel(item.assignee_role) : "Unassigned"),
            },
            { label: "Record", value: `${entityKindLabel(item.entity_kind)}${item.entity_id ? ` · ${item.entity_id}` : ""}` },
          ],
        },
        {
          title: "Summary",
          items: [
            { label: "Details", value: item.summary || "—" },
            { label: "Created", value: `${item.created_by_name} · ${formatTs(item.created_at)}` },
            ...(item.resolution_note ? [{ label: "Resolution", value: item.resolution_note }] : []),
          ],
        },
      ],
    });
  };

  // Organize detail comments into roots and children
  const commentTree = useMemo(() => {
    const all = detail?.comments ?? [];
    const byParent = new Map<string, HubComment[]>();
    const roots: HubComment[] = [];
    const idSet = new Set(all.map((c) => c.id));
    for (const c of all) {
      if (c.parent_comment_id && idSet.has(c.parent_comment_id)) {
        const list = byParent.get(c.parent_comment_id) ?? [];
        list.push(c);
        byParent.set(c.parent_comment_id, list);
      } else {
        roots.push(c);
      }
    }
    return { roots, byParent };
  }, [detail]);

  const replyTarget = useMemo(
    () => (detail?.comments ?? []).find((c) => c.id === replyParentId) ?? null,
    [detail, replyParentId],
  );

  const isTerminal = isTerminalEscalationStatus(detail?.status);

  return (
    <div
      data-testid="sales-escalations-panel"
      style={{ display: "flex", flexDirection: "column", gap: "var(--gap-md)" }}
    >
      {/* Department, Overdue, Pre-order, and Status Filter Bar */}
      <div className="filter-bar">
        <div className="chip-group">
          {DEPARTMENTS.map((dept) => {
            const active = department === dept.key;
            const count =
              dept.key === "All"
                ? totalCount
                : deptCounts[dept.key] ?? 0;
            return (
              <button
                key={dept.key}
                type="button"
                className={`filter-chip${active ? " active" : ""}`}
                data-testid={`escalations-dept-${dept.key.toLowerCase()}`}
                onClick={() => setDepartment(dept.key)}
              >
                <span>{dept.label}</span>
                {count > 0 && <span className="num cell-muted">{count}</span>}
              </button>
            );
          })}

          <button
            type="button"
            className={`filter-chip${overdueOnly ? " active" : ""}`}
            data-testid="escalations-filter-overdue"
            onClick={() => setOverdueOnly((v) => !v)}
          >
            <Clock size={12} />
            <span>Overdue</span>
            {(summary?.overdue_count ?? 0) > 0 && (
              <span className="num" style={{ color: "var(--err-ink)" }}>
                {summary?.overdue_count}
              </span>
            )}
          </button>

          <button
            type="button"
            className={`filter-chip${preOrderOnly ? " active" : ""}`}
            data-testid="escalations-filter-preorder"
            onClick={() => setPreOrderOnly((v) => !v)}
          >
            <span>Pre-order</span>
            {(summary?.pre_order_count ?? 0) > 0 && (
              <span className="num cell-muted">{summary?.pre_order_count}</span>
            )}
          </button>
        </div>

        <div style={{ display: "flex", gap: 8, alignItems: "center", flexWrap: "wrap" }}>
          <div className="segmented" role="group" aria-label="Escalation status filter">
            <button
              type="button"
              className={statusMode === "active" ? "active" : undefined}
              data-testid="escalations-status-open"
              onClick={() => setStatusMode("active")}
            >
              <span>Active</span>
              {activeCount > 0 && <span className="num cell-muted">{activeCount}</span>}
            </button>
            <button
              type="button"
              className={statusMode === "resolved" ? "active" : undefined}
              data-testid="escalations-status-resolved"
              onClick={() => setStatusMode("resolved")}
            >
              <span>Resolved</span>
              {resolvedCount > 0 && <span className="num cell-muted">{resolvedCount}</span>}
            </button>
            <button
              type="button"
              className={statusMode === "all" ? "active" : undefined}
              data-testid="escalations-status-all"
              onClick={() => setStatusMode("all")}
            >
              <span>All</span>
              {allCount > 0 && <span className="num cell-muted">{allCount}</span>}
            </button>
          </div>
          <button
            type="button"
            className="icon-btn bordered"
            onClick={() => {
              void listQuery.refetch();
              void summaryQuery.refetch();
            }}
            disabled={listQuery.isFetching}
            title="Refresh escalation queue"
          >
            <RefreshCw size={13} />
          </button>
          {canMutateEscalations && (
            <button
              type="button"
              className="btn btn-primary"
              data-testid="escalations-new-btn"
              disabled={!isLiveServerConnected}
              onClick={() => setCreateOpen(true)}
            >
              <Plus size={13} />
              <span>New Escalation</span>
            </button>
          )}
        </div>
      </div>

      {/* Escalations Queue Table */}
      <div className="card">
        {!isLiveServerConnected ? (
          <div className="card-body" style={{ fontSize: "var(--text-sm)", color: "var(--text-muted)" }}>
            Connect to your live workspace to view and triage cross-department escalations.
          </div>
        ) : listQuery.isLoading ? (
          <div className="card-body" style={{ fontSize: "var(--text-sm)", color: "var(--text-muted)" }}>
            Loading cross-department escalations…
          </div>
        ) : visibleItems.length === 0 ? (
          <div
            className="card-body"
            data-testid="escalations-empty-state"
            style={{
              display: "flex",
              alignItems: "center",
              justifyContent: "space-between",
              flexWrap: "wrap",
              gap: 12,
              color: "var(--text-secondary)",
            }}
          >
            <div style={{ display: "flex", alignItems: "flex-start", gap: 10, minWidth: 0 }}>
              <CheckCircle2 size={16} style={{ color: "var(--status-green)", marginTop: 2, flexShrink: 0 }} />
              <div>
                <div className="cell-focal">
                  {statusMode === "active"
                    ? `No active escalations${department !== "All" ? ` in ${deptLabel(department)}` : ""}`
                    : statusMode === "resolved"
                      ? `No resolved or closed escalations${department !== "All" ? ` in ${deptLabel(department)}` : ""}`
                      : "No escalations match the current filters"}
                </div>
                <div className="cell-muted" style={{ fontSize: "var(--text-xs)", marginTop: 2 }}>
                  Route credit holds, engineering questions, or delivery blockers to the right team with SLA tracking.
                </div>
              </div>
            </div>
            <div style={{ display: "flex", alignItems: "center", gap: 8, flexWrap: "wrap" }}>
              {(department !== "All" || overdueOnly || preOrderOnly || statusMode !== "active") && (
                <button
                  type="button"
                  className="btn"
                  data-testid="escalations-empty-clear-filters-btn"
                  onClick={() => {
                    setDepartment("All");
                    setOverdueOnly(false);
                    setPreOrderOnly(false);
                    setStatusMode("active");
                  }}
                >
                  Clear filters
                </button>
              )}
              {canMutateEscalations && (
                <button
                  type="button"
                  className="btn btn-primary"
                  data-testid="escalations-empty-create-btn"
                  disabled={!isLiveServerConnected}
                  onClick={() => {
                    if (department !== "All") {
                      setNewDept(department);
                    }
                    setCreateOpen(true);
                  }}
                >
                  <Plus size={13} />
                  <span>Log escalation</span>
                </button>
              )}
            </div>
          </div>
        ) : (
          <div className="table-wrap">
            <table className="data-table" data-testid="hub-escalations-table">
              <thead>
                <tr>
                  <th>Ticket &amp; Subject</th>
                  <th>Department</th>
                  <th>Priority</th>
                  <th>Status</th>
                  <th>SLA</th>
                  <th>Owner</th>
                  <th className="align-right">Actions</th>
                </tr>
              </thead>
              <tbody>
                {visibleItems.map((item) => {
                  const st = statusMeta(item.status);
                  const sla = formatSlaLabel(item);
                  return (
                    <tr
                      key={item.id}
                      className={selectedId === item.id ? "selected" : undefined}
                      data-testid={`escalation-row-${item.id}`}
                      onClick={() => setSelectedId(item.id)}
                    >
                      <td>
                        <div style={{ display: "flex", alignItems: "center", gap: 6, flexWrap: "wrap" }}>
                          <span className="mono" style={{ fontWeight: 700, fontSize: "12px" }}>
                            {item.id}
                          </span>
                          <span className="cell-focal">{item.title}</span>
                          {item.pre_order && <span className="badge badge-blue">Pre-order</span>}
                        </div>
                        <div
                          className="cell-muted"
                          style={{ fontSize: "11.5px", display: "flex", gap: 8, flexWrap: "wrap", marginTop: 2 }}
                        >
                          <span>
                            {entityKindLabel(item.entity_kind)}
                            {item.entity_id ? ` · ${item.entity_id}` : ""}
                          </span>
                          {item.customer_name && <span>· {item.customer_name}</span>}
                          <span>
                            <MessageSquare size={10} style={{ verticalAlign: "-1px", marginRight: 2 }} />
                            {item.comment_count}
                          </span>
                          <span>
                            <Paperclip size={10} style={{ verticalAlign: "-1px", marginRight: 2 }} />
                            {item.attachment_count}
                          </span>
                        </div>
                      </td>
                      <td>
                        <span className={`badge ${deptBadgeClass(item.department)}`}>
                          {deptLabel(item.department)}
                        </span>
                      </td>
                      <td>
                        <span className={`badge ${priorityBadgeClass(item.priority)}`}>
                          {formatStatusLabel(item.priority)}
                        </span>
                      </td>
                      <td>
                        <span className={`status-signal ${st.signal}`}>
                          <span className="dot" />
                          <span>{st.label}</span>
                        </span>
                      </td>
                      <td>
                        <span className={`status-signal ${sla.tone}`}>
                          <span className="dot" />
                          <span className="mono" style={{ fontSize: "11.5px" }}>
                            {sla.text}
                          </span>
                        </span>
                      </td>
                      <td>
                        <div style={{ fontSize: "12.5px" }}>
                          {item.assignee_user_name || (
                            <span className="cell-muted">
                              {item.assignee_role ? formatEnumLabel(item.assignee_role) : "Unassigned"}
                            </span>
                          )}
                        </div>
                      </td>
                      <td className="r" onClick={(e) => e.stopPropagation()}>
                        <RowActionMenu
                          primary={{
                            label: "Open",
                            testId: `escalation-open-${item.id}`,
                            onClick: () => setSelectedId(item.id),
                          }}
                          overflow={[
                            ...(item.entity_kind === "sales_order" && item.entity_id
                              ? [
                                  {
                                    label: `Open Order ${item.entity_id}`,
                                    onClick: () => onOpenOrder(item.entity_id!),
                                  },
                                ]
                              : []),
                            {
                              label: "Inspect in Side Panel",
                              onClick: () => inspectTicket(item),
                            },
                          ]}
                          menuLabel={`Actions for ${item.id}`}
                        />
                      </td>
                    </tr>
                  );
                })}
              </tbody>
            </table>
          </div>
        )}
      </div>

      {/* Create Escalation Modal */}
      <DrawerModal
        open={createOpen}
        onClose={() => setCreateOpen(false)}
        variant="modal"
        width="md"
        testId="create-escalation-modal"
        title="New Cross-Department Escalation"
        subtitle="Route a pre-order inquiry or record blocker to Finance, Engineering, Operations, Quality, or Sales."
        footer={
          <div style={{ display: "flex", justifyContent: "flex-end", gap: 8 }}>
            <button type="button" className="btn" onClick={() => setCreateOpen(false)}>
              Cancel
            </button>
            <button
              type="submit"
              form="create-escalation-form"
              className="btn btn-primary"
              data-testid="create-escalation-submit-btn"
              disabled={creating || !newTitle.trim()}
            >
              <Send size={13} />
              <span>{creating ? "Creating…" : "Create Escalation"}</span>
            </button>
          </div>
        }
      >
        <form
          id="create-escalation-form"
          onSubmit={(e) => void handleCreate(e)}
          style={{ display: "flex", flexDirection: "column", gap: 12 }}
        >
          <label style={{ display: "inline-flex", alignItems: "center", gap: 8, fontSize: "var(--text-sm)" }}>
            <input
              type="checkbox"
              data-testid="escalation-preorder-checkbox"
              checked={newPreOrder}
              onChange={(e) => setNewPreOrder(e.target.checked)}
            />
            <span>Pre-order escalation (no Sales Order required)</span>
          </label>

          <div className="form-grid">
            <div className="field">
              <label htmlFor="esc-dept">Department</label>
              <select
                id="esc-dept"
                data-testid="escalation-dept-select"
                className="select"
                value={newDept}
                onChange={(e) => setNewDept(e.target.value)}
              >
                {DEPARTMENTS.filter((d) => d.key !== "All").map((d) => (
                  <option key={d.key} value={d.key}>
                    {d.label}
                  </option>
                ))}
              </select>
            </div>
            <div className="field">
              <label htmlFor="esc-prio">Priority</label>
              <select
                id="esc-prio"
                data-testid="escalation-priority-select"
                className="select"
                value={newPriority}
                onChange={(e) => setNewPriority(e.target.value)}
              >
                <option value="low">Low (72h SLA)</option>
                <option value="normal">Normal (24h SLA)</option>
                <option value="high">High (8h SLA)</option>
                <option value="urgent">Urgent (4h SLA)</option>
              </select>
            </div>
            <div className="field">
              <label htmlFor="esc-assignee">Assignee</label>
              <select
                id="esc-assignee"
                data-testid="escalation-assignee-select"
                className="select"
                value={newAssigneeId}
                onChange={(e) => setNewAssigneeId(e.target.value)}
              >
                <option value="">Department queue (unassigned)</option>
                {availableAssignees.map((m) => (
                  <option key={m.user_id} value={m.user_id}>
                    {m.display_name} ({m.email})
                  </option>
                ))}
              </select>
            </div>
            <div className="field">
              <label htmlFor="esc-sla">Custom SLA Hours (optional)</label>
              <input
                id="esc-sla"
                type="number"
                min={1}
                className="input mono num"
                value={newSlaHours}
                onChange={(e) => setNewSlaHours(e.target.value)}
                placeholder="Default by priority"
              />
            </div>
          </div>

          {!newPreOrder && (
            <div className="form-grid">
              <div className="field">
                <label htmlFor="esc-kind">Linked Record Type</label>
                <select
                  id="esc-kind"
                  className="select"
                  value={newEntityKind}
                  onChange={(e) => setNewEntityKind(e.target.value)}
                >
                  {ENTITY_KINDS.filter((k) => k.value !== "pre_order").map((k) => (
                    <option key={k.value} value={k.value}>
                      {k.label}
                    </option>
                  ))}
                </select>
              </div>
              <div className="field">
                <label htmlFor="esc-entity-id">Record ID</label>
                <input
                  id="esc-entity-id"
                  className="input mono"
                  value={newEntityId}
                  onChange={(e) => setNewEntityId(e.target.value)}
                  placeholder="e.g. SO-2026-104 or QT-1001"
                />
              </div>
            </div>
          )}

          <div className="form-grid">
            <div className="field">
              <label htmlFor="esc-cust-id">Customer ID (optional)</label>
              <input
                id="esc-cust-id"
                className="input mono"
                value={newCustomerId}
                onChange={(e) => setNewCustomerId(e.target.value)}
                placeholder="e.g. CUST-101"
              />
            </div>
            <div className="field">
              <label htmlFor="esc-cust-name">Customer Name (optional)</label>
              <input
                id="esc-cust-name"
                className="input"
                value={newCustomerName}
                onChange={(e) => setNewCustomerName(e.target.value)}
                placeholder="Customer or prospect name"
              />
            </div>
            <div className="field">
              <label htmlFor="esc-quote-id">Quote ID (optional)</label>
              <input
                id="esc-quote-id"
                className="input mono"
                value={newQuoteId}
                onChange={(e) => setNewQuoteId(e.target.value)}
                placeholder="e.g. QT-2026-01"
              />
            </div>
          </div>

          <div className="field">
            <label htmlFor="esc-title">Title</label>
            <input
              id="esc-title"
              data-testid="escalation-title-input"
              className="input"
              value={newTitle}
              onChange={(e) => setNewTitle(e.target.value)}
              placeholder="Concise summary of the issue or pre-order question"
              required
            />
          </div>

          <div className="field">
            <label htmlFor="esc-summary">Details &amp; Context</label>
            <textarea
              id="esc-summary"
              data-testid="escalation-summary-input"
              className="textarea"
              rows={4}
              value={newSummary}
              onChange={(e) => setNewSummary(e.target.value)}
              placeholder="Provide specs, credit context, customer deadlines, or requested action…"
            />
          </div>
        </form>
      </DrawerModal>

      {/* Slide-Over Escalation Detail Drawer */}
      <DrawerModal
        open={Boolean(selectedId)}
        onClose={() => {
          setSelectedId(null);
          setReplyParentId(null);
          setLinkOrderId("");
        }}
        variant="drawer"
        width="lg"
        testId="escalation-detail-drawer"
        title={detail ? `${detail.id} — ${detail.title}` : `Escalation ${selectedId ?? ""}`}
        subtitle={
          detail
            ? `${deptLabel(detail.department)} · ${entityKindLabel(detail.entity_kind)}${
                detail.entity_id ? ` ${detail.entity_id}` : ""
              }${detail.customer_name ? ` · ${detail.customer_name}` : ""}`
            : "Loading ticket details…"
        }
      >
        {detailQuery.isLoading || !detail ? (
          <div style={{ fontSize: "var(--text-sm)", color: "var(--text-muted)" }}>
            Loading escalation details, SLA state, threaded comments, and attachments…
          </div>
        ) : (
          <div style={{ display: "flex", flexDirection: "column", gap: 16 }}>
            {/* Live SLA & Record Header Banner */}
            <div
              className={`issue-row${detail.is_overdue ? "" : " warn"}`}
              data-testid="escalation-sla-banner"
              style={{
                borderLeftColor: detail.is_overdue
                  ? "var(--err-dot)"
                  : isTerminal
                    ? "var(--ok-dot)"
                    : "var(--accent)",
              }}
            >
              <div className="issue-head">
                <span style={{ display: "inline-flex", alignItems: "center", gap: 6 }}>
                  {detail.is_overdue ? <AlertTriangle size={13} /> : <Clock size={13} />}
                  <strong>{formatSlaLabel(detail).text}</strong>
                  <span className="cell-muted">· Due {formatTs(detail.sla_due_at)}</span>
                </span>
                <div style={{ display: "flex", gap: 6, alignItems: "center" }}>
                  {detail.pre_order && <span className="badge badge-blue">Pre-order</span>}
                  <span className={`badge ${priorityBadgeClass(detail.priority)}`}>
                    {formatStatusLabel(detail.priority)}
                  </span>
                </div>
              </div>
              {detail.summary && <div className="issue-desc">{detail.summary}</div>}
              <div className="issue-acts" style={{ justifyContent: "space-between", flexWrap: "wrap" }}>
                <span className="cell-muted" style={{ fontSize: "11.5px" }}>
                  Opened by {detail.created_by_name} · {formatTs(detail.created_at)}
                </span>
                {detail.entity_kind === "sales_order" && detail.entity_id && (
                  <button
                    type="button"
                    className="btn-link"
                    onClick={() => {
                      setSelectedId(null);
                      onOpenOrder(detail.entity_id!);
                    }}
                  >
                    Open Sales Order {detail.entity_id} <ArrowRight size={11} style={{ verticalAlign: "-1px" }} />
                  </button>
                )}
              </div>
            </div>

            {/* Triage & Routing Controls */}
            <div className="form-grid">
              <div className="field">
                <label htmlFor="detail-status">Status</label>
                <select
                  id="detail-status"
                  data-testid="escalation-detail-status"
                  className="select"
                  disabled={!canMutateEscalations || patchingDetail}
                  value={detail.status}
                  onChange={(e) =>
                    void handlePatchTicket(
                      detail.id,
                      { status: e.target.value },
                      `Status set to ${statusMeta(e.target.value).label}`,
                    )
                  }
                >
                  <option value="open">Open</option>
                  <option value="in_progress">In Progress</option>
                  <option value="waiting_on_requester">Waiting on Requester</option>
                  <option value="resolved">Resolved</option>
                  <option value="closed">Closed</option>
                </select>
              </div>
              <div className="field">
                <label htmlFor="detail-dept">Department</label>
                <select
                  id="detail-dept"
                  className="select"
                  disabled={!canMutateEscalations || patchingDetail}
                  value={detail.department}
                  onChange={(e) =>
                    void handlePatchTicket(
                      detail.id,
                      { department: e.target.value },
                      `Routed to ${deptLabel(e.target.value)}`,
                    )
                  }
                >
                  {DEPARTMENTS.filter((d) => d.key !== "All").map((d) => (
                    <option key={d.key} value={d.key}>
                      {d.label}
                    </option>
                  ))}
                </select>
              </div>
              <div className="field">
                <label htmlFor="detail-priority">Priority</label>
                <select
                  id="detail-priority"
                  className="select"
                  disabled={!canMutateEscalations || patchingDetail}
                  value={detail.priority}
                  onChange={(e) =>
                    void handlePatchTicket(
                      detail.id,
                      { priority: e.target.value },
                      `Priority set to ${formatStatusLabel(e.target.value)}`,
                    )
                  }
                >
                  <option value="low">Low</option>
                  <option value="normal">Normal</option>
                  <option value="high">High</option>
                  <option value="urgent">Urgent</option>
                </select>
              </div>
              <div className="field">
                <label htmlFor="detail-assignee">Assignee</label>
                <select
                  id="detail-assignee"
                  data-testid="escalation-detail-assignee"
                  className="select"
                  disabled={!canMutateEscalations || patchingDetail}
                  value={detail.assignee_user_id ?? ""}
                  onChange={(e) =>
                    void handlePatchTicket(
                      detail.id,
                      { assignee_user_id: e.target.value || null },
                      e.target.value ? "Assignee updated" : "Assignee cleared",
                    )
                  }
                >
                  <option value="">Unassigned</option>
                  {availableAssignees.map((m) => (
                    <option key={m.user_id} value={m.user_id}>
                      {m.display_name} ({m.email})
                    </option>
                  ))}
                </select>
              </div>
            </div>

            {/* Link Pre-order Ticket to a Sales Order */}
            {detail.pre_order && canMutateEscalations && (
              <div
                style={{
                  display: "flex",
                  gap: 6,
                  alignItems: "center",
                  padding: "8px 10px",
                  borderRadius: "var(--radius-sm)",
                  border: "1px solid var(--border-hairline)",
                  background: "var(--bg-panel)",
                }}
              >
                <Link2 size={13} className="cell-muted" />
                <input
                  className="input mono"
                  style={{ flex: 1 }}
                  value={linkOrderId}
                  onChange={(e) => setLinkOrderId(e.target.value)}
                  placeholder="Link to Sales Order ID (e.g. SO-2026-104)"
                  aria-label="Link to Sales Order ID"
                />
                <button
                  type="button"
                  className="btn"
                  disabled={!linkOrderId.trim() || patchingDetail}
                  onClick={() => {
                    const targetId = linkOrderId.trim();
                    void handlePatchTicket(
                      detail.id,
                      { entity_kind: "sales_order", entity_id: targetId, pre_order: false },
                      `Linked to ${targetId}`,
                    ).then(() => setLinkOrderId(""));
                  }}
                >
                  Link Order
                </button>
              </div>
            )}

            <hr className="drawer-divider" />

            {/* Threaded Comments */}
            <div data-testid="escalation-comments-section">
              <h3 className="drawer-section-title">
                Comments ({(detail.comments ?? []).length})
              </h3>
              {(detail.comments ?? []).length === 0 ? (
                <div className="cell-muted" style={{ fontSize: "var(--text-xs)", marginBottom: 10 }}>
                  No comments yet. Start the discussion below.
                </div>
              ) : (
                <div style={{ display: "flex", flexDirection: "column", gap: 8, marginBottom: 12 }}>
                  {commentTree.roots.map((root) => {
                    const replies = commentTree.byParent.get(root.id) ?? [];
                    return (
                      <div key={root.id} style={{ display: "flex", flexDirection: "column", gap: 6 }}>
                        <div
                          data-testid={`escalation-comment-${root.id}`}
                          style={{
                            padding: "8px 10px",
                            borderRadius: "var(--radius-sm)",
                            border: "1px solid var(--border-hairline)",
                            background: "var(--bg-panel)",
                          }}
                        >
                          <div style={{ display: "flex", justifyContent: "space-between", gap: 8, fontSize: "11.5px" }}>
                            <span style={{ fontWeight: 600 }}>
                              {root.author_name}
                              {root.internal_only && (
                                <span className="badge badge-amber" style={{ marginLeft: 6 }}>
                                  Internal
                                </span>
                              )}
                            </span>
                            <span className="cell-muted">{formatTs(root.created_at)}</span>
                          </div>
                          <div style={{ fontSize: "var(--text-sm)", marginTop: 4 }}>{root.body}</div>
                          {canMutateEscalations && (
                            <div style={{ marginTop: 4 }}>
                              <button
                                type="button"
                                className="btn-link"
                                style={{ fontSize: "11.5px" }}
                                onClick={() => setReplyParentId(root.id)}
                              >
                                <Reply size={11} style={{ verticalAlign: "-1px", marginRight: 3 }} />
                                Reply
                              </button>
                            </div>
                          )}
                        </div>

                        {replies.map((child) => (
                          <div
                            key={child.id}
                            data-testid={`escalation-comment-${child.id}`}
                            style={{
                              marginLeft: 20,
                              padding: "7px 10px",
                              borderLeft: "2px solid var(--border-strong)",
                              background: "var(--bg-subtle)",
                              borderRadius: "0 var(--radius-sm) var(--radius-sm) 0",
                            }}
                          >
                            <div style={{ display: "flex", justifyContent: "space-between", gap: 8, fontSize: "11.5px" }}>
                              <span style={{ fontWeight: 600 }}>
                                {child.author_name}
                                {child.internal_only && (
                                  <span className="badge badge-amber" style={{ marginLeft: 6 }}>
                                    Internal
                                  </span>
                                )}
                              </span>
                              <span className="cell-muted">{formatTs(child.created_at)}</span>
                            </div>
                            <div style={{ fontSize: "var(--text-sm)", marginTop: 3 }}>{child.body}</div>
                          </div>
                        ))}
                      </div>
                    );
                  })}
                </div>
              )}

              {canMutateEscalations && (
                <form
                  onSubmit={(e) => void handlePostComment(e)}
                  style={{ display: "flex", flexDirection: "column", gap: 6 }}
                >
                  {replyTarget && (
                    <div
                      style={{
                        display: "flex",
                        justifyContent: "space-between",
                        alignItems: "center",
                        fontSize: "11.5px",
                        padding: "4px 8px",
                        borderRadius: "var(--radius-sm)",
                        background: "var(--bg-subtle)",
                      }}
                    >
                      <span>Replying to {replyTarget.author_name}</span>
                      <button
                        type="button"
                        className="btn-link"
                        onClick={() => setReplyParentId(null)}
                      >
                        Cancel reply
                      </button>
                    </div>
                  )}
                  <textarea
                    className="textarea"
                    rows={2}
                    data-testid="escalation-comment-input"
                    value={commentBody}
                    onChange={(e) => setCommentBody(e.target.value)}
                    placeholder={replyTarget ? "Write a reply…" : "Add a comment or status update…"}
                  />
                  <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center" }}>
                    <label style={{ display: "inline-flex", alignItems: "center", gap: 6, fontSize: "var(--text-xs)" }}>
                      <input
                        type="checkbox"
                        checked={commentInternal}
                        onChange={(e) => setCommentInternal(e.target.checked)}
                      />
                      <span>Internal only</span>
                    </label>
                    <button
                      type="submit"
                      className="btn btn-primary"
                      data-testid="escalation-comment-submit"
                      disabled={postingComment || !commentBody.trim()}
                    >
                      <MessageSquare size={12} />
                      <span>{postingComment ? "Posting…" : replyTarget ? "Post Reply" : "Post Comment"}</span>
                    </button>
                  </div>
                </form>
              )}
            </div>

            <hr className="drawer-divider" />

            {/* Attachments */}
            <div data-testid="escalation-attachments-section">
              <h3 className="drawer-section-title">
                Attachments ({(detail.attachments ?? []).length})
              </h3>
              {(detail.attachments ?? []).length > 0 && (
                <div style={{ display: "flex", flexDirection: "column", gap: 6, marginBottom: 10 }}>
                  {(detail.attachments ?? []).map((att) => (
                    <div
                      key={att.id}
                      style={{
                        display: "flex",
                        justifyContent: "space-between",
                        alignItems: "center",
                        gap: 8,
                        padding: "6px 10px",
                        borderRadius: "var(--radius-sm)",
                        border: "1px solid var(--border-hairline)",
                        background: "var(--bg-panel)",
                        fontSize: "var(--text-xs)",
                      }}
                    >
                      <div style={{ minWidth: 0 }}>
                        <button
                          type="button"
                          className="btn-link mono"
                          data-testid={`escalation-attachment-download-${att.id}`}
                          disabled={downloadingAttachmentId === att.id}
                          onClick={() => void handleDownloadAttachment(att)}
                          style={{
                            fontWeight: 600,
                            padding: 0,
                            textAlign: "left",
                            display: "inline-flex",
                            alignItems: "center",
                            gap: 5,
                          }}
                        >
                          <Download size={12} />
                          <span>
                            {downloadingAttachmentId === att.id ? "Downloading…" : att.filename}
                          </span>
                        </button>
                        <div className="cell-muted">
                          {formatBytes(att.byte_size)}
                          {att.label ? ` · ${att.label}` : ""} · {att.uploaded_by_name}
                        </div>
                      </div>
                      <Paperclip size={13} className="cell-muted" />
                    </div>
                  ))}
                </div>
              )}

              {canMutateEscalations && (
                <div style={{ display: "flex", flexDirection: "column", gap: 8 }}>
                  <div style={{ display: "flex", gap: 6, alignItems: "center", flexWrap: "wrap" }}>
                    <div className="segmented" role="group" aria-label="Attachment source">
                      <button
                        type="button"
                        className={attachMode === "upload" ? "active" : undefined}
                        onClick={() => setAttachMode("upload")}
                      >
                        Upload File
                      </button>
                      <button
                        type="button"
                        className={attachMode === "existing" ? "active" : undefined}
                        onClick={() => setAttachMode("existing")}
                      >
                        Existing File
                      </button>
                    </div>
                    <input
                      className="input"
                      style={{ flex: 1, minWidth: 150 }}
                      value={attachLabel}
                      onChange={(e) => setAttachLabel(e.target.value)}
                      placeholder="Optional label (e.g. Customer Spec PDF)"
                      aria-label="Attachment label"
                    />
                  </div>

                  {attachMode === "upload" ? (
                    <div style={{ display: "flex", alignItems: "center", gap: 8 }}>
                      <input
                        ref={fileInputRef}
                        type="file"
                        data-testid="escalation-attachment-file-input"
                        disabled={uploadingAttachment}
                        onChange={(e) => void handleFileUpload(e.target.files?.[0] ?? null)}
                      />
                      {uploadingAttachment && (
                        <span className="cell-muted" style={{ fontSize: "var(--text-xs)" }}>
                          <Upload size={11} style={{ verticalAlign: "-1px", marginRight: 4 }} />
                          Uploading…
                        </span>
                      )}
                    </div>
                  ) : (
                    <div style={{ display: "flex", gap: 6 }}>
                      <select
                        className="select"
                        style={{ flex: 1 }}
                        value={attachFileId}
                        onChange={(e) => setAttachFileId(e.target.value)}
                      >
                        <option value="">Select workspace file…</option>
                        {(tenantFilesQuery.data?.files ?? []).map((f) => (
                          <option key={f.file_id} value={f.file_id}>
                            {f.filename} ({f.file_id})
                          </option>
                        ))}
                      </select>
                      <button
                        type="button"
                        className="btn"
                        disabled={!attachFileId || uploadingAttachment}
                        onClick={() => void handleAttachExistingFile()}
                      >
                        Attach
                      </button>
                    </div>
                  )}
                </div>
              )}
            </div>

            <hr className="drawer-divider" />

            {/* Resolution Panel */}
            <div data-testid="escalation-resolve-section">
              <h3 className="drawer-section-title">Resolution</h3>
              {isTerminal ? (
                <div
                  style={{
                    padding: "10px 12px",
                    borderRadius: "var(--radius-sm)",
                    border: "1px solid var(--border-hairline)",
                    background: "var(--bg-subtle)",
                    fontSize: "var(--text-sm)",
                  }}
                >
                  <div style={{ fontWeight: 600, color: "var(--ok-ink)" }}>
                    {statusMeta(detail.status).label}
                    {detail.resolved_by_name ? ` by ${detail.resolved_by_name}` : ""}
                    {detail.resolved_at ? ` · ${formatTs(detail.resolved_at)}` : ""}
                  </div>
                  {detail.resolution_note && (
                    <div style={{ marginTop: 4 }}>{detail.resolution_note}</div>
                  )}
                </div>
              ) : canMutateEscalations ? (
                <form
                  onSubmit={(e) => void handleResolve(e)}
                  style={{ display: "flex", flexDirection: "column", gap: 8 }}
                >
                  <textarea
                    className="textarea"
                    rows={2}
                    data-testid="escalation-resolution-note"
                    value={resolveNote}
                    onChange={(e) => setResolveNote(e.target.value)}
                    placeholder="Document final outcome or workaround to resolve this ticket…"
                  />
                  <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", gap: 8 }}>
                    <select
                      className="select"
                      style={{ width: 150 }}
                      value={resolveStatus}
                      onChange={(e) => setResolveStatus(e.target.value as "resolved" | "closed")}
                    >
                      <option value="resolved">Mark Resolved</option>
                      <option value="closed">Close Ticket</option>
                    </select>
                    <button
                      type="submit"
                      className="btn btn-primary"
                      data-testid="escalation-resolve-btn"
                      disabled={resolving || !resolveNote.trim()}
                    >
                      <CheckCircle2 size={13} />
                      <span>{resolving ? "Resolving…" : "Resolve Escalation"}</span>
                    </button>
                  </div>
                </form>
              ) : (
                <div className="cell-muted" style={{ fontSize: "var(--text-xs)" }}>
                  Your role has read-only access to escalations.
                </div>
              )}
            </div>
          </div>
        )}
      </DrawerModal>
    </div>
  );
}
