import { useMemo, useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import {
  AlertTriangle,
  ArrowRight,
  CheckCircle2,
  ClipboardList,
  Edit3,
  MessageSquare,
  RefreshCw,
  Save,
} from "lucide-react";
import { bomcadApi } from "../../api/client";
import { formatEnumLabel, formatStatusLabel } from "../../lib/enumLabels";
import { formatMoney } from "../../lib/format";
import { useCapabilities } from "../../state/AppStateContext";
import type { InspectedRecord, SalesEscalationQueueItem } from "../../types/domain";

export interface SalesEscalationsPanelProps {
  tenant: string;
  company: string;
  isLiveServerConnected: boolean;
  onOpenOrder: (orderId: string) => void;
  onOpenProposal: (proposalId: string) => void;
  onInspect: (rec: InspectedRecord) => void;
  onToast: (toast: { tone: "ok" | "warn" | "error" | "info"; title: string; detail?: string }) => void;
  onError: (context: string, err: unknown) => void;
}

const DEPARTMENTS = [
  "All",
  "Finance",
  "Operations",
  "Engineering",
  "Sales",
  "Master Data",
  "Pricing",
] as const;

function deptBadgeClass(dept?: string): string {
  switch ((dept ?? "").toLowerCase()) {
    case "finance":
      return "badge-orange";
    case "engineering":
      return "badge-blue";
    case "operations":
      return "badge-teal";
    case "pricing":
      return "badge-amber";
    case "master data":
      return "badge-green";
    default:
      return "badge-neutral";
  }
}

function priorityBadgeClass(prio?: string): string {
  switch ((prio ?? "normal").toLowerCase()) {
    case "critical":
      return "badge-red";
    case "high":
      return "badge-orange";
    case "low":
      return "badge-neutral";
    default:
      return "badge-teal";
  }
}

function statusBadgeMeta(status: string): { label: string; cls: string; signal: "ok" | "run" | "warn" | "err" } {
  switch ((status || "open").toLowerCase()) {
    case "in_progress":
      return { label: "In Progress", cls: "badge-blue", signal: "run" };
    case "waiting_on_customer":
      return { label: "Waiting on Customer", cls: "badge-amber", signal: "warn" };
    case "resolved":
      return { label: "Resolved", cls: "badge-green", signal: "ok" };
    default:
      return { label: "Open", cls: "badge-red", signal: "err" };
  }
}

function formatTs(iso: string): string {
  if (!iso) return "";
  const d = new Date(iso);
  if (Number.isNaN(d.getTime())) return iso;
  return d.toLocaleString(undefined, {
    month: "short",
    day: "numeric",
    hour: "numeric",
    minute: "2-digit",
  });
}

export function SalesEscalationsPanel({
  tenant,
  company,
  isLiveServerConnected,
  onOpenOrder,
  onOpenProposal,
  onInspect,
  onToast,
  onError,
}: SalesEscalationsPanelProps) {
  const caps = useCapabilities();
  const canMutateEscalations =
    caps.can_write_sales || caps.can_write_draft || caps.can_manage_credit_and_blocks || caps.is_admin;
  const queryClient = useQueryClient();
  const [department, setDepartment] = useState<(typeof DEPARTMENTS)[number]>("All");
  const [statusFilter, setStatusFilter] = useState<"open" | "all">("open");
  const [updatingKey, setUpdatingKey] = useState<string | null>(null);
  const [editingNoteKey, setEditingNoteKey] = useState<string | null>(null);
  const [editAssignee, setEditAssignee] = useState("");
  const [editWorkaround, setEditWorkaround] = useState("");
  const [editPriority, setEditPriority] = useState("normal");

  const escalationsQuery = useQuery({
    queryKey: ["sales-escalations", tenant, company, department, statusFilter],
    queryFn: () =>
      bomcadApi.getSalesEscalations(tenant, {
        company,
        department: department === "All" ? undefined : department,
        status: statusFilter === "open" ? "unresolved" : "all",
        include_closed: statusFilter === "all",
      }),
    enabled: isLiveServerConnected,
    retry: false,
  });

  const data = escalationsQuery.data;
  const items = useMemo(() => data?.escalations ?? [], [data]);
  const byDept = data?.by_department ?? {};

  const invalidateAll = async (soId: string) => {
    await Promise.all([
      queryClient.invalidateQueries({ queryKey: ["sales-escalations", tenant] }),
      queryClient.invalidateQueries({ queryKey: ["master-sales-orders", tenant] }),
      queryClient.invalidateQueries({ queryKey: ["sales-order-diagnostics", tenant, soId] }),
    ]);
  };

  const handleStatusChange = async (item: SalesEscalationQueueItem, nextStatus: string) => {
    const key = `${item.sales_order_id}:${item.note_id}`;
    setUpdatingKey(key);
    try {
      await bomcadApi.patchSalesOrderNote(tenant, item.sales_order_id, item.note_id, {
        company,
        status: nextStatus,
        resolved: nextStatus === "resolved",
      });
      await invalidateAll(item.sales_order_id);
      onToast({
        tone: "ok",
        title: `Updated ${item.sales_order_id} escalation`,
        detail: `Status set to ${statusBadgeMeta(nextStatus).label}.`,
      });
    } catch (err) {
      onError("Update escalation status", err);
    } finally {
      setUpdatingKey(null);
    }
  };

  const handleSaveTicketDetails = async (item: SalesEscalationQueueItem) => {
    const key = `${item.sales_order_id}:${item.note_id}`;
    setUpdatingKey(key);
    try {
      await bomcadApi.patchSalesOrderNote(tenant, item.sales_order_id, item.note_id, {
        company,
        assignee: editAssignee.trim() || null,
        workaround_summary: editWorkaround.trim() || null,
        priority: editPriority,
      });
      await invalidateAll(item.sales_order_id);
      setEditingNoteKey(null);
      onToast({ tone: "ok", title: `Saved escalation details for ${item.sales_order_id}` });
    } catch (err) {
      onError("Save escalation details", err);
    } finally {
      setUpdatingKey(null);
    }
  };

  const inspectTicket = (item: SalesEscalationQueueItem) => {
    const st = statusBadgeMeta(item.status);
    onInspect({
      id: `${item.sales_order_id}/${item.note_id}`,
      kind: `Sales ${item.kind === "workaround" ? "Workaround" : "Escalation"}`,
      area: "operations",
      title: `${item.sales_order_id} — ${item.customer_name}`,
      subtitle: item.department ? `${item.department} Department` : undefined,
      status: {
        label: st.label,
        tone: item.resolved ? "green" : item.priority === "critical" ? "red" : "orange",
      },
      deepLink: `bomcad://${tenant}/operations/sales/orders/${item.sales_order_id}`,
      sections: [
        {
          title: "Ticket Details",
          items: [
            { label: "Sales Order", value: item.sales_order_id, mono: true },
            { label: "Customer", value: item.customer_name },
            { label: "Order Value", value: formatMoney(item.order_total, item.currency), mono: true },
            { label: "Department", value: item.department || "Sales" },
            { label: "Priority", value: formatStatusLabel(item.priority || "normal") },
            { label: "Assignee", value: item.assignee || "Unassigned" },
            ...(item.linked_blocker_code
              ? [{ label: "Linked Blocker", value: formatEnumLabel(item.linked_blocker_code) }]
              : []),
            ...(item.proposal_id
              ? [{ label: "Approval Proposal", value: item.proposal_id, mono: true }]
              : []),
          ],
        },
        {
          title: "Summary & Workaround",
          items: [
            { label: "Issue", value: item.body },
            { label: "Workaround", value: item.workaround_summary || "None documented yet" },
            { label: "Logged By", value: `${item.author} · ${formatTs(item.created_at)}` },
          ],
        },
      ],
    });
  };

  return (
    <div
      data-testid="sales-escalations-panel"
      style={{ display: "flex", flexDirection: "column", gap: "var(--gap-md)" }}
    >
      {/* Department & Status Filter Bar */}
      <div className="filter-bar">
        <div className="chip-group">
          {DEPARTMENTS.map((dept) => {
            const active = department === dept;
            const count =
              dept === "All"
                ? data?.open_count ?? 0
                : byDept[dept] ?? 0;
            return (
              <button
                key={dept}
                type="button"
                className={`filter-chip${active ? " active" : ""}`}
                data-testid={`escalations-dept-${dept.toLowerCase().replace(/\s+/g, "-")}`}
                onClick={() => setDepartment(dept)}
              >
                <span>{dept}</span>
                {count > 0 && <span className="num cell-muted">{count}</span>}
              </button>
            );
          })}
        </div>

        <div style={{ display: "flex", gap: 8, alignItems: "center" }}>
          <div className="segmented" role="group" aria-label="Escalation status filter">
            <button
              type="button"
              className={statusFilter === "open" ? "active" : undefined}
              data-testid="escalations-status-open"
              onClick={() => setStatusFilter("open")}
            >
              Open
            </button>
            <button
              type="button"
              className={statusFilter === "all" ? "active" : undefined}
              data-testid="escalations-status-all"
              onClick={() => setStatusFilter("all")}
            >
              All
            </button>
          </div>
          <button
            type="button"
            className="icon-btn bordered"
            onClick={() => void escalationsQuery.refetch()}
            disabled={escalationsQuery.isFetching}
            title="Refresh escalation queue"
          >
            <RefreshCw size={13} />
          </button>
        </div>
      </div>

      <div className="card">

        {!isLiveServerConnected ? (
          <div className="card-body" style={{ fontSize: "var(--text-sm)", color: "var(--text-muted)" }}>
            Connect to your live workspace to view and triage cross-department sales order escalations.
          </div>
        ) : escalationsQuery.isLoading ? (
          <div className="card-body" style={{ fontSize: "var(--text-sm)", color: "var(--text-muted)" }}>
            Loading open escalations and workarounds across sales orders…
          </div>
        ) : items.length === 0 ? (
          <div
            className="card-body"
            style={{ display: "flex", alignItems: "center", gap: 10, color: "var(--text-secondary)" }}
          >
            <CheckCircle2 size={16} style={{ color: "var(--status-green)" }} />
            <span>
              {statusFilter === "open"
                ? `No open escalations${department !== "All" ? ` for ${department}` : ""}. Every blocked order is clear.`
                : "No escalations or workarounds logged yet. Use Log Escalation & Workaround on any order blocker."}
            </span>
          </div>
        ) : (
          <div className="card-body" style={{ display: "flex", flexDirection: "column", gap: 10 }}>
            {items.map((item) => {
              const rowKey = `${item.sales_order_id}:${item.note_id}`;
              const stMeta = statusBadgeMeta(item.status);
              const isEditing = editingNoteKey === rowKey;
              const isBusy = updatingKey === rowKey;

              return (
                <div
                  key={rowKey}
                  data-testid={`escalation-row-${item.note_id}`}
                  onClick={() => inspectTicket(item)}
                  style={{
                    padding: "10px 12px",
                    borderRadius: "var(--radius-md)",
                    border: "1px solid var(--border-hairline)",
                    borderLeft: `3px solid ${
                      item.resolved
                        ? "var(--status-green)"
                        : item.priority === "critical"
                          ? "var(--status-red)"
                          : "var(--status-orange)"
                    }`,
                    background: "var(--bg-panel)",
                    cursor: "pointer",
                    display: "flex",
                    flexDirection: "column",
                    gap: 8,
                    opacity: item.resolved ? 0.78 : 1,
                  }}
                >
                  <div
                    style={{
                      display: "flex",
                      alignItems: "center",
                      justifyContent: "space-between",
                      flexWrap: "wrap",
                      gap: 8,
                    }}
                  >
                    <div style={{ display: "flex", alignItems: "center", gap: 6, flexWrap: "wrap" }}>
                      <span className="mono" style={{ fontWeight: 700 }}>
                        {item.sales_order_id}
                      </span>
                      <span style={{ fontWeight: 600 }}>{item.customer_name}</span>
                      <span className="mono money" style={{ fontSize: "var(--text-xs)", color: "var(--text-secondary)" }}>
                        ({formatMoney(item.order_total, item.currency)})
                      </span>
                      <span className={`badge ${deptBadgeClass(item.department)}`}>
                        {item.department || "Sales"}
                      </span>
                      <span className={`badge ${priorityBadgeClass(item.priority)}`}>
                        {formatStatusLabel(item.priority || "normal")}
                      </span>
                      <span className={`status-signal ${stMeta.signal}`}>
                        <span className="dot" />
                        <span>{stMeta.label}</span>
                      </span>
                      {item.linked_blocker_code && (
                        <span className="badge badge-neutral">
                          <AlertTriangle size={10} />
                          <span>{formatEnumLabel(item.linked_blocker_code)}</span>
                        </span>
                      )}
                      {item.proposal_id && (
                        <button
                          type="button"
                          className="badge badge-blue mono"
                          style={{ cursor: "pointer", border: "none" }}
                          onClick={(e) => {
                            e.stopPropagation();
                            onOpenProposal(item.proposal_id!);
                          }}
                          title="Open linked approval proposal in Pending Review"
                        >
                          Proposal {item.proposal_id} →
                        </button>
                      )}
                    </div>

                    <div
                      style={{ display: "flex", alignItems: "center", gap: 6, flexWrap: "wrap" }}
                      onClick={(e) => e.stopPropagation()}
                    >
                      <select
                        className="select inline-select"
                        aria-label={`Status for ${item.note_id}`}
                        data-testid={`escalation-status-select-${item.note_id}`}
                        value={item.status || (item.resolved ? "resolved" : "open")}
                        disabled={isBusy || !canMutateEscalations}
                        onChange={(e) => void handleStatusChange(item, e.target.value)}
                      >
                        <option value="open">Open</option>
                        <option value="in_progress">In Progress</option>
                        <option value="waiting_on_customer">Waiting on Customer</option>
                        <option value="resolved">Resolved</option>
                      </select>

                      {canMutateEscalations && (
                        <button
                          type="button"
                          className="btn"
                          style={{ fontSize: "var(--text-xs)", padding: "3px 8px" }}
                          onClick={() => {
                            if (isEditing) {
                              setEditingNoteKey(null);
                            } else {
                              setEditingNoteKey(rowKey);
                              setEditAssignee(item.assignee ?? "");
                              setEditWorkaround(item.workaround_summary ?? "");
                              setEditPriority(item.priority ?? "normal");
                            }
                          }}
                        >
                          <Edit3 size={11} />
                          <span>{isEditing ? "Cancel" : "Assign / Workaround"}</span>
                        </button>
                      )}

                      <button
                        type="button"
                        className="btn"
                        style={{ fontSize: "var(--text-xs)", padding: "3px 8px" }}
                        onClick={() => onOpenOrder(item.sales_order_id)}
                      >
                        <ClipboardList size={11} />
                        <span>Open Order</span>
                        <ArrowRight size={11} />
                      </button>
                    </div>
                  </div>

                  <div style={{ fontSize: "var(--text-sm)", color: "var(--text-primary)" }}>
                    {item.body}
                  </div>

                  {item.workaround_summary && !isEditing && (
                    <div
                      style={{
                        fontSize: "var(--text-xs)",
                        padding: "6px 8px",
                        borderRadius: "var(--radius-sm)",
                        background: "var(--bg-card)",
                        border: "1px solid var(--border-hairline)",
                        color: "var(--text-primary)",
                      }}
                    >
                      <strong>Workaround:</strong> {item.workaround_summary}
                    </div>
                  )}

                  {isEditing && (
                    <div
                      onClick={(e) => e.stopPropagation()}
                      style={{
                        display: "grid",
                        gridTemplateColumns: "1fr 120px 1.6fr auto",
                        gap: 6,
                        paddingTop: 6,
                        borderTop: "1px solid var(--border-hairline)",
                      }}
                    >
                      <input
                        className="input"
                        value={editAssignee}
                        onChange={(e) => setEditAssignee(e.target.value)}
                        placeholder="Owner / Assignee name"
                        aria-label="Assignee"
                      />
                      <select
                        className="select"
                        value={editPriority}
                        onChange={(e) => setEditPriority(e.target.value)}
                        aria-label="Priority"
                      >
                        <option value="low">Low</option>
                        <option value="normal">Normal</option>
                        <option value="high">High</option>
                        <option value="critical">Critical</option>
                      </select>
                      <input
                        className="input"
                        value={editWorkaround}
                        onChange={(e) => setEditWorkaround(e.target.value)}
                        placeholder="Document workaround / recovery plan…"
                        aria-label="Workaround summary"
                      />
                      <button
                        type="button"
                        className="btn btn-primary"
                        disabled={isBusy}
                        onClick={() => void handleSaveTicketDetails(item)}
                      >
                        <Save size={12} />
                        <span>Save</span>
                      </button>
                    </div>
                  )}

                  <div
                    style={{
                      display: "flex",
                      justifyContent: "space-between",
                      flexWrap: "wrap",
                      gap: 8,
                      fontSize: "var(--text-xs)",
                      color: "var(--text-muted)",
                    }}
                  >
                    <span>
                      <MessageSquare size={11} style={{ verticalAlign: "-2px", marginRight: 4 }} />
                      {item.author} · {formatTs(item.created_at)}
                    </span>
                    <span>
                      Owner: <strong>{item.assignee || "Unassigned"}</strong> · Plant {item.plant_id}
                    </span>
                  </div>
                </div>
              );
            })}
          </div>
        )}
      </div>
    </div>
  );
}
