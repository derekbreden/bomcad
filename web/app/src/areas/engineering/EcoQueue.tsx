import { Fragment, useMemo, useState } from "react";
import { Clock } from "lucide-react";
import { RecordLink } from "../../components/RecordLink";
import { RowActionMenu } from "../../components/RowActionMenu";
import { actorName } from "../../lib/actors";
import { formatEnumLabel } from "../../lib/enumLabels";
import { formatLocalTimestamp, todayIsoDate } from "../../lib/format";
import { useShowSapCodes } from "../../lib/preferences";
import { useAppState } from "../../state/AppStateContext";
import { ecoAwaitsEngineering, ecoAwaitsReview, isIncomingEcoRequest } from "../../state/attention";
import type { EcoRecordDto, EcoWorkflowDto, TenantMemberDto } from "../../types/domain";
import {
  ECO_LANE_LABELS,
  ecoProcessSummary,
  ecoRequestSource,
  ecoStatusSignalClass,
  formatBomChangeBadge,
  formatEcoReason,
  formatEcoStatus,
  formatLaneLabel,
  formatProcessKind,
  formatRoutingChangeBadge,
  normalizeLaneKey,
  type EcoLaneKey,
} from "./ecoLabels";

interface EcoSla {
  overdue: boolean;
  slaHours: number | null;
  hasSla: boolean;
  slaDueAt: string | null;
  workflowVersion: number | null;
  activeStageName: string | null;
  escalationRole: string | null;
}

type EcoWithSla = EcoRecordDto & {
  workflow_version?: number | null;
  active_stage_name?: string | null;
  sla_due_at?: string | null;
  is_overdue?: boolean;
  escalation_role?: string | null;
};

function workflowFor(eco: EcoRecordDto, workflows: EcoWorkflowDto[]): EcoWorkflowDto | undefined {
  const lane = normalizeLaneKey(eco.lane);
  return (
    (eco.workflow_id ? workflows.find((w) => w.workflow_id === eco.workflow_id) : undefined) ??
    workflows.find((w) => normalizeLaneKey(w.lane) === lane && w.is_default) ??
    workflows.find((w) => normalizeLaneKey(w.lane) === lane) ??
    workflows.find((w) => w.is_default)
  );
}

function trimmed(raw: unknown): string | null {
  return typeof raw === "string" && raw.trim() ? raw.trim() : null;
}

/** Where an ECO stands against its workflow's service level. */
function ecoSla(eco: EcoRecordDto, workflows: EcoWorkflowDto[], today: string): EcoSla {
  const ext = eco as EcoWithSla;
  const status = String(eco.status ?? "draft").toLowerCase();
  const wf = workflowFor(eco, workflows);
  const wfVersion = (wf as (EcoWorkflowDto & { version?: number }) | undefined)?.version;
  const workflowVersion =
    typeof ext.workflow_version === "number" && ext.workflow_version > 0
      ? ext.workflow_version
      : typeof wfVersion === "number"
        ? wfVersion
        : null;
  const activeStageName = trimmed(ext.active_stage_name);
  const slaDueAt = trimmed(ext.sla_due_at);
  const escalationRole = trimmed(ext.escalation_role);

  if (status === "draft" || status === "implemented" || status === "rejected") {
    return {
      overdue: false,
      slaHours: null,
      hasSla: false,
      slaDueAt: status === "draft" ? null : slaDueAt,
      workflowVersion,
      activeStageName,
      escalationRole: status === "draft" ? null : escalationRole,
    };
  }
  const stageSlaSum = (wf?.stages ?? []).reduce(
    (acc, s) => acc + (typeof s.sla_hours === "number" && s.sla_hours > 0 ? s.sla_hours : 0),
    0,
  );
  const slaHours =
    typeof wf?.sla_hours === "number" && wf.sla_hours > 0 ? wf.sla_hours : stageSlaSum > 0 ? stageSlaSum : null;
  let overdue: boolean;
  if (typeof ext.is_overdue === "boolean") {
    overdue = ext.is_overdue;
  } else {
    const dueMs = slaDueAt ? Date.parse(slaDueAt) : Number.NaN;
    const createdMs = eco.created_at ? Date.parse(eco.created_at) : Number.NaN;
    overdue =
      Boolean(eco.due_date && eco.due_date < today) ||
      (Number.isFinite(dueMs) && Date.now() > dueMs) ||
      (slaHours !== null && Number.isFinite(createdMs) && (Date.now() - createdMs) / 3_600_000 > slaHours);
  }
  return {
    overdue,
    slaHours,
    hasSla: Boolean(slaHours || eco.due_date || slaDueAt || ext.is_overdue !== undefined),
    slaDueAt,
    workflowVersion,
    activeStageName,
    escalationRole,
  };
}

