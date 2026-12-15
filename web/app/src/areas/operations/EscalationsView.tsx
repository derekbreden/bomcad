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
  Reply,
  Send,
  Upload,
} from "lucide-react";
import { apiDownloadBinary, bomcadApi } from "../../api/client";
import { DrawerModal } from "../../components/DrawerModal";
import { RowActionMenu } from "../../components/RowActionMenu";
import { formatEnumLabel, formatStatusLabel } from "../../lib/enumLabels";
import { countOf, triggerBlobDownload } from "../../lib/format";
import { consumeNavHint, useNavHintListener } from "../../lib/navHints";
import { canRaiseEscalation } from "../../lib/permissions";
import { RECORD_KIND_LABELS, type RecordKind } from "../../lib/records";
import { useOpenRecord } from "../../components/RecordLink";
import { useAppState, useCapabilities } from "../../state/AppStateContext";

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

const OPENABLE_ENTITY_KINDS: ReadonlySet<string> = new Set<RecordKind>([
  "sales_order",
  "quote",
  "customer",
  "purchase_order",
  "work_order",
  "eco",
  "ncr",
]);

/** The record an escalation is about, when it is one a person can open. */
function linkedRecord(item: { entity_kind?: string; entity_id?: string | null }): {
  kind: RecordKind;
  id: string;
} | null {
  const kind = (item.entity_kind ?? "").trim();
  const id = (item.entity_id ?? "").trim();
  if (!id || !OPENABLE_ENTITY_KINDS.has(kind)) return null;
  return { kind: kind as RecordKind, id };
}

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

