import { useQuery } from "@tanstack/react-query";
import {
  Activity,
  Boxes,
  CheckCircle2,
  Inbox,
  Plug,
  RefreshCw,
  ShoppingCart,
  Users,
  Wrench,
} from "lucide-react";
import { bomcadApi, formatApiError } from "../../api/client";
import { useQueryErrorToast } from "../../api/useQueryErrorToast";
import { OpenEscalationsChip } from "../../components/OpenEscalationsChip";
import { RowActionMenu } from "../../components/RowActionMenu";
import {
  DEMO_CM25_GANTT,
  DEMO_MD04_ROWS,
  DEMO_PROPOSALS,
  DEMO_QUALITY_CERTS,
  DEMO_REMNANTS,
} from "../../data/demoWorkspace";
import { formatEnumLabel, formatStatusLabel } from "../../lib/enumLabels";
import { useAppState, useCapabilities } from "../../state/AppStateContext";
import { DESTINATIONS, type DestinationId } from "../../types/domain";

const VALID_DESTINATION_IDS = new Set<string>(DESTINATIONS.map((d) => d.id));

function asDestinationId(raw: string | undefined): DestinationId | null {
  if (!raw) return null;
  return VALID_DESTINATION_IDS.has(raw) ? (raw as DestinationId) : null;
}

const NON_MFG_PROFILES = new Set(["ag_farm", "local_service", "smb_general"]);

function stripSapTcodes(text: string): string {
  return text
    .replace(/\s*\((?:MD04|MD07|CM25|COHV|CO01|CO02|CO27|ME51N|ME21N|VA01|MM01|MM02|CS02|CA02|MIGO)(?:\s*\/\s*(?:MD04|MD07|CM25|COHV|CO01|CO02|CO27|ME51N|ME21N|VA01|MM01|MM02|CS02|CA02|MIGO))*\)/gi, "")
    .replace(/\b(?:MD07|MD04)\b/g, "Planning")
    .replace(/\bCM25\b/g, "Capacity Schedule")
    .replace(/\bCOHV\b/g, "Work Orders")
    .replace(/\bME51N\b/g, "Purchase Requisition")
    .replace(/\bVA01\b/g, "Sales Order")
    .replace(/\s{2,}/g, " ")
    .trim();
}

interface AttentionRow {
  id: string;
  severity: "err" | "warn" | "ok";
  severityLabel: string;
  area: string;
  title: string;
  detail: string;
  destination: DestinationId | null;
  actionLabel: string;
}