/** Engineering's queue: requests to write, changes to review, and changes sent back. */
function waitsOnEngineering(eco: EcoRecordDto): boolean {
  return ecoAwaitsEngineering(eco) || ecoAwaitsReview(eco);
}

/** Incoming requests first, then reviews, then changes sent back to their author. */
function waitingRank(eco: EcoRecordDto): number {
  const status = String(eco.status ?? "").toLowerCase();
  if (status === "draft" && isIncomingEcoRequest(eco)) return 0;
  if (status === "changes_requested") return 2;
  return 1;
}

const STATUS_FILTERS = [
  { id: "all", label: "All statuses" },
  { id: "draft", label: "Draft" },
  { id: "in_review", label: "In Review" },
  { id: "changes_requested", label: "Changes Requested" },
  { id: "approved", label: "Approved" },
  { id: "implemented", label: "Implemented" },
  { id: "rejected", label: "Rejected" },
] as const;

export interface EcoQueueProps {
  ecos: EcoRecordDto[];
  loading: boolean;
  workflows: EcoWorkflowDto[];
  members: TenantMemberDto[];
  busyEcoId: string | null;
  canApproveEco: boolean;
  canLinkSalesOrder: boolean;
  onOpen: (ecoId: string) => void;
  onImplement: (eco: EcoRecordDto) => void;
  onDownloadPacket: (ecoId: string) => void;
  onLinkSalesOrder: (eco: EcoRecordDto) => void;
  onApprove: (ecoId: string) => void;
  /** Measures what the change costs open orders and stock; absent when the person can't. */
  onChangeImpact?: (eco: EcoRecordDto) => void;
}

/**
 * Every change order, with the ones waiting on Engineering first: requests raised by Sales or
 * Quality, ECOs under review and ECOs sent back for changes.
 */
