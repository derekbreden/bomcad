import { useQuery } from "@tanstack/react-query";
import {
  Activity,
  AlertTriangle,
  Boxes,
  CheckCircle2,
  ClipboardList,
  GitCompare,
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
import { emitNavHints } from "../../lib/navHints";
import { useAppState, useCapabilities } from "../../state/AppStateContext";
import { DESTINATIONS, type DestinationId, type EcoRecordDto } from "../../types/domain";

const VALID_DESTINATION_IDS = new Set<string>(DESTINATIONS.map((d) => d.id));

function asDestinationId(raw: string | undefined): DestinationId | null {
  if (!raw) return null;
  return VALID_DESTINATION_IDS.has(raw) ? (raw as DestinationId) : null;
}

const NON_MFG_PROFILES = new Set(["ag_farm", "local_service", "smb_general"]);

function stripSapTcodes(text: string): string {
  return text
    .replace(
      /\s*\((?:MD04|MD07|CM25|COHV|CO01|CO02|CO27|ME51N|ME21N|VA01|MM01|MM02|CS02|CA02|MIGO|MMSTA|EKBE|EORD|AENR|DATUV|541\/543)(?:\s*\/\s*(?:MD04|MD07|CM25|COHV|CO01|CO02|CO27|ME51N|ME21N|VA01|MM01|MM02|CS02|CA02|MIGO|MMSTA|EKBE|EORD|AENR|DATUV|541\/543))*\)/gi,
      "",
    )
    .replace(/\b(?:MD07|MD04)\b/g, "Planning")
    .replace(/\bCM25\b/g, "Capacity Schedule")
    .replace(/\bCOHV\b/g, "Work Orders")
    .replace(/\bME51N\b/g, "Purchase Requisition")
    .replace(/\bVA01\b/g, "Sales Order")
    .replace(/\bEKBE\b/g, "Procurement History")
    .replace(/\bEORD\b/g, "Source List")
    .replace(/\bMMSTA\b/g, "Material Status")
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
  onAction?: () => void;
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
  const canSeeEcoReviewPill = !isNonMfg;
  const openPurchasingWorkbench = () => {
    emitNavHints({ "bomcad.inventory.tab": "purchasing" });
    navigate("ops.inventory");
  };
  const openEscalationsHub = () => {
    try {
      sessionStorage.removeItem("bomcad.sales.escalationDept");
    } catch {
      // Ignore restricted storage contexts.
    }
    emitNavHints({ "bomcad.sales.tab": "escalations" });
    navigate("ops.sales");
  };
  const openEcoWorkbench = (ecoId?: string) => {
    if (ecoId) {
      emitNavHints({ "bomcad.eco.tab": "queue", "bomcad.eco.focusEcoId": ecoId });
    } else {
      emitNavHints({ "bomcad.eco.tab": "queue" });
    }
    navigate("eng.eco");
  };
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

  const ecosInReview: EcoRecordDto[] = (() => {
    if (!isLiveServerConnected || !canSeeEcoReviewPill) return [];
    const list = Array.isArray(openEcosQuery.data?.ecos) ? openEcosQuery.data.ecos : [];
    return list.filter((eco) => {
      const st = String(eco.status ?? "").trim().toLowerCase();
      return st === "in_review" || st === "pending_review" || st === "pending_approval";
    });
  })();
  const ecosInReviewCount = ecosInReview.length;
  const overdueEcoCount = ecosInReview.filter((eco) => eco.is_overdue === true).length;

  const escalationsQuery = useQuery({
    queryKey: ["hub-escalations-summary", activeTenant, activeCompany],
    queryFn: () =>
      bomcadApi.listHubEscalations(activeTenant, {
        company: activeCompany,
        include_closed: false,
      }),
    enabled: Boolean(liveAuthenticated && activeTenant && !isNonMfg),
    staleTime: 20_000,
    retry: false,
  });

  const openEscalationsCount = (() => {
    if (!isLiveServerConnected || isNonMfg) return 0;
    const raw = escalationsQuery.data as Record<string, unknown> | undefined;
    const list =
      raw && Array.isArray(raw.escalations) ? (raw.escalations as Array<Record<string, unknown>>) : [];
    return list.filter((item) => {
      const status = String(item.status ?? "open").toLowerCase();
      return status !== "resolved" && status !== "closed";
    }).length;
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

  // Read nested overview counts first, falling back to flat response fields.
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

  const masterCounts =
    live && typeof live.master_counts === "object" && live.master_counts !== null
      ? (live.master_counts as Record<string, unknown>)
      : {};
  const openPoCount = Number(masterCounts.purchase_order ?? 0);
  const openPrCount = Number(masterCounts.purchase_requisition ?? 0);
  const purchasingRecordCount = openPoCount + openPrCount;

  // Order exceptions with critical holds first, followed by warnings.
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
    if (ecosInReviewCount > 0) {
      const previewEcos = ecosInReview
        .slice(0, 2)
        .map((eco) => {
          const stage =
            typeof eco.active_stage_name === "string" && eco.active_stage_name.trim()
              ? ` · ${eco.active_stage_name.trim()}`
              : "";
          return `${eco.eco_id} (${eco.part_id}${stage})`;
        })
        .join(", ");
      const extraSuffix = ecosInReviewCount > 2 ? ` +${ecosInReviewCount - 2} more` : "";
      attentionRows.push({
        id: "eco-ccb-signoffs",
        severity: overdueEcoCount > 0 ? "err" : "warn",
        severityLabel: overdueEcoCount > 0 ? "Overdue CCB" : "CCB Sign-Off",
        area: "Engineering",
        title: `${ecosInReviewCount} ECO${ecosInReviewCount === 1 ? "" : "s"} awaiting CCB sign-off`,
        detail: `${previewEcos}${extraSuffix}`,
        destination: "eng.eco",
        actionLabel: "Review & Sign Off",
        onAction: () => openEcoWorkbench(ecosInReviewCount === 1 ? ecosInReview[0].eco_id : undefined),
      });
    }
    if (openEscalationsCount > 0) {
      attentionRows.push({
        id: "hub-escalations",
        severity: "warn",
        severityLabel: "Escalation",
        area: "Escalations",
        title: `${openEscalationsCount} open cross-department escalation${openEscalationsCount === 1 ? "" : "s"}`,
        detail: "Review open engineering, planning, quality, and purchasing handoffs in the Escalations Hub.",
        destination: "ops.sales",
        actionLabel: "Open Hub",
        onAction: openEscalationsHub,
      });
    }
    if (readyProposals > 0) {
      attentionRows.push({
        id: "pending-approvals",
        severity: "warn",
        severityLabel: "Pending review",
        area: "Approvals",
        title: `${readyProposals} staged proposal${readyProposals === 1 ? "" : "s"} awaiting sign-off`,
        detail: caps.is_agent
          ? "Human reviewer sign-off required before posting."
          : "Review changes and approve or apply staged proposals.",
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
        title: `${readyProposals} staged proposals ready in Approvals`,
        detail: "Staged proposals awaiting review and sign-off.",
        destination: "ops.review",
        actionLabel: "Review",
      },
    );
  }

  attentionRows.sort((a, b) => {
    const rank = { err: 0, warn: 1, ok: 2 };
    return rank[a.severity] - rank[b.severity];
  });

  const opsRecordCount =
    Number(masterCounts.item ?? 0) +
    Number(masterCounts.bom ?? 0) +
    Number(masterCounts.work_order ?? 0) +
    Number(masterCounts.sales_order ?? 0) +
    Number(masterCounts.quote_estimate ?? 0) +
    openPoCount +
    openPrCount +
    Number(masterCounts.planned_order ?? 0);

  const isBlankMfgWorkspace =
    isLiveServerConnected &&
    liveAuthenticated &&
    !overviewQuery.isLoading &&
    !overviewErr &&
    !isNonMfg &&
    attentionRows.length === 0 &&
    opsRecordCount === 0 &&
    remnantCount === 0 &&
    ecosInReviewCount === 0 &&
    openEscalationsCount === 0;

  const destinations: Array<{
    key: string;
    id: DestinationId;
    label: string;
    metric: string;
    detail: string;
    icon: typeof Inbox;
    visible: boolean;
    onOpen?: () => void;
    testId?: string;
  }> = isNonMfg
    ? [
        {
          key: "ops.review",
          id: "ops.review",
          label: "Approvals",
          metric: `${readyProposals} pending`,
          detail: "Staged drafts waiting for human review",
          icon: Inbox,
          visible: true,
        },
        {
          key: "ops.master",
          id: "ops.master",
          label: "Contacts & Accounts",
          metric: `${companyCount} compan${companyCount === 1 ? "y" : "ies"}`,
          detail: "Customers, vendors, and master records",
          icon: Users,
          visible: true,
        },
        {
          key: "ops.integrations",
          id: "ops.integrations",
          label: "Integrations",
          metric: "Ready",
          detail: "QuickBooks, CSV imports, and connected tools",
          icon: Plug,
          visible: caps.is_admin || caps.can_manage_agents || caps.can_manage_finance_master || caps.can_read_all,
        },
        {
          key: "books.overview",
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
          key: "ops.sales",
          id: "ops.sales",
          label: "Sales & Orders",
          metric: "Orders & Quotes",
          detail: "Customer orders, readiness blockers, quotes, and availability",
          icon: ShoppingCart,
          visible: true,
        },
        {
          key: "ops.planning",
          id: "ops.planning",
          label: "Planning & MRP",
          metric: isBlankMfgWorkspace
            ? "Ready"
            : `${shortages} exceptions · ${pmOutages} outages`,
          detail: "Supply and demand pegging, planning exceptions, and work center capacity",
          icon: Activity,
          visible: true,
        },
        {
          key: "ops.mes",
          id: "ops.mes",
          label: "Work Orders & Shop",
          metric: "Production Queue",
          detail: "Production control, work center clocking, and job costing",
          icon: Wrench,
          visible: true,
        },
        {
          key: "ops.inventory",
          id: "ops.inventory",
          label: "Parts & Inventory",
          metric: isBlankMfgWorkspace ? "No stock yet" : `${remnantCount} bar remnants`,
          detail: "On-hand stock, quarantine holds, plant transfers, lot traceability, and bar remnants",
          icon: Boxes,
          visible: true,
        },
        {
          key: "ops.purchasing",
          id: "ops.inventory",
          label: "Purchasing & Requisitions",
          metric: isBlankMfgWorkspace
            ? "Ready"
            : `${openPoCount} PO${openPoCount === 1 ? "" : "s"} · ${openPrCount} PR${openPrCount === 1 ? "" : "s"}`,
          detail: "Purchase orders, buyer queue, non-stock requisitions, and receiving",
          icon: ClipboardList,
          visible: true,
          onOpen: openPurchasingWorkbench,
          testId: "ops-workbench-purchasing",
        },
        {
          key: "ops.escalations",
          id: "ops.sales",
          label: "Cross-Department Escalations",
          metric:
            openEscalationsCount > 0
              ? `${openEscalationsCount} open`
              : "All clear",
          detail: "Shared escalations across operations, engineering, purchasing, and quality",
          icon: AlertTriangle,
          visible: true,
          onOpen: openEscalationsHub,
          testId: "ops-workbench-escalations",
        },
        {
          key: "eng.eco",
          id: "eng.eco",
          label: "ECO Change Control (CCB)",
          metric:
            ecosInReviewCount > 0
              ? `${ecosInReviewCount} awaiting sign-off`
              : "All clear",
          detail: "Engineering change orders, CCB stage sign-offs, and revision cutovers",
          icon: GitCompare,
          visible: true,
          onOpen: () => openEcoWorkbench(),
          testId: "ops-workbench-eco",
        },
        {
          key: "ops.review",
          id: "ops.review",
          label: "Approvals",
          metric: isBlankMfgWorkspace
            ? "None pending"
            : `${readyProposals} ready${ecosInReviewCount > 0 ? ` · ${ecosInReviewCount} ECO` : ""}`,
          detail: "Staged proposals and ECO CCB sign-offs awaiting review",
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
          {!isBlankMfgWorkspace && (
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
          )}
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
              title="Engineering changes awaiting review"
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
                if (!isNonMfg) void escalationsQuery.refetch();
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

      {/* Quick-action KPI cards for manufacturing operations */}
      {!isBlankMfgWorkspace && !isNonMfg && (
        <div className="kpi-grid" data-testid="ops-overview-quick-kpis">
          <div
            className="kpi-card"
            data-testid="ops-kpi-eco-ccb"
            onClick={() => openEcoWorkbench(ecosInReviewCount === 1 ? ecosInReview[0].eco_id : undefined)}
            style={{ cursor: "pointer" }}
          >
            <span className="kpi-label">ECO CCB Sign-Offs</span>
            <span
              className="kpi-value mono num"
              style={{
                color:
                  overdueEcoCount > 0
                    ? "var(--status-red)"
                    : ecosInReviewCount > 0
                      ? "var(--status-amber, var(--warn-ink))"
                      : "var(--status-green)",
              }}
            >
              {ecosInReviewCount}
            </span>
            <span className="kpi-sub">
              {ecosInReviewCount > 0
                ? overdueEcoCount > 0
                  ? `${overdueEcoCount} overdue · Open ECO Queue`
                  : "Awaiting CCB review · Open ECOs"
                : "No ECOs waiting for sign-off"}
            </span>
          </div>
          <div
            className="kpi-card"
            data-testid="ops-kpi-purchasing"
            onClick={openPurchasingWorkbench}
            style={{ cursor: "pointer" }}
          >
            <span className="kpi-label">Purchasing &amp; Requisitions</span>
            <span className="kpi-value mono num" style={{ color: "var(--accent)" }}>
              {purchasingRecordCount}
            </span>
            <span className="kpi-sub">
              {openPoCount} PO{openPoCount === 1 ? "" : "s"} · {openPrCount} requisition{openPrCount === 1 ? "" : "s"} · Open Purchasing
            </span>
          </div>
          <div
            className="kpi-card"
            data-testid="ops-kpi-escalations"
            onClick={openEscalationsHub}
            style={{ cursor: "pointer" }}
          >
            <span className="kpi-label">Open Escalations</span>
            <span
              className="kpi-value mono num"
              style={{
                color:
                  openEscalationsCount > 0
                    ? "var(--status-amber, var(--warn-ink))"
                    : "var(--status-green)",
              }}
            >
              {openEscalationsCount}
            </span>
            <span className="kpi-sub">
              {openEscalationsCount > 0
                ? "Cross-department handoffs · Open Hub"
                : "No open escalations · View Hub"}
            </span>
          </div>
          <div
            className="kpi-card"
            data-testid="ops-kpi-approvals"
            onClick={() => navigate("ops.review")}
            style={{ cursor: "pointer" }}
          >
            <span className="kpi-label">Pending Approvals</span>
            <span
              className="kpi-value mono num"
              style={{
                color:
                  readyProposals > 0
                    ? "var(--status-amber, var(--warn-ink))"
                    : "var(--status-green)",
              }}
            >
              {readyProposals}
            </span>
            <span className="kpi-sub">
              {readyProposals > 0 ? "Staged drafts ready to review" : "Review Approvals & CCB"}
            </span>
          </div>
        </div>
      )}

      {/* Blank-slate setup guide or exception-first attention queue */}
      {isBlankMfgWorkspace ? (
        <div className="card" data-testid="ops-overview-empty">
          <div className="card-header">
            <div style={{ display: "flex", alignItems: "center", gap: 10 }}>
              <svg
                width="18"
                height="18"
                viewBox="0 0 20 20"
                aria-hidden="true"
                style={{ flexShrink: 0 }}
              >
                <circle
                  cx="10"
                  cy="10"
                  r="8"
                  fill="none"
                  stroke="var(--line-control)"
                  strokeWidth="2"
                  strokeDasharray="3 3"
                />
              </svg>
              <h2 className="card-title">Setup guide</h2>
            </div>
            <span style={{ fontSize: 12, color: "var(--ink-muted)" }}>
              {workspaceName} is ready · 0 of 3 complete
            </span>
          </div>

          <div style={{ display: "flex", flexDirection: "column" }}>
            <div
              style={{
                display: "flex",
                alignItems: "center",
                justifyContent: "space-between",
                gap: 16,
                padding: "14px var(--card-pad)",
                borderBottom: "1px solid var(--line-subtle)",
                flexWrap: "wrap",
              }}
            >
              <div style={{ display: "flex", alignItems: "flex-start", gap: 12, minWidth: 0, flex: 1 }}>
                <span
                  className="num"
                  style={{
                    width: 22,
                    height: 22,
                    borderRadius: "50%",
                    background: "var(--accent-tint)",
                    border: "1px solid var(--accent-border)",
                    color: "var(--accent-ink)",
                    fontSize: 11.5,
                    fontWeight: 600,
                    display: "grid",
                    placeItems: "center",
                    flexShrink: 0,
                    marginTop: 1,
                  }}
                >
                  1
                </span>
                <div style={{ minWidth: 0 }}>
                  <div style={{ fontWeight: 560, color: "var(--ink-primary)" }}>
                    Add your parts, BOMs, and opening stock
                  </div>
                  <div style={{ fontSize: 12.5, color: "var(--ink-muted)", marginTop: 2 }}>
                    Define parts and work centers in Master Data, or receive opening inventory onto the shelf.
                  </div>
                </div>
              </div>
              <div style={{ display: "flex", alignItems: "center", gap: 8, flexWrap: "wrap" }}>
                <button
                  type="button"
                  className="btn btn-primary"
                  data-testid="ops-setup-parts-btn"
                  onClick={() => navigate("ops.master")}
                >
                  Add parts &amp; BOMs
                </button>
                <button
                  type="button"
                  className="btn"
                  data-testid="ops-setup-stock-btn"
                  onClick={() => navigate("ops.inventory")}
                >
                  Receive opening stock
                </button>
              </div>
            </div>

            <div
              style={{
                display: "flex",
                alignItems: "center",
                justifyContent: "space-between",
                gap: 16,
                padding: "14px var(--card-pad)",
                borderBottom: "1px solid var(--line-subtle)",
                flexWrap: "wrap",
              }}
            >
              <div style={{ display: "flex", alignItems: "flex-start", gap: 12, minWidth: 0, flex: 1 }}>
                <span
                  className="num"
                  style={{
                    width: 22,
                    height: 22,
                    borderRadius: "50%",
                    border: "1px solid var(--line-control)",
                    color: "var(--ink-secondary)",
                    fontSize: 11.5,
                    fontWeight: 600,
                    display: "grid",
                    placeItems: "center",
                    flexShrink: 0,
                    marginTop: 1,
                  }}
                >
                  2
                </span>
                <div style={{ minWidth: 0 }}>
                  <div style={{ fontWeight: 560, color: "var(--ink-primary)" }}>
                    Create your first quote or sales order
                  </div>
                  <div style={{ fontSize: 12.5, color: "var(--ink-muted)", marginTop: 2 }}>
                    Quote a customer job, confirm an order, and check part availability before committing a ship date.
                  </div>
                </div>
              </div>
              <button
                type="button"
                className="btn"
                data-testid="ops-setup-sales-btn"
                onClick={() => navigate("ops.sales")}
              >
                Open Sales &amp; Orders
              </button>
            </div>

            <div
              style={{
                display: "flex",
                alignItems: "center",
                justifyContent: "space-between",
                gap: 16,
                padding: "14px var(--card-pad)",
                flexWrap: "wrap",
              }}
            >
              <div style={{ display: "flex", alignItems: "flex-start", gap: 12, minWidth: 0, flex: 1 }}>
                <span
                  className="num"
                  style={{
                    width: 22,
                    height: 22,
                    borderRadius: "50%",
                    border: "1px solid var(--line-control)",
                    color: "var(--ink-secondary)",
                    fontSize: 11.5,
                    fontWeight: 600,
                    display: "grid",
                    placeItems: "center",
                    flexShrink: 0,
                    marginTop: 1,
                  }}
                >
                  3
                </span>
                <div style={{ minWidth: 0 }}>
                  <div style={{ fontWeight: 560, color: "var(--ink-primary)" }}>
                    Release a work order to the shop floor
                  </div>
                  <div style={{ fontSize: 12.5, color: "var(--ink-muted)", marginTop: 2 }}>
                    Kit components from stock, clock setup and run time, and track actual job costs as parts ship.
                  </div>
                </div>
              </div>
              <button
                type="button"
                className="btn"
                data-testid="ops-setup-mes-btn"
                onClick={() => navigate("ops.mes")}
              >
                Open Work Orders
              </button>
            </div>
          </div>
        </div>
      ) : (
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
              Sign in and select a workspace to view your operations status.
            </div>
          ) : isLiveServerConnected && overviewQuery.isLoading ? (
            <div className="card-body cell-muted">
              Loading operations status for {workspaceName}…
            </div>
          ) : overviewErr ? (
            <div className="card-body">
              <div className="issue-row">
                <div className="issue-head">
                  <span>Failed to load operations overview ({overviewErr.title})</span>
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
                        if (row.onAction) row.onAction();
                        else if (row.destination) navigate(row.destination);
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
                      <td className="r" onClick={(e) => e.stopPropagation()}>
                        {(row.onAction || row.destination) && (
                          <RowActionMenu
                            primary={{
                              label: row.actionLabel,
                              onClick: () => {
                                if (row.onAction) row.onAction();
                                else if (row.destination) navigate(row.destination);
                              },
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
      )}

      {/* Operations workbenches */}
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
                const handleOpen = () => {
                  if (dest.onOpen) dest.onOpen();
                  else navigate(dest.id);
                };
                return (
                  <tr key={dest.key} data-testid={dest.testId} onClick={handleOpen}>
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
                    <td className="r" onClick={(e) => e.stopPropagation()}>
                      <RowActionMenu
                        primary={{
                          label: "Open",
                          onClick: handleOpen,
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