function isPressingPriority(prio?: string | null): boolean {
  const p = (prio ?? "").toLowerCase();
  return p === "urgent" || p === "high" || p === "critical";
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

export function EscalationsView() {
  const {
    activeTenant: tenant,
    activeTenantObj,
    activeRoles,
    isLiveServerConnected,
    inspect: onInspect,
    pushToast: onToast,
    reportApiError: onError,
  } = useAppState();
  const company = activeTenantObj?.companies?.[0] ?? "US01";
  const caps = useCapabilities();
  const openRecord = useOpenRecord();
  const canMutateEscalations = canRaiseEscalation(caps, activeRoles);
  const queryClient = useQueryClient();

  const [department, setDepartment] = useState<DepartmentKey>("All");
  const [statusMode, setStatusMode] = useState<"active" | "resolved">("active");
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

  useNavHintListener(() => {
    const deptHint = resolveDepartmentFilterKey(consumeNavHint("bomcad.escalations.department"));
    if (deptHint) setDepartment(deptHint);
    const focusId = consumeNavHint("bomcad.escalations.focusId");
    if (focusId) setSelectedId(focusId);
    const createHint = consumeNavHint("bomcad.escalations.create");
    if (createHint !== null && canMutateEscalations) {
      const createDept = resolveDepartmentFilterKey(createHint);
      if (createDept && createDept !== "All") setNewDept(createDept);
      setCreateOpen(true);
    }
  });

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

  const summary = summaryQuery.data;
  const listData = listQuery.data;

  const visibleItems = useMemo(() => {
    const raw = listData?.escalations ?? [];
    return raw.filter((item) => isTerminalEscalationStatus(item.status) === (statusMode === "resolved"));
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
    return summaryItems.filter((item) => isTerminalEscalationStatus(item.status) === (statusMode === "resolved"));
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
  const nothingRaised = isLiveServerConnected && !listQuery.isLoading && !summaryQuery.isLoading && allCount === 0;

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
          title: "Escalation",
          items: [
            { label: "Number", value: item.id, mono: true },
            { label: "Department", value: deptLabel(item.department) },
            { label: "Priority", value: formatStatusLabel(item.priority) },
            { label: "Time left", value: `${sla.text} (due ${formatTs(item.sla_due_at)})` },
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

  return (
    <>
      <div className="page-header">
        <div className="page-header-left">
          <h1 className="page-title">Escalations</h1>
        </div>
        {canMutateEscalations && !nothingRaised && (
          <div className="page-actions">
            <button
              type="button"
              className="btn btn-primary"
              data-testid="escalations-new-btn"
              disabled={!isLiveServerConnected}
              onClick={() => {
                if (department !== "All") setNewDept(department);
                setCreateOpen(true);
              }}
            >
              <Plus size={14} />
              <span>New Escalation</span>
            </button>
          </div>
        )}
      </div>
    <div
      data-testid="escalations-view"
      style={{ display: "flex", flexDirection: "column", gap: "var(--gap-md)" }}
    >
      {!nothingRaised && (
      <div className="filter-bar">
        <div className="chip-group">
          {DEPARTMENTS.filter((dept) => dept.key === "All" || (deptCounts[dept.key] ?? 0) > 0 || department === dept.key).map((dept) => {
            const active = department === dept.key;
            const count = dept.key === "All" ? totalCount : deptCounts[dept.key] ?? 0;
            return (
              <button
                key={dept.key}
                type="button"
                className={`filter-chip${active ? " active" : ""}`}
                data-testid={`escalations-dept-${dept.key.toLowerCase()}`}
                onClick={() => setDepartment(dept.key)}
              >
                <span>{dept.key === "All" ? "Every department" : dept.label}</span>
                {count > 0 && <span className="num cell-muted">{count}</span>}
              </button>
            );
          })}

          {((summary?.overdue_count ?? 0) > 0 || overdueOnly) && (
            <button
              type="button"
              className={`filter-chip${overdueOnly ? " active" : ""}`}
              data-testid="escalations-filter-overdue"
              onClick={() => setOverdueOnly((v) => !v)}
            >
              <Clock size={12} />
              <span>Overdue</span>
              <span className="num" style={{ color: "var(--err-ink)" }}>
                {summary?.overdue_count ?? 0}
              </span>
            </button>
          )}

          {((summary?.pre_order_count ?? 0) > 0 || preOrderOnly) && (
            <button
              type="button"
              className={`filter-chip${preOrderOnly ? " active" : ""}`}
              data-testid="escalations-filter-preorder"
              onClick={() => setPreOrderOnly((v) => !v)}
            >
              <span>Pre-order</span>
              <span className="num cell-muted">{summary?.pre_order_count ?? 0}</span>
            </button>
          )}
        </div>

        <div className="segmented" role="group" aria-label="Open or resolved">
          <button
            type="button"
            className={statusMode === "active" ? "active" : undefined}
            data-testid="escalations-status-open"
            onClick={() => setStatusMode("active")}
          >
            <span>Open</span>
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
        </div>
      </div>
      )}

      <div className={isLiveServerConnected && !listQuery.isLoading && visibleItems.length > 0 ? "card" : undefined}>
        {!isLiveServerConnected ? (
          <div className="card-body" style={{ fontSize: "var(--text-sm)", color: "var(--text-muted)" }}>
            Connect to your company to see its escalations.
          </div>
        ) : listQuery.isLoading ? (
          <div className="card-body" style={{ fontSize: "var(--text-sm)", color: "var(--text-muted)" }}>
            Loading escalations…
          </div>
        ) : nothingRaised ? (
          <div className="ops-empty" data-testid="escalations-empty-state">
            <h2 className="ops-empty-title">No escalations</h2>
            <p className="ops-empty-text">
              When a credit hold, an engineering question or a late delivery needs another team, raise it here. Everyone
              sees who has it and how long they have to answer.
            </p>
            {canMutateEscalations && (
              <div className="ops-empty-actions">
                <button
                  type="button"
                  className="btn btn-primary"
                  data-testid="escalations-new-btn"
                  disabled={!isLiveServerConnected}
                  onClick={() => setCreateOpen(true)}
                >
                  <Plus size={14} />
                  <span>New Escalation</span>
                </button>
              </div>
            )}
          </div>
        ) : visibleItems.length === 0 ? (
          <div className="ops-empty" data-testid="escalations-filtered-empty">
            <p className="ops-empty-text">
              {statusMode === "resolved" ? "Nothing resolved" : "Nothing open"}
              {department !== "All" ? ` in ${deptLabel(department)}` : ""}
              {overdueOnly ? " that is overdue" : ""}
              {preOrderOnly ? " before an order" : ""}.
            </p>
            <div className="ops-empty-actions">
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
                Show every open escalation
              </button>
            </div>
          </div>
        ) : (
          <div className="table-wrap">
            <table className="data-table stack-on-phone" data-testid="hub-escalations-table">
              <thead>
                <tr>
                  <th>Escalation</th>
                  <th>Department</th>
                  <th>Priority</th>
                  <th>Status</th>
                  <th>Time left</th>
                  <th>Who has it</th>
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
                      <td className="lead-on-phone">
                        <div style={{ display: "flex", alignItems: "baseline", gap: 6, flexWrap: "wrap" }}>
                          <span className="cell-focal">{item.title}</span>
                          <span className="mono cell-muted" style={{ fontSize: "11.5px" }}>
                            {item.id}
                          </span>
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
                      <td data-label="Department">{deptLabel(item.department)}</td>
                      <td data-label="Priority">
                        {isPressingPriority(item.priority) ? (
                          <span className={`badge ${priorityBadgeClass(item.priority)}`}>
                            {formatStatusLabel(item.priority)}
                          </span>
                        ) : (
                          <span className="cell-muted">{formatStatusLabel(item.priority)}</span>
                        )}
                      </td>
                      <td data-label="Status">
                        <span className={`status-signal ${st.signal}`}>
                          <span className="dot" />
                          <span>{st.label}</span>
                        </span>
                      </td>
                      <td data-label="Time left">
                        <span className={`status-signal ${sla.tone}`} style={{ fontWeight: 600 }}>
                          <span className="dot" />
                          <span className="num">{sla.text}</span>
                        </span>
                      </td>
                      <td data-label="Who has it">
                        <div style={{ fontWeight: 600 }}>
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
                            ...((record) =>
                              record
                                ? [
                                    {
                                      label: `Open ${RECORD_KIND_LABELS[record.kind].toLowerCase()} ${record.id}`,
                                      onClick: () => openRecord(record.kind, record.id),
                                    },
                                  ]
                                : [])(linkedRecord(item)),
                            {
                              label: "Show details",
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

      <DrawerModal
        open={Boolean(selectedId)}
        onClose={() => setSelectedId(null)}
        variant="drawer"
        width="md"
        testId="escalation-detail-drawer"
        title={detail?.title ?? `Escalation ${selectedId ?? ""}`}
        subtitle={detail ? [
          detail.id,
          deptLabel(detail.department),
          detail.customer_name,
          !linkedRecord(detail) && detail.entity_id && `${entityKindLabel(detail.entity_kind)} ${detail.entity_id}`,
        ].filter(Boolean).join(" · ") : undefined}
      >
        {detail ? (
          <EscalationResponse
            key={`${tenant}:${detail.id}`}
            tenant={tenant}
            company={company}
            detail={detail}
            assignees={availableAssignees}
            canEdit={canMutateEscalations}
            onRefresh={() => invalidateHub(detail.id)}
            onOpen={(kind, id) => {
              setSelectedId(null);
              openRecord(kind, id);
            }}
          />
        ) : (
          <div className="cell-muted">{detailQuery.isError ? "Couldn’t open this escalation." : "Loading escalation…"}</div>
        )}
      </DrawerModal>
    </div>
    </>
  );
}

function ResponseDeadline({ ticket }: { ticket: HubEscalation }) {
  const [now, setNow] = useState(Date.now);
  useEffect(() => {
    const timer = window.setInterval(() => setNow(Date.now()), 60_000);
    return () => window.clearInterval(timer);
  }, []);
  const due = Date.parse(ticket.sla_due_at);
  const remaining = Number.isFinite(due) ? (due - now) / 60_000 : ticket.hours_remaining * 60;
  const overdue = remaining < 0;
  const minutes = overdue ? Math.floor(-remaining) : Math.ceil(remaining);
  const hours = Math.floor(minutes / 60);
  const duration = [hours && countOf(hours, "hour"), minutes % 60 && `${minutes % 60} min`].filter(Boolean).join(" ");
  const color = overdue ? "var(--err-ink)" : remaining <= 240 ? "var(--warn-ink)" : "var(--accent-ink)";
  return (
    <div className="issue-row" style={{ borderLeftColor: color }} data-testid="escalation-sla-banner">
      <div className="drawer-amount num" style={{ margin: 0, color }}>
        {overdue ? `${duration || "Less than a minute"} overdue` : minutes === 0 ? "Due now" : `${duration} left`}
      </div>
      <div className="drawer-actions-row" style={{ fontWeight: 550 }}>
        {overdue ? <AlertTriangle size={14} /> : <Clock size={14} />}
        <time dateTime={ticket.sla_due_at}>Response due {formatTs(ticket.sla_due_at)}</time>
      </div>
    </div>
  );
}

type ResponseAction = "assign" | "details" | "comment" | "attach" | "resolve" | "link";

function EscalationResponse({
  detail, company, tenant, assignees, canEdit, onRefresh, onOpen,
}: {
  detail: HubEscalation;
  company: string;
  tenant: string;
  assignees: HubAssignee[];
  canEdit: boolean;
  onRefresh: () => Promise<void>;
  onOpen: (kind: RecordKind, id: string) => void;
}) {
  const { pushToast, reportApiError, authUser } = useAppState();
  const [action, setAction] = useState<ResponseAction | null>(null);
  const [saving, setSaving] = useState(false);
  const [linkOrderId, setLinkOrderId] = useState("");
  const [commentBody, setCommentBody] = useState("");
  const [commentInternal, setCommentInternal] = useState(false);
  const [replyParentId, setReplyParentId] = useState<string | null>(null);
  const [attachMode, setAttachMode] = useState<"upload" | "existing">("upload");
  const [attachLabel, setAttachLabel] = useState("");
  const fileInput = useRef<HTMLInputElement>(null);
  const [attachFileId, setAttachFileId] = useState("");
  const [downloadingAttachmentId, setDownloadingAttachmentId] = useState<string | null>(null);
  const [resolveNote, setResolveNote] = useState("");
  const [resolveStatus, setResolveStatus] = useState<"resolved" | "closed">("resolved");

  const files = useQuery({
    queryKey: ["tenant-files-escalations", tenant, company],
    queryFn: () => bomcadApi.listTenantFiles(tenant, { company }),
    enabled: canEdit && action === "attach" && attachMode === "existing",
    retry: false,
  });
  const terminal = isTerminalEscalationStatus(detail.status);
  const status = statusMeta(detail.status);
  const record = linkedRecord(detail);
  const me = assignees.find((person) => person.email.toLowerCase() === authUser?.email.toLowerCase());
  const assignee = detail.assignee_user_name || detail.assignee_user_email ||
    assignees.find((person) => person.user_id === detail.assignee_user_id)?.display_name;
  const workspaceFiles = files.data?.files ?? [];
  const attachments = detail.attachments ?? [];
  const comments = detail.comments ?? [];
  const replyTarget = comments.find((comment) => comment.id === replyParentId);
  const threads = useMemo(() => {
    const rows = detail.comments ?? [];
    const groups = new Map<string, HubComment[]>(rows.map((c) => [c.id, []]));
    const roots: HubComment[] = [];
    for (const comment of rows) {
      const parent = comment.parent_comment_id && groups.get(comment.parent_comment_id);
      (parent || roots).push(comment);
    }
    return { roots, groups };
  }, [detail.comments]);

  const toggle = (next: ResponseAction) => setAction(action === next ? null : next);

  async function save(request: () => Promise<unknown>, success: string) {
    setSaving(true);
    try {
      await request();
      await onRefresh();
      if (action === "comment") {
        setCommentBody("");
        setReplyParentId(null);
        setCommentInternal(false);
      } else if (action === "attach") {
        setAttachLabel("");
        setAttachFileId("");
      } else if (action === "resolve") {
        setResolveNote("");
        setResolveStatus("resolved");
      } else if (action === "link") {
        setLinkOrderId("");
      }
      setAction(null);
      pushToast({ tone: "ok", title: success });
    } catch (err) {
      reportApiError(`Update ${detail.id}`, err);
    } finally {
      setSaving(false);
    }
  }

  const patch = (fields: Record<string, unknown>, message: string) =>
    save(() => bomcadApi.patchHubEscalation(tenant, detail.id, { company, ...fields }), message);

  function assign(id: string) {
    const person = assignees.find((member) => member.user_id === id);
    void patch({ assignee_user_id: id || null }, person ? `Assigned to ${person.display_name}` : "Assignment cleared");
  }

  function attach(file?: File) {
    if (!file && !attachFileId) return;
    if (file && file.size > MAX_ATTACHMENT_BYTES) {
      pushToast({ tone: "error", title: "File exceeds the 10 MB attachment limit." });
      return;
    }
    void save(async () => bomcadApi.addHubEscalationAttachment(tenant, detail.id, {
      company,
      label: attachLabel.trim() || undefined,
      ...(file ? {
        filename: file.name,
        mime_type: file.type || undefined,
        content_base64: await fileToBase64(file),
      } : { file_id: attachFileId }),
    }), file ? `Attached ${file.name}` : "Attached workspace file");
  }

  async function download(att: HubAttachment) {
    setDownloadingAttachmentId(att.id);
    try {
      const { blob, filename } = await apiDownloadBinary(
        `/tenants/${encodeURIComponent(tenant)}/files/${encodeURIComponent(att.file_id)}`,
        { method: "GET", accept: "*/*" },
      );
      triggerBlobDownload(blob, att.filename || filename);
    } catch (err) {
      reportApiError(`Download attachment ${att.filename}`, err);
    } finally {
      setDownloadingAttachmentId(null);
    }
  }

  const reply = (comment: HubComment) => {
    setReplyParentId(comment.id);
    setAction("comment");
  };

  function renderComment(comment: HubComment, nested = false): React.ReactNode {
    return (
      <div
        key={comment.id}
        data-testid={`escalation-comment-${comment.id}`}
        style={nested ? { borderLeft: "2px solid var(--line-default)", paddingLeft: 12, margin: "10px 0 0 8px" } : undefined}
      >
        <div className="drawer-actions-row">
          <strong>{comment.author_name}</strong>
          {comment.internal_only && <span className="badge badge-amber">Internal</span>}
          <span className="cell-muted">{formatTs(comment.created_at)}</span>
          {canEdit && !nested && (
            <button type="button" className="btn-link" disabled={saving} onClick={() => reply(comment)} style={{ marginLeft: "auto" }}>
              <Reply size={13} /> Reply
            </button>
          )}
        </div>
        <div style={{ whiteSpace: "pre-wrap", marginTop: 4 }}>{comment.body}</div>
        {threads.groups.get(comment.id)?.map((child) => renderComment(child, true))}
      </div>
    );
  }

  const actionButton = (name: ResponseAction, label: string, icon?: React.ReactNode) => (
    <button
      type="button"
      className={icon ? `btn${action === name || (!action && name === "comment") ? " btn-primary" : ""}` : "btn-link"}
      style={icon ? { paddingInline: "clamp(5px, 9vw - 24px, var(--btn-px))" } : undefined}
      aria-expanded={action === name}
      disabled={saving}
      onClick={() => toggle(name)}
    >
      {icon}{action === name && !icon ? "Cancel" : label}
    </button>
  );

  const cancel = <button type="button" className="btn btn-ghost" disabled={saving} onClick={() => setAction(null)}>Cancel</button>;

  return (
    <div style={{ display: "grid", gridTemplateColumns: "minmax(0, 1fr)", gap: 18, overflowWrap: "anywhere" }}>
      {terminal ? (
        <div className="issue-row" style={{ borderLeftColor: "var(--ok-dot)", gap: 6 }} data-testid="escalation-resolve-section">
          <strong className="drawer-actions-row" style={{ color: "var(--ok-ink)" }}>
            <CheckCircle2 size={15} /> {status.label}
            {detail.resolved_by_name && ` by ${detail.resolved_by_name}`}
            {detail.resolved_at && ` · ${formatTs(detail.resolved_at)}`}
          </strong>
          {detail.resolution_note && <div style={{ whiteSpace: "pre-wrap" }}>{detail.resolution_note}</div>}
          <span className="cell-muted">Response was due {formatTs(detail.sla_due_at)}</span>
        </div>
      ) : <ResponseDeadline ticket={detail} />}

      <div>
        {detail.summary && <p style={{ fontSize: 15, lineHeight: 1.5, margin: "0 0 6px", whiteSpace: "pre-wrap" }}>{detail.summary}</p>}
        <div className="cell-muted">Opened by {detail.created_by_name} · {formatTs(detail.created_at)}</div>
        {record && (
          <button className="btn-link" style={{ marginTop: 10 }} type="button" onClick={() => onOpen(record.kind, record.id)}>
            Open {RECORD_KIND_LABELS[record.kind].toLowerCase()} {record.id} <ArrowRight size={13} />
          </button>
        )}
      </div>

      <hr className="drawer-divider" />
      <div style={{ display: "grid", gap: 10 }}>
        <div className="drawer-actions-row" style={{ justifyContent: "space-between" }}>
          <div className="drawer-actions-row">
            <span className={`status-signal ${status.signal}`}><span className="dot" />{status.label}</span>
            {detail.priority === "urgent" || detail.priority === "high" ? (
              <span className={`badge ${priorityBadgeClass(detail.priority)}`}>{formatStatusLabel(detail.priority)} priority</span>
            ) : <span className="cell-muted">· {formatStatusLabel(detail.priority)} priority</span>}
            {detail.pre_order && <span className="badge badge-blue">Pre-order</span>}
          </div>
          {canEdit ? actionButton("details", "Edit details") : <span className="cell-muted">Read only</span>}
        </div>
        <div className="drawer-actions-row" style={{ justifyContent: "space-between" }}>
          <span>
            {detail.assignee_user_id ? <>Assigned{assignee && <> to <strong>{assignee}</strong></>}</> : (
              <><strong>Unassigned</strong>{detail.assignee_role && <span className="cell-muted"> · {formatEnumLabel(detail.assignee_role)} queue</span>}</>
            )}
          </span>
          {canEdit && actionButton("assign", detail.assignee_user_id ? "Reassign" : "Assign")}
        </div>
        {detail.pre_order && canEdit && actionButton("link", "Link a sales order")}
      </div>

      {canEdit && action === "assign" && (
        <div className="drawer-actions-row">
          <label className="field" style={{ flex: "1 1 210px", minWidth: 0 }}>
            <span>Assignee</span>
            <select
              className="select"
              autoFocus
              data-testid="escalation-detail-assignee"
              value={detail.assignee_user_id ?? ""}
              disabled={saving}
              onChange={(e) => assign(e.target.value)}
            >
              <option value="">Unassigned</option>
              {assignees.map((person) => (
                <option key={person.user_id} value={person.user_id}>{person.display_name} ({person.email})</option>
              ))}
            </select>
          </label>
          {me && me.user_id !== detail.assignee_user_id && (
            <button type="button" className="btn" disabled={saving} onClick={() => assign(me.user_id)} style={{ alignSelf: "end" }}>Assign to me</button>
          )}
        </div>
      )}
      {canEdit && action === "details" && (
        <form
          onSubmit={(e) => {
            e.preventDefault();
            const data = new FormData(e.currentTarget);
            const changes = (["status", "department", "priority"] as const)
              .filter((key) => data.get(key) !== detail[key])
              .map((key) => [key, data.get(key)]);
            if (changes.length) void patch(Object.fromEntries(changes), "Details updated");
            else setAction(null);
          }}
          style={{ display: "grid", gap: 10 }}
        >
          <div className="form-grid">
            <label className="field">Status
              <select name="status" className="select" defaultValue={detail.status} data-testid="escalation-detail-status">
                {["open", "in_progress", "waiting_on_requester", "resolved", "closed"].map((value) => (
                  <option key={value} value={value}>{statusMeta(value).label}</option>
                ))}
              </select>
            </label>
            <label className="field">Department
              <select name="department" className="select" defaultValue={detail.department}>
                {DEPARTMENTS.filter((d) => d.key !== "All").map((d) => (
                  <option key={d.key} value={d.key}>{d.label}</option>
                ))}
              </select>
            </label>
            <label className="field">Priority
              <select name="priority" className="select" defaultValue={detail.priority}>
                {["low", "normal", "high", "urgent"].map((value) => (
                  <option key={value} value={value}>{formatStatusLabel(value)}</option>
                ))}
              </select>
            </label>
          </div>
          <div className="drawer-actions-row">
            <button type="submit" className="btn btn-primary" disabled={saving}>Save details</button>
          </div>
        </form>
      )}
      {canEdit && action === "link" && detail.pre_order && (
        <form className="drawer-actions-row" onSubmit={(e) => {
          e.preventDefault();
          if (linkOrderId.trim()) void patch({ entity_kind: "sales_order", entity_id: linkOrderId.trim(), pre_order: false }, `Linked to ${linkOrderId.trim()}`);
        }}>
          <input className="input mono" autoFocus style={{ flex: "1 1 170px" }} value={linkOrderId}
            onChange={(e) => setLinkOrderId(e.target.value)} placeholder="Sales order ID" aria-label="Sales order ID" />
          <button type="submit" className="btn" disabled={!linkOrderId.trim() || saving}><Link2 size={13} />Link order</button>
        </form>
      )}

      {canEdit && (
        <div className="drawer-actions-row">
          {actionButton("comment", "Comment", <MessageSquare size={13} />)}
          {actionButton("attach", "Attach file", <Paperclip size={13} />)}
          {!terminal && actionButton("resolve", "Resolve", <CheckCircle2 size={13} />)}
        </div>
      )}

      {canEdit && action === "comment" && (
        <form
          style={{ display: "grid", gap: 8 }}
          onSubmit={(e) => {
            e.preventDefault();
            if (!commentBody.trim()) return;
            void save(() => bomcadApi.addHubEscalationComment(tenant, detail.id, {
              body: commentBody.trim(),
              parent_comment_id: replyParentId,
              internal_only: commentInternal,
            }), "Comment posted");
          }}
        >
          {replyTarget && (
            <div className="drawer-actions-row">
              <span>Replying to {replyTarget.author_name}</span>
              <button type="button" className="btn-link" onClick={() => setReplyParentId(null)}>Cancel reply</button>
            </div>
          )}
          <textarea
            key={replyParentId}
            className="textarea"
            autoFocus
            rows={3}
            data-testid="escalation-comment-input"
            value={commentBody}
            disabled={saving}
            onChange={(e) => setCommentBody(e.target.value)}
            aria-label={replyTarget ? "Reply" : "Comment"}
            placeholder={replyTarget ? "Write a reply…" : "Add a comment or status update…"}
          />
          <div className="drawer-actions-row">
            <label className="drawer-actions-row" style={{ marginRight: "auto" }}>
              <input type="checkbox" checked={commentInternal} onChange={(e) => setCommentInternal(e.target.checked)} />
              Internal only
            </label>
            {cancel}
            <button type="submit" className="btn btn-primary" data-testid="escalation-comment-submit" disabled={saving || !commentBody.trim()}>
              <Send size={12} />{saving ? "Posting…" : replyTarget ? "Post reply" : "Post comment"}
            </button>
          </div>
        </form>
      )}

      {canEdit && action === "attach" && (
        <div style={{ display: "grid", gridTemplateColumns: "minmax(0, 1fr)", gap: 10 }}>
          <div className="drawer-actions-row" style={{ justifyContent: "space-between" }}>
            <div className="segmented" role="group" aria-label="Attachment source">
              <button type="button" disabled={saving} className={attachMode === "upload" ? "active" : undefined} onClick={() => setAttachMode("upload")}>Upload file</button>
              <button type="button" disabled={saving} className={attachMode === "existing" ? "active" : undefined} onClick={() => setAttachMode("existing")}>Existing file</button>
            </div>
            {cancel}
          </div>
          <input className="input" disabled={saving} value={attachLabel} onChange={(e) => setAttachLabel(e.target.value)} placeholder="Optional label" aria-label="Attachment label" />
          {attachMode === "upload" ? (
            <div className="drawer-actions-row">
              <button type="button" className="btn" disabled={saving} onClick={() => fileInput.current?.click()}>
                <Upload size={13} />{saving ? "Uploading…" : "Choose file"}
              </button>
              <input ref={fileInput} type="file" hidden data-testid="escalation-attachment-file-input" disabled={saving} onChange={(e) => {
                const file = e.target.files?.[0];
                e.target.value = "";
                if (file) attach(file);
              }} />
              <span className="cell-muted">Up to 10 MB</span>
            </div>
          ) : files.isError ? (
            <span className="cell-muted">Couldn’t load the workspace files.</span>
          ) : (
            <div className="drawer-actions-row">
              <select className="select" aria-label="Workspace file" style={{ flex: "1 1 205px", minWidth: 0 }}
                value={attachFileId} onChange={(e) => setAttachFileId(e.target.value)} disabled={saving || !workspaceFiles.length}>
                <option value="">{files.isLoading ? "Loading files…" : workspaceFiles.length ? "Choose a file" : "No workspace files"}</option>
                {workspaceFiles.map((file) => (
                  <option key={file.file_id} value={file.file_id}>
                    {[file.filename, file.revision && `Rev ${file.revision}`, formatBytes(file.size_bytes), file.uploaded_at && formatTs(file.uploaded_at)].filter(Boolean).join(" · ")}
                  </option>
                ))}
              </select>
              <button type="button" className="btn btn-primary" disabled={!attachFileId || saving} onClick={() => attach()}>Attach</button>
            </div>
          )}
        </div>
      )}

      {canEdit && action === "resolve" && !terminal && (
        <form
          data-testid="escalation-resolve-section"
          style={{ display: "grid", gap: 8 }}
          onSubmit={(e) => {
            e.preventDefault();
            if (!resolveNote.trim()) return;
            void save(() => bomcadApi.resolveHubEscalation(tenant, detail.id, {
              resolution_note: resolveNote.trim(),
              status: resolveStatus,
            }), `Escalation ${detail.id} ${resolveStatus}`);
          }}
        >
          <label className="field">
            <span>Resolution</span>
            <textarea className="textarea" rows={3} autoFocus required data-testid="escalation-resolution-note"
              disabled={saving} value={resolveNote} onChange={(e) => setResolveNote(e.target.value)} placeholder="What did you decide?" />
          </label>
          <div className="drawer-actions-row">
            <select className="select" aria-label="Final status" disabled={saving} style={{ width: "auto", marginRight: "auto" }}
              value={resolveStatus} onChange={(e) => setResolveStatus(e.target.value as "resolved" | "closed")}>
              <option value="resolved">Mark resolved</option>
              <option value="closed">Close ticket</option>
            </select>
            {cancel}
            <button type="submit" className="btn btn-primary" data-testid="escalation-resolve-btn" disabled={saving || !resolveNote.trim()}>
              <CheckCircle2 size={13} />{saving ? "Saving…" : resolveStatus === "closed" ? "Close ticket" : "Resolve escalation"}
            </button>
          </div>
        </form>
      )}

      {attachments.length > 0 && (
        <section data-testid="escalation-attachments-section">
          <h3 className="drawer-section-title">Attachments ({attachments.length})</h3>
          {attachments.map((att) => (
            <div key={att.id} style={{ padding: "10px 0", borderTop: "1px solid var(--line-subtle)" }}>
              <button className="btn-link" type="button" data-testid={`escalation-attachment-download-${att.id}`}
                style={{ maxWidth: "100%", textAlign: "left" }} disabled={downloadingAttachmentId === att.id} onClick={() => void download(att)}>
                <Download size={13} />
                <span>{downloadingAttachmentId === att.id ? "Downloading…" : att.filename}</span>
              </button>
              <div className="cell-muted">{formatBytes(att.byte_size)}{att.label && ` · ${att.label}`} · {att.uploaded_by_name}</div>
            </div>
          ))}
        </section>
      )}
      {comments.length > 0 && (
        <section data-testid="escalation-comments-section">
          <h3 className="drawer-section-title">Comments ({comments.length})</h3>
          {threads.roots.map((comment) => (
            <div key={comment.id} style={{ padding: "10px 0", borderTop: "1px solid var(--line-subtle)" }}>
              {renderComment(comment)}
            </div>
          ))}
        </section>
      )}
    </div>
  );
}