export function EcoQueue({
  ecos,
  loading,
  workflows,
  members,
  busyEcoId,
  canApproveEco,
  canLinkSalesOrder,
  onOpen,
  onImplement,
  onDownloadPacket,
  onLinkSalesOrder,
  onApprove,
  onChangeImpact,
}: EcoQueueProps) {
  const { activeTenant, inspect } = useAppState();
  const [showSapCodes] = useShowSapCodes();
  const [statusFilter, setStatusFilter] = useState<string>("all");
  const [laneFilter, setLaneFilter] = useState<"all" | EcoLaneKey>("all");
  const [assigneeFilter, setAssigneeFilter] = useState<string>("all");
  const [overdueOnly, setOverdueOnly] = useState(false);
  const today = todayIsoDate();

  const slaById = useMemo(() => {
    const map = new Map<string, EcoSla>();
    for (const eco of ecos) map.set(eco.eco_id, ecoSla(eco, workflows, today));
    return map;
  }, [ecos, today, workflows]);
  const slaOf = (eco: EcoRecordDto): EcoSla => slaById.get(eco.eco_id) ?? ecoSla(eco, workflows, today);

  const memberNames = useMemo(() => {
    const map = new Map<string, string>();
    for (const m of members) {
      const name = (m.display_name || m.email || "").trim();
      if (!name) continue;
      if (m.user_id) map.set(m.user_id.trim().toLowerCase(), name);
      if (m.email) map.set(m.email.trim().toLowerCase(), name);
    }
    return map;
  }, [members]);

  const assigneeOptions = useMemo(() => {
    const set = new Set<string>();
    for (const m of members) {
      const name = (m.display_name || m.email || "").trim();
      if (name) set.add(name);
    }
    for (const eco of ecos) {
      if (eco.assignee?.trim()) set.add(eco.assignee.trim());
    }
    return Array.from(set).sort();
  }, [ecos, members]);

  const overdueCount = ecos.filter((eco) => slaOf(eco).overdue).length;

  // A filter shows only when the change orders differ on it.
  const statusesPresent = new Set(ecos.map((eco) => String(eco.status ?? "draft").toLowerCase()));
  const statusOptions = STATUS_FILTERS.filter((opt) => opt.id === "all" || statusesPresent.has(opt.id));
  const lanesPresent = Array.from(new Set(ecos.map((eco) => normalizeLaneKey(eco.lane))));
  const assigneesPresent = new Set(ecos.map((eco) => (eco.assignee ?? "").trim()));
  const showStatusFilter = statusOptions.length > 2;
  const showLaneFilter = lanesPresent.length > 1;
  const showAssigneeFilter = assigneesPresent.size > 1;
  const status_ = showStatusFilter ? statusFilter : "all";
  const lane_ = showLaneFilter ? laneFilter : "all";
  const assignee_ = showAssigneeFilter ? assigneeFilter : "all";
  const overdueOnly_ = overdueCount > 0 && overdueOnly;

  const visible = ecos.filter((eco) => {
    const status = String(eco.status ?? "draft").toLowerCase();
    if (status_ !== "all" && status !== status_) return false;
    if (lane_ !== "all" && normalizeLaneKey(eco.lane) !== lane_) return false;
    const assignee = (eco.assignee ?? "").trim();
    if (assignee_ === "__unassigned__" && assignee) return false;
    if (assignee_ !== "all" && assignee_ !== "__unassigned__" && assignee !== assignee_) return false;
    if (overdueOnly_ && !slaOf(eco).overdue) return false;
    return true;
  });

  const waiting = visible
    .filter(waitsOnEngineering)
    .sort((a, b) => {
      const rank = waitingRank(a) - waitingRank(b);
      if (rank !== 0) return rank;
      const overdue = Number(slaOf(b).overdue) - Number(slaOf(a).overdue);
      if (overdue !== 0) return overdue;
      return (a.created_at ?? "").localeCompare(b.created_at ?? "");
    });
  const others = visible.filter((eco) => !waitsOnEngineering(eco));
  const filtered = status_ !== "all" || lane_ !== "all" || assignee_ !== "all" || overdueOnly_;

  const inspectEco = (eco: EcoRecordDto) => {
    const sla = slaOf(eco);
    const status = String(eco.status ?? "draft").toLowerCase();
    inspect({
      id: eco.eco_id,
      kind: "Engineering Change Order",
      area: "engineering",
      title: eco.title,
      status: {
        label: formatEcoStatus(eco.status),
        tone:
          status === "implemented"
            ? "green"
            : status === "approved"
              ? "teal"
              : status === "rejected"
                ? "red"
                : status === "changes_requested"
                  ? "orange"
                  : status === "in_review"
                    ? "blue"
                    : "amber",
      },
      deepLink: `bomcad://${activeTenant}/engineering/eco/${eco.eco_id}`,
      sections: [
        {
          title: "Change Record",
          items: [
            { label: "Part ID", value: eco.part_id, mono: true },
            { label: "Revision", value: `${eco.from_rev} → ${eco.to_rev}`, mono: true },
            { label: "Lane", value: formatLaneLabel(eco.lane) },
            { label: "Process", value: formatProcessKind(eco.process_kind) },
            ...(eco.affected_op_seq ? [{ label: "Affected operation", value: String(eco.affected_op_seq) }] : []),
            ...(eco.sales_order_id ? [{ label: "Sales Order", value: eco.sales_order_id, mono: true }] : []),
            ...(eco.customer_id ? [{ label: "Customer", value: eco.customer_id, mono: true }] : []),
            ...(eco.source_ncr_id ? [{ label: "NCR", value: eco.source_ncr_id, mono: true }] : []),
            ...(eco.source_capa_id ? [{ label: "CAPA", value: eco.source_capa_id, mono: true }] : []),
            ...(eco.assignee ? [{ label: "Assignee", value: eco.assignee }] : []),
            ...(sla.workflowVersion ? [{ label: "Workflow Version", value: `v${sla.workflowVersion}`, mono: true }] : []),
            ...(sla.activeStageName ? [{ label: "Active Stage", value: sla.activeStageName }] : []),
            ...(sla.slaDueAt ? [{ label: "SLA Due", value: formatLocalTimestamp(sla.slaDueAt) }] : []),
            ...(sla.escalationRole ? [{ label: "Escalation Role", value: formatEnumLabel(sla.escalationRole) }] : []),
            ...(eco.due_date ? [{ label: "Due Date", value: eco.due_date, mono: true }] : []),
            ...(eco.effective_date
              ? [{ label: showSapCodes ? "Effective Date (DATUV)" : "Effective Date", value: eco.effective_date, mono: true }]
              : []),
            ...(eco.external_issue_key ? [{ label: "Jira Key", value: eco.external_issue_key, mono: true }] : []),
            ...(eco.reason ? [{ label: "Reason", value: formatEcoReason(eco.reason) }] : []),
          ],
        },
        ...(eco.bom_changes && eco.bom_changes.length > 0
          ? [
              {
                title: `BOM Redlines (${eco.bom_changes.length})`,
                items: eco.bom_changes.map((ch, idx) => {
                  const badge = formatBomChangeBadge(ch);
                  return {
                    label: `Redline #${idx + 1}`,
                    value: `${badge.label}${ch.note ? ` · ${ch.note}` : ""}`,
                    mono: true,
                  };
                }),
              },
            ]
          : []),
        ...(eco.routing_changes && eco.routing_changes.length > 0
          ? [
              {
                title: `Routing Changes (${eco.routing_changes.length})`,
                items: eco.routing_changes.map((rc, idx) => ({
                  label: `Op #${idx + 1}`,
                  value: formatRoutingChangeBadge(rc).label,
                  mono: true,
                })),
              },
            ]
          : []),
      ],
    });
  };

  const renderRequestedBy = (eco: EcoRecordDto) => {
    const source = ecoRequestSource(eco);
    if (source) {
      return (
        <>
          <div className="eco-queue-from">{source.department}</div>
          <div className="eco-queue-sub">
            <RecordLink kind={source.kind} id={source.id} testId={`eco-source-link-${eco.eco_id}`} />
            {source.kind === "sales_order" && eco.customer_id && (
              <>
                {" · "}
                <RecordLink kind="customer" id={eco.customer_id} testId={`eco-customer-link-${eco.eco_id}`} />
              </>
            )}
          </div>
        </>
      );
    }
    const drafter = (eco.drafted_by ?? "").trim();
    return (
      <div className="eco-queue-from">
        {drafter ? (actorName(drafter, (id) => memberNames.get(id.toLowerCase())) ?? "Engineering") : "Engineering"}
      </div>
    );
  };

  const renderRow = (eco: EcoRecordDto) => {
    const processSummary = ecoProcessSummary(eco);
    const status = String(eco.status ?? "draft").toLowerCase();
    const busy = busyEcoId === eco.eco_id;
    const sla = slaOf(eco);
    const governed =
      Boolean(eco.workflow_id) ||
      Boolean(eco.lane && eco.lane.trim().length > 0) ||
      workflows.some((w) => normalizeLaneKey(w.lane) === normalizeLaneKey(eco.lane) || w.is_default) ||
      status === "in_review";
    const canImplement = canApproveEco && status === "approved";
    const canDirectApprove = canApproveEco && !governed && status === "draft";
    const primaryLabel =
      status === "draft"
        ? isIncomingEcoRequest(eco)
          ? "Open request"
          : "Open draft"
        : governed && (status === "in_review" || status === "changes_requested")
          ? "Review & sign off"
          : "Review";
    return (
      <tr
        key={eco.eco_id}
        data-testid={`eco-row-${eco.eco_id}`}
        style={{ cursor: "pointer" }}
        onClick={() => {
          inspectEco(eco);
          onOpen(eco.eco_id);
        }}
      >
        <td className="lead-on-phone">
          <div className="eco-queue-title">{eco.title}</div>
          <div className="eco-queue-sub">
            <span className="mono">{eco.eco_id}</span>
            {processSummary ? ` · ${processSummary}` : ""}
            {showLaneFilter ? ` · ${formatLaneLabel(eco.lane)}` : ""}
          </div>
          {((eco.bom_changes?.length ?? 0) > 0 || (eco.routing_changes?.length ?? 0) > 0) && (
            <div className="eco-queue-badges" data-testid={`eco-bom-badges-${eco.eco_id}`}>
              {(eco.bom_changes ?? []).map((ch, idx) => {
                const badge = formatBomChangeBadge(ch);
                return (
                  <span key={`bc-${idx}`} className={`badge ${badge.badgeClass} mono`}>
                    {badge.label}
                  </span>
                );
              })}
              {(eco.routing_changes ?? []).map((rc, idx) => {
                const badge = formatRoutingChangeBadge(rc);
                return (
                  <span key={`rc-${idx}`} className={`badge ${badge.badgeClass} mono`}>
                    {badge.label}
                  </span>
                );
              })}
            </div>
          )}
        </td>
        <td data-label="Part">
          <div className="nowrap">
            <RecordLink kind="part" id={eco.part_id} /> <span className="mono">· Rev {eco.from_rev} → {eco.to_rev}</span>
          </div>
          {eco.effective_date && (
            <div className="eco-queue-sub mono">
              {showSapCodes ? `DATUV ${eco.effective_date}` : `Effective ${eco.effective_date}`}
            </div>
          )}
        </td>
        <td data-label="From">{renderRequestedBy(eco)}</td>
        <td data-label="Assignee">
          <div className="eco-queue-from">{eco.assignee || "Unassigned"}</div>
          {status !== "draft" && sla.overdue ? (
            <div className="eco-queue-badges">
              <span className="badge badge-red" data-testid={`eco-overdue-badge-${eco.eco_id}`}>
                Overdue
              </span>
              {sla.escalationRole && (
                <span className="eco-queue-sub" data-testid={`eco-escalation-badge-${eco.eco_id}`}>
                  Escalates to {formatEnumLabel(sla.escalationRole)}
                </span>
              )}
            </div>
          ) : sla.slaDueAt && status !== "draft" ? (
            <div className="eco-queue-sub">Due {formatLocalTimestamp(sla.slaDueAt)}</div>
          ) : eco.due_date ? (
            <div className="eco-queue-sub mono nowrap">Due {eco.due_date}</div>
          ) : null}
        </td>
        <td className="nowrap" data-label="Status">
          <span className={`status-signal ${ecoStatusSignalClass(eco.status)}`}>
            <span className="dot" />
            <span>{formatEcoStatus(eco.status)}</span>
          </span>
          {sla.activeStageName && status !== "draft" && (
            <div className="eco-queue-sub" data-testid={`eco-active-stage-${eco.eco_id}`}>
              {sla.activeStageName}
            </div>
          )}
        </td>
        <td className="align-right nowrap" onClick={(e) => e.stopPropagation()}>
          <RowActionMenu
            menuLabel={`Actions for ${eco.eco_id}`}
            primary={{
              label: primaryLabel,
              testId: `eco-open-detail-btn-${eco.eco_id}`,
              onClick: () => onOpen(eco.eco_id),
            }}
            overflow={[
              ...(canImplement
                ? [
                    {
                      label: busy ? "Running…" : "Implement ECO",
                      disabled: busy,
                      testId: `eco-implement-btn-${eco.eco_id}`,
                      onClick: () => onImplement(eco),
                    },
                  ]
                : []),
              ...(onChangeImpact
                ? [{ label: "Change impact", disabled: busy, testId: `eco-impact-btn-${eco.eco_id}`, onClick: () => onChangeImpact(eco) }]
                : []),
              {
                label: "Download ECO Packet PDF",
                disabled: busy,
                testId: `eco-download-pdf-btn-${eco.eco_id}`,
                onClick: () => onDownloadPacket(eco.eco_id),
              },
              ...(canLinkSalesOrder
                ? [
                    {
                      label: "Link Sales Order",
                      disabled: busy,
                      testId: `eco-link-so-btn-${eco.eco_id}`,
                      onClick: () => onLinkSalesOrder(eco),
                    },
                  ]
                : []),
              ...(canDirectApprove
                ? [
                    {
                      label: "Approve ECO",
                      disabled: busy,
                      testId: `eco-approve-btn-${eco.eco_id}`,
                      onClick: () => onApprove(eco.eco_id),
                    },
                  ]
                : []),
            ]}
          />
        </td>
      </tr>
    );
  };

  const groups = [
    { key: "waiting", title: "Requests and reviews", rows: waiting },
    { key: "others", title: "Other changes", rows: others },
  ].filter((g) => g.rows.length > 0);
  const showGroupHeads = waiting.length > 0;

  return (
    <div className="card" data-testid="eco-review-queue">
      {(overdueCount > 0 || showStatusFilter || showLaneFilter || showAssigneeFilter) && (
        <div className="frontline-table-toolbar eco-queue-filters">
          {overdueCount > 0 && (
            <button
              type="button"
              className={`filter-chip${overdueOnly ? " active" : ""}`}
              onClick={() => setOverdueOnly((v) => !v)}
              data-testid="eco-filter-overdue"
            >
              <Clock size={11} />
              <span>{overdueCount} overdue</span>
            </button>
          )}
          {showStatusFilter && (
            <select
              className="select inline-select"
              value={statusFilter}
              onChange={(e) => setStatusFilter(e.target.value)}
              aria-label="Filter change orders by status"
              data-testid="eco-filter-status"
            >
              {statusOptions.map((opt) => (
                <option key={opt.id} value={opt.id}>
                  {opt.label}
                </option>
              ))}
            </select>
          )}
          {showLaneFilter && (
            <select
              className="select inline-select"
              value={laneFilter}
              onChange={(e) => setLaneFilter(e.target.value as "all" | EcoLaneKey)}
              aria-label="Filter change orders by lane"
              data-testid="eco-filter-lane"
            >
              <option value="all">All lanes</option>
              {lanesPresent.map((lane) => (
                <option key={lane} value={lane}>
                  {ECO_LANE_LABELS[lane]}
                </option>
              ))}
            </select>
          )}
          {showAssigneeFilter && (
            <select
              className="select inline-select"
              value={assigneeFilter}
              onChange={(e) => setAssigneeFilter(e.target.value)}
              aria-label="Filter change orders by assignee"
              data-testid="eco-filter-assignee"
            >
              <option value="all">All assignees</option>
              {assigneesPresent.has("") && <option value="__unassigned__">Unassigned</option>}
              {assigneeOptions.map((name) => (
                <option key={name} value={name}>
                  {name}
                </option>
              ))}
            </select>
          )}
        </div>
      )}

      <div data-testid="persisted-ecos-card">
        {loading ? (
          <div className="card-body eco-queue-empty">Loading change orders…</div>
        ) : groups.length === 0 ? (
          <div className="card-body eco-queue-empty">
            {ecos.length === 0
              ? "No change orders yet."
              : filtered
                ? "No change orders match these filters."
                : "No change orders."}
          </div>
        ) : (
          <div className="table-wrap">
            <table className="data-table stack-on-phone eco-queue-table">
              <thead>
                <tr>
                  <th>Change</th>
                  <th>Part</th>
                  <th>From</th>
                  <th>Assignee</th>
                  <th>Status</th>
                  <th className="align-right">Actions</th>
                </tr>
              </thead>
              <tbody>
                {groups.map((group) => (
                  <Fragment key={group.key}>
                    {showGroupHeads && (
                      <tr className="eco-queue-group" data-testid={`eco-group-${group.key}`}>
                        <th colSpan={6} scope="colgroup">
                          <span>{group.title}</span>
                          <span className="eco-queue-group-count">{group.rows.length}</span>
                        </th>
                      </tr>
                    )}
                    {group.rows.map(renderRow)}
                  </Fragment>
                ))}
              </tbody>
            </table>
          </div>
        )}
      </div>
    </div>
  );
}