export function OpsOverviewView() {
  const {
    activeTenant,
    activeCompany,
    activeTenantObj,
    activeTenantProfile,
    activeRoles,
    isLiveServerConnected,
    liveAuthenticated,
    navigate,
  } = useAppState();
  const caps = useCapabilities();
  const isNonMfg = NON_MFG_PROFILES.has(activeTenantProfile);
  const canSeeEcoReviewPill = !isNonMfg && (caps.can_review_eco || caps.can_edit_planning_params);
  const hasPlannerRole = activeRoles.some((r) => {
    const norm = r.trim().toLowerCase();
    return norm === "planner" || norm === "manufacturing";
  });
  const isPlannerPrimary =
    !isNonMfg &&
    !caps.is_admin &&
    (hasPlannerRole || (caps.can_edit_planning_params && !caps.can_manage_finance_master));

  const overviewQuery = useQuery({
    queryKey: ["overview", activeTenant, "operations"],
    queryFn: () => bomcadApi.getOverview(activeTenant, { area: "operations" }),
    enabled: liveAuthenticated,
    retry: false,
  });

  const openEcosQuery = useQuery({
    queryKey: ["ops-overview-ecos-in-review", activeTenant, activeCompany],
    queryFn: () =>
      bomcadApi.listEcos(activeTenant, {
        company: activeCompany,
        status: "in_review",
      }),
    enabled: Boolean(liveAuthenticated && activeTenant && canSeeEcoReviewPill),
    staleTime: 20_000,
    retry: false,
  });

  const ecosInReviewCount = (() => {
    if (!isLiveServerConnected || !canSeeEcoReviewPill) return 0;
    const list = Array.isArray(openEcosQuery.data?.ecos) ? openEcosQuery.data.ecos : [];
    return list.filter((eco) => String(eco.status ?? "").trim().toLowerCase() === "in_review").length;
  })();

  const companiesQuery = useQuery({
    queryKey: ["master", activeTenant, "companies"],
    queryFn: () => bomcadApi.listMaster(activeTenant, "companies", { include_archived: false }),
    enabled: liveAuthenticated && !activeTenantObj?.legal_name?.trim(),
    retry: false,
  });

  const liveCompanyLegalName = (() => {
    const first = companiesQuery.data?.items?.find((c) => !c.archived)?.data as
      | Record<string, unknown>
      | undefined;
    const legal = String(first?.legal_name ?? first?.name ?? "").trim();
    return legal;
  })();
  const workspaceName = activeTenantObj?.legal_name?.trim() || liveCompanyLegalName || "this workspace";
  const workspaceNameSentenceEnd = workspaceName.replace(/\.+$/, "");

  useQueryErrorToast("Operations overview", overviewQuery.error, liveAuthenticated);

  const live = overviewQuery.data;
  const liveMaint = live?.maintenance as
    | { active_breakdowns_count?: number; active_breakdowns?: number }
    | undefined;
  const liveFlat = live as { active_breakdowns?: number } | undefined;

  // C11: Read canonical nested v2 objects first, falling back to flat compat keys.
  const readyProposals = isLiveServerConnected
    ? Number(live?.proposals?.pending_count ?? live?.verified_proposals ?? live?.pending_proposals ?? 0)
    : DEMO_PROPOSALS.filter((p) => p.status === "verified").length;
  const blockedCoc = isLiveServerConnected
    ? Number(live?.quality?.coc_blocked_count ?? live?.coc_blocked_count ?? 0)
    : DEMO_QUALITY_CERTS.filter((c) => c.cocStatus === "COC_EVIDENCE_MISSING").length;
  const shortages = isLiveServerConnected
    ? Number(live?.mrp?.md07_exceptions ?? live?.md07_exceptions ?? live?.shortages ?? 0)
    : DEMO_MD04_ROWS.filter((r) => r.exception !== null).length;
  const pmOutages = isLiveServerConnected
    ? Number(
        liveMaint?.active_breakdowns_count ??
          liveMaint?.active_breakdowns ??
          liveFlat?.active_breakdowns ??
          live?.pm_outages ??
          0,
      )
    : DEMO_CM25_GANTT.flatMap((w) => w.bars).filter((b) => b.kind === "pm-outage").length;
  const remnantCount = isLiveServerConnected
    ? Number(live?.inventory?.remnant_count ?? live?.remnant_count ?? 0)
    : DEMO_REMNANTS.length;

  const liveAlerts = Array.isArray(live?.alerts) ? live.alerts : [];
  const overviewErr = overviewQuery.isError ? formatApiError(overviewQuery.error) : null;
  const companyCount = activeTenantObj?.companies?.length ?? 1;

  // Build deterministic exception-first attention queue (critical errors first, then warnings)
  const attentionRows: AttentionRow[] = [];
  if (isLiveServerConnected) {
    if (liveAlerts.length > 0) {
      liveAlerts.forEach((alert, idx) => {
        const sevRaw = String(alert.severity ?? "warning").toLowerCase();
        const isErr = sevRaw === "error" || sevRaw === "critical";
        attentionRows.push({
          id: String(alert.id ?? `alert-${idx}`),
          severity: isErr ? "err" : "warn",
          severityLabel: isErr ? "Action required" : formatStatusLabel(sevRaw),
          area: alert.destination
            ? formatEnumLabel(alert.destination.replace(/^ops\./, ""))
            : "Operations",
          title: stripSapTcodes(alert.title),
          detail: alert.detail ? stripSapTcodes(alert.detail) : "",
          destination: asDestinationId(alert.destination),
          actionLabel: "Open",
        });
      });
    } else if (!isNonMfg) {
      if (blockedCoc > 0) {
        attentionRows.push({
          id: "coc-holds",
          severity: "err",
          severityLabel: "Blocked",
          area: "Quality",
          title: `${blockedCoc} CoC hold${blockedCoc === 1 ? "" : "s"} — inspection required`,
          detail: "Physical QA measurements are required before CoC or Cert Packet release.",
          destination: "ops.quality",
          actionLabel: "Inspect",
        });
      }
      if (pmOutages > 0) {
        attentionRows.push({
          id: "pm-outages",
          severity: "warn",
          severityLabel: "Outage",
          area: "Capacity",
          title: `${pmOutages} active maintenance breakdown${pmOutages === 1 ? "" : "s"}`,
          detail: "Review impacted work centers and finite-capacity schedule.",
          destination: "ops.planning",
          actionLabel: "View Schedule",
        });
      }
      if (shortages > 0) {
        attentionRows.push({
          id: "md07-shortages",
          severity: "warn",
          severityLabel: "Shortage",
          area: "Planning",
          title: `${shortages} open planning exception${shortages === 1 ? "" : "s"}`,
          detail: "Review material shortages and reschedule recommendations.",
          destination: "ops.planning",
          actionLabel: "Review",
        });
      }
    }
    if (readyProposals > 0) {
      attentionRows.push({
        id: "pending-approvals",
        severity: "warn",
        severityLabel: "Pending review",
        area: "Approvals",
        title: `${readyProposals} verified draft${readyProposals === 1 ? "" : "s"} awaiting sign-off`,
        detail: caps.is_agent
          ? "Human reviewer sign-off required before posting."
          : "Review diffs and approve or execute staged drafts.",
        destination: "ops.review",
        actionLabel: "Review",
      });
    }
  } else if (!isNonMfg) {
    attentionRows.push(
      {
        id: "preview-coc",
        severity: "err",
        severityLabel: "Blocked",
        area: "Quality",
        title: "WO-8824 · CoC hold — inspection required",
        detail: "0 physical QA inspections recorded for PRT-SHF-405.",
        destination: "ops.quality",
        actionLabel: "Inspect",
      },
      {
        id: "preview-pm",
        severity: "warn",
        severityLabel: "Outage",
        area: "Capacity",
        title: "WC-HAAS-VF4 · Maintenance breakdown (PM-BD-404)",
        detail: "Spindle drawbar down 5.5 hrs; WO-8829 auto-shifted on the capacity schedule.",
        destination: "ops.planning",
        actionLabel: "View Schedule",
      },
      {
        id: "preview-approvals",
        severity: "warn",
        severityLabel: "Pending review",
        area: "Approvals",
        title: `${readyProposals} verified drafts ready in Approvals`,
        detail: "Staged proposals verified against local ledger.",
        destination: "ops.review",
        actionLabel: "Review",
      },
    );
  }

  attentionRows.sort((a, b) => {
    const rank = { err: 0, warn: 1, ok: 2 };
    return rank[a.severity] - rank[b.severity];
  });

  const destinations: Array<{
    id: DestinationId;
    label: string;
    metric: string;
    detail: string;
    icon: typeof Inbox;
    visible: boolean;
  }> = isNonMfg
    ? [
        {
          id: "ops.review",
          label: "Approvals",
          metric: `${readyProposals} pending`,
          detail: "Staged drafts waiting for human review",
          icon: Inbox,
          visible: true,
        },
        {
          id: "ops.master",
          label: "Contacts & Accounts",
          metric: `${companyCount} compan${companyCount === 1 ? "y" : "ies"}`,
          detail: "Customers, vendors, and master records",
          icon: Users,
          visible: true,
        },
        {
          id: "ops.integrations",
          label: "Integrations",
          metric: "Ready",
          detail: "QuickBooks, CSV imports, and connected tools",
          icon: Plug,
          visible: caps.is_admin || caps.can_manage_agents || caps.can_manage_finance_master || caps.can_read_all,
        },
        {
          id: "books.overview",
          label: "Books Overview",
          metric: "Ledger",
          detail: "Cash position, AR/AP, and financial statements",
          icon: Activity,
          visible: true,
        },
      ]
    : [
        {
          id: "ops.sales",
          label: "Sales & Orders",
          metric: "Orders & Quotes",
          detail: "Customer orders, readiness blockers, quotes, and availability",
          icon: ShoppingCart,
          visible: true,
        },
        {
          id: "ops.planning",
          label: "Planning & MRP",
          metric: `${shortages} exceptions · ${pmOutages} outages`,
          detail: "Pegged supply/demand, exceptions, and finite capacity",
          icon: Activity,
          visible: true,
        },
        {
          id: "ops.mes",
          label: "Work Orders & Shop",
          metric: "Production Queue",
          detail: "Production control, work center clocking, and job costing",
          icon: Wrench,
          visible: true,
        },
        {
          id: "ops.inventory",
          label: "Parts & Inventory",
          metric: `${remnantCount} bar remnants`,
          detail: "On-hand stock, Purchasing & POs, Non-Stock PRs, STO Transfers, lot traceability, and remnants",
          icon: Boxes,
          visible: true,
        },
        {
          id: "ops.review",
          label: "Approvals",
          metric: `${readyProposals} ready`,
          detail: "Verified proposals awaiting review and execution",
          icon: Inbox,
          visible: true,
        },
      ];

  const visibleDestinations = destinations.filter((d) => d.visible);

  return (
    <>
      <div className="page-header">
        <div className="page-header-left">
          <h1 className="page-title">Operations Overview</h1>
        </div>
        <div className="page-actions">
          <div className="inline-metric">
            {isNonMfg ? (
              <span>
                {readyProposals} approvals · {liveAlerts.length} alerts
              </span>
            ) : (
              <span>
                {shortages} exceptions · {blockedCoc} CoC holds · {readyProposals} approvals
              </span>
            )}
          </div>
          <OpenEscalationsChip />
          {ecosInReviewCount > 0 && (
            <button
              type="button"
              className="btn btn-ghost btn-sm"
              data-testid="ops-eco-review-chip"
              onClick={() => navigate("eng.eco")}
              style={{
                display: "inline-flex",
                alignItems: "center",
                gap: 6,
                fontSize: 12,
                fontWeight: 500,
                color: "var(--run-ink, #1d4ed8)",
                borderColor: "color-mix(in srgb, var(--run-dot, #2563eb) 28%, var(--line-default))",
                background: "color-mix(in srgb, var(--run-dot, #2563eb) 8%, var(--bg-ground))",
              }}
              title="Open Engineering Changes awaiting CCB review"
            >
              <span
                aria-hidden="true"
                style={{
                  width: 6,
                  height: 6,
                  borderRadius: "50%",
                  background: "var(--run-dot, #2563eb)",
                  flexShrink: 0,
                }}
              />
              <span>
                {ecosInReviewCount} {ecosInReviewCount === 1 ? "ECO" : "ECOs"} in review
              </span>
            </button>
          )}
          {isLiveServerConnected && (
            <button
              type="button"
              className="btn"
              disabled={overviewQuery.isFetching}
              onClick={() => {
                void overviewQuery.refetch();
                if (canSeeEcoReviewPill) void openEcosQuery.refetch();
              }}
              title="Refresh operations status"
            >
              <RefreshCw size={13} />
              <span>Refresh</span>
            </button>
          )}
          <button
            type="button"
            className="btn btn-primary"
            data-testid="ops-overview-primary-cta"
            onClick={() =>
              navigate(
                isPlannerPrimary
                  ? "ops.planning"
                  : readyProposals > 0
                    ? "ops.review"
                    : isNonMfg
                      ? "ops.master"
                      : "ops.sales",
              )
            }
          >
            {isPlannerPrimary ? (
              <>
                <Activity size={13} />
                <span>Planning &amp; MRP</span>
              </>
            ) : readyProposals > 0 ? (
              <>
                <Inbox size={13} />
                <span>Review Approvals ({readyProposals})</span>
              </>
            ) : isNonMfg ? (
              <>
                <Users size={13} />
                <span>Contacts &amp; Accounts</span>
              </>
            ) : (
              <>
                <ShoppingCart size={13} />
                <span>Sales Orders</span>
              </>
            )}
          </button>
        </div>
      </div>

      {/* Hairline Exception-First Attention Table */}
      <div className="card">
        <div className="card-header">
          <h2 className="card-title">
            <span>{isNonMfg ? "Workspace Attention" : "Active Exceptions & Holds"}</span>
          </h2>
          <span className="cell-muted num">
            {attentionRows.length === 0 ? "All clear" : `${attentionRows.length} open`}
          </span>
        </div>

        {isLiveServerConnected && !liveAuthenticated ? (
          <div className="card-body cell-secondary">
            Sign in and select a workspace to view live operational status.
          </div>
        ) : isLiveServerConnected && overviewQuery.isLoading ? (
          <div className="card-body cell-muted">
            Loading live operations status for {workspaceName}…
          </div>
        ) : overviewErr ? (
          <div className="card-body">
            <div className="issue-row">
              <div className="issue-head">
                <span>Failed to load live overview ({overviewErr.title})</span>
                <span className="issue-tag">Error</span>
              </div>
              <div className="issue-desc">{overviewErr.message}</div>
              <div className="issue-acts">
                <button
                  type="button"
                  className="btn-link"
                  onClick={() => void overviewQuery.refetch()}
                >
                  Retry →
                </button>
              </div>
            </div>
          </div>
        ) : attentionRows.length === 0 ? (
          <div
            className="card-body"
            style={{ display: "flex", alignItems: "center", gap: 8, color: "var(--ink-secondary)" }}
          >
            <CheckCircle2 size={15} style={{ color: "var(--ok-dot)", flexShrink: 0 }} />
            <span>
              {isNonMfg
                ? `All clear — no active operational alerts in ${workspaceNameSentenceEnd}.`
                : `No active CoC holds, planning exceptions, or work-center outages in ${workspaceNameSentenceEnd}.`}
            </span>
          </div>
        ) : (
          <div className="table-wrap">
            <table className="data-table">
              <thead>
                <tr>
                  <th style={{ width: 132 }}>Status</th>
                  <th style={{ width: 140 }}>Area</th>
                  <th>Issue</th>
                  <th className="r" style={{ width: 120 }} />
                </tr>
              </thead>
              <tbody>
                {attentionRows.map((row) => (
                  <tr
                    key={row.id}
                    onClick={() => {
                      if (row.destination) navigate(row.destination);
                    }}
                  >
                    <td>
                      <span className={`status-signal ${row.severity}`}>
                        <span className="dot" />
                        <span>{row.severityLabel}</span>
                      </span>
                    </td>
                    <td className="cell-muted">{row.area}</td>
                    <td>
                      <div className="payee-cell">
                        <span className="payee-name">{row.title}</span>
                        {row.detail && <span className="payee-memo">{row.detail}</span>}
                      </div>
                    </td>
                    <td className="r">
                      {row.destination && (
                        <RowActionMenu
                          primary={{
                            label: row.actionLabel,
                            onClick: () => navigate(row.destination!),
                          }}
                          menuLabel={`Actions for ${row.title}`}
                        />
                      )}
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        )}
      </div>

      {/* Hairline Workspaces / Destinations Table */}
      <div className="card">
        <div className="card-header">
          <h2 className="card-title">Workbenches</h2>
          <span className="cell-muted num">{visibleDestinations.length} views</span>
        </div>
        <div className="table-wrap">
          <table className="data-table">
            <thead>
              <tr>
                <th style={{ width: 220 }}>Workbench</th>
                <th style={{ width: 200 }}>Current Status</th>
                <th>Scope</th>
                <th className="r" style={{ width: 100 }} />
              </tr>
            </thead>
            <tbody>
              {visibleDestinations.map((dest) => {
                const Icon = dest.icon;
                return (
                  <tr key={dest.id} onClick={() => navigate(dest.id)}>
                    <td>
                      <span
                        className="cell-focal"
                        style={{ display: "inline-flex", alignItems: "center", gap: 8 }}
                      >
                        <Icon size={14} style={{ color: "var(--ink-muted)", flexShrink: 0 }} />
                        <span>{dest.label}</span>
                      </span>
                    </td>
                    <td className="num cell-secondary">{dest.metric}</td>
                    <td className="cell-muted">{dest.detail}</td>
                    <td className="r">
                      <RowActionMenu
                        primary={{
                          label: "Open",
                          onClick: () => navigate(dest.id),
                        }}
                        menuLabel={`Open ${dest.label}`}
                      />
                    </td>
                  </tr>
                );
              })}
            </tbody>
          </table>
        </div>
      </div>
    </>
  );
}
