import { useQuery } from "@tanstack/react-query";
import {
  Activity,
  AlertTriangle,
  Boxes,
  Inbox,
  Plug,
  RefreshCw,
  ShieldAlert,
  Users,
  Wrench,
} from "lucide-react";
import { bomcadApi, formatApiError } from "../../api/client";
import { useQueryErrorToast } from "../../api/useQueryErrorToast";
import {
  DEMO_CM25_GANTT,
  DEMO_MD04_ROWS,
  DEMO_PROPOSALS,
  DEMO_QUALITY_CERTS,
  DEMO_REMNANTS,
} from "../../data/demoWorkspace";
import { useAppState } from "../../state/AppStateContext";
import { DESTINATIONS, type DestinationId } from "../../types/domain";

const VALID_DESTINATION_IDS = new Set<string>(DESTINATIONS.map((d) => d.id));

function asDestinationId(raw: string | undefined): DestinationId | null {
  if (!raw) return null;
  return VALID_DESTINATION_IDS.has(raw) ? (raw as DestinationId) : null;
}

const NON_MFG_PROFILES = new Set(["ag_farm", "local_service", "smb_general"]);

function profileOverviewSubtitle(profile: string): string {
  switch (profile) {
    case "ag_farm":
      return "Review pending approvals, contacts, connected integrations, and farm operational alerts.";
    case "local_service":
      return "Track approvals, customer & crew directories, connected tools, and daily service alerts.";
    case "smb_general":
      return "Manage approvals, customer and vendor records, connected apps, and operational alerts.";
    case "hardware_d2c":
      return "Track approvals, build planning, stock lots, and quality checks across production.";
    case "enterprise_mfg":
      return "Unified multi-plant production planning, shop-floor execution, inventory, quality, and approvals.";
    case "cnc_job_shop":
    default:
      return "Shop-floor status, capacity planning, bar stock remnants, quality holds, and pending approvals.";
  }
}

export function OpsOverviewView() {
  const {
    activeTenant,
    activeTenantObj,
    activeTenantProfile,
    isLiveServerConnected,
    liveAuthenticated,
    navigate,
  } = useAppState();
  const isNonMfg = NON_MFG_PROFILES.has(activeTenantProfile);

  const overviewQuery = useQuery({
    queryKey: ["overview", activeTenant, "operations"],
    queryFn: () => bomcadApi.getOverview(activeTenant, { area: "operations" }),
    enabled: liveAuthenticated,
    retry: false,
  });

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

  return (
    <>
      <div className="view-header">
        <div>
          <h1 className="view-title">Operations Overview</h1>
          <p className="view-subtitle">{profileOverviewSubtitle(activeTenantProfile)}</p>
        </div>
      </div>

      {isNonMfg ? (
        <div className="kpi-grid">
          <div className="kpi-card" onClick={() => navigate("ops.review")}>
            <span className="kpi-label">Approvals Ready</span>
            <span className="kpi-value" style={{ color: "var(--accent)" }}>{readyProposals}</span>
            <span className="kpi-sub">Drafts waiting for review</span>
          </div>
          <div className="kpi-card" onClick={() => navigate("ops.master")}>
            <span className="kpi-label">Contacts &amp; Accounts</span>
            <span className="kpi-value">{companyCount}</span>
            <span className="kpi-sub">Customers, vendors &amp; chart of accounts</span>
          </div>
          <div className="kpi-card" onClick={() => navigate("ops.integrations")}>
            <span className="kpi-label">Integrations</span>
            <span className="kpi-value" style={{ color: "var(--accent)" }}>Ready</span>
            <span className="kpi-sub">AI Agents (MCP), QuickBooks &amp; CSV imports</span>
          </div>
          <div className="kpi-card" onClick={() => navigate("ops.review")}>
            <span className="kpi-label">Alerts</span>
            <span
              className="kpi-value"
              style={{ color: liveAlerts.length > 0 ? "var(--status-orange)" : "var(--status-green)" }}
            >
              {liveAlerts.length}
            </span>
            <span className="kpi-sub">
              {liveAlerts.length === 0 ? "All clear across workspace" : "Items needing attention"}
            </span>
          </div>
        </div>
      ) : (
        <div className="kpi-grid">
          <div className="kpi-card" onClick={() => navigate("ops.review")}>
            <span className="kpi-label">Approvals Ready</span>
            <span className="kpi-value" style={{ color: "var(--accent)" }}>{readyProposals}</span>
            <span className="kpi-sub">1-click Batch Approve ready</span>
          </div>
          <div className="kpi-card" onClick={() => navigate("ops.planning")}>
            <span className="kpi-label">Planning Exceptions</span>
            <span className="kpi-value" style={{ color: "var(--status-orange)" }}>{shortages}</span>
            <span className="kpi-sub">{pmOutages} active machine outages on CM25</span>
          </div>
          <div className="kpi-card" onClick={() => navigate("ops.quality")}>
            <span className="kpi-label">CoC Holds</span>
            <span className="kpi-value" style={{ color: "var(--status-red)" }}>{blockedCoc}</span>
            <span className="kpi-sub">Inspection Required</span>
          </div>
          <div className="kpi-card" onClick={() => navigate("ops.inventory")}>
            <span className="kpi-label">Bar Stock Remnants</span>
            <span className="kpi-value">{remnantCount}</span>
            <span className="kpi-sub">Heat &amp; MTR lot tracked</span>
          </div>
        </div>
      )}

      <div className="grid-2">
        <div className="card">
          <div className="card-header">
            <h2 className="card-title">
              <AlertTriangle size={14} style={{ color: "var(--status-red)" }} />
              <span>{isNonMfg ? "Workspace Alerts" : "Active Blockers & Shop Alerts"}</span>
            </h2>
          </div>
          <div className="card-body" style={{ display: "flex", flexDirection: "column", gap: 10 }}>
            {isLiveServerConnected ? (
              !liveAuthenticated ? (
                <div className="banner banner-info">
                  Sign in and select a workspace to view live operational alerts.
                </div>
              ) : overviewQuery.isLoading ? (
                <div className="banner banner-info">
                  Loading live operations status for {activeTenant}…
                </div>
              ) : overviewErr ? (
                <div
                  className="banner banner-error"
                  style={{ justifyContent: "space-between", alignItems: "center", gap: 10 }}
                >
                  <div>
                    <strong>Failed to load live overview ({overviewErr.title})</strong>
                    <div style={{ fontSize: "var(--text-xs)" }}>{overviewErr.message}</div>
                  </div>
                  <button
                    type="button"
                    className="btn"
                    onClick={() => void overviewQuery.refetch()}
                  >
                    <RefreshCw size={13} />
                    <span>Retry</span>
                  </button>
                </div>
              ) : liveAlerts.length > 0 ? (
                liveAlerts.map((alert, idx) => {
                  const targetDest = asDestinationId(alert.destination);
                  return (
                    <div
                      key={alert.id ?? idx}
                      className={`banner ${alert.severity === "error" || alert.severity === "critical" ? "banner-error" : "banner-warn"}`}
                      style={{ justifyContent: "space-between", alignItems: "center" }}
                    >
                      <div>
                        <strong>{alert.title}</strong>
                        {alert.detail && (
                          <div style={{ fontSize: "var(--text-xs)" }}>{alert.detail}</div>
                        )}
                      </div>
                      {targetDest && (
                        <button type="button" className="btn" onClick={() => navigate(targetDest)}>
                          <span>Open</span>
                        </button>
                      )}
                    </div>
                  );
                })
              ) : !isNonMfg && (blockedCoc > 0 || pmOutages > 0 || shortages > 0) ? (
                <>
                  {blockedCoc > 0 && (
                    <div
                      className="banner banner-error"
                      style={{ justifyContent: "space-between", alignItems: "center" }}
                    >
                      <div>
                        <strong>
                          {blockedCoc} CoC Hold{blockedCoc === 1 ? "" : "s"} — Inspection Required
                        </strong>
                        <div style={{ fontSize: "var(--text-xs)" }}>
                          Physical QA measurements are required before CoC or Cert Packet release.
                        </div>
                      </div>
                      <button type="button" className="btn" onClick={() => navigate("ops.quality")}>
                        <ShieldAlert size={13} />
                        <span>Inspect</span>
                      </button>
                    </div>
                  )}
                  {pmOutages > 0 && (
                    <div
                      className="banner banner-warn"
                      style={{ justifyContent: "space-between", alignItems: "center" }}
                    >
                      <div>
                        <strong>
                          {pmOutages} Active Maintenance Breakdown{pmOutages === 1 ? "" : "s"}
                        </strong>
                        <div style={{ fontSize: "var(--text-xs)" }}>
                          Review impacted work centers and finite-capacity schedule on CM25.
                        </div>
                      </div>
                      <button type="button" className="btn" onClick={() => navigate("ops.planning")}>
                        <Activity size={13} />
                        <span>Open CM25</span>
                      </button>
                    </div>
                  )}
                  {shortages > 0 && (
                    <div
                      className="banner banner-warn"
                      style={{ justifyContent: "space-between", alignItems: "center" }}
                    >
                      <div>
                        <strong>
                          {shortages} Open Planning Exception{shortages === 1 ? "" : "s"}
                        </strong>
                        <div style={{ fontSize: "var(--text-xs)" }}>
                          Review material shortages and reschedule suggestions in Planning.
                        </div>
                      </div>
                      <button type="button" className="btn" onClick={() => navigate("ops.planning")}>
                        <Activity size={13} />
                        <span>Review Exceptions</span>
                      </button>
                    </div>
                  )}
                </>
              ) : (
                <div className="banner banner-ok">
                  {isNonMfg
                    ? `All clear — no active operational alerts in ${activeTenant}.`
                    : `No active CoC holds, planning exceptions, or work-center breakdown blockers in ${activeTenant}.`}
                </div>
              )
            ) : isNonMfg ? (
              <div className="banner banner-ok">
                No operational blockers. Stage drafts in Approvals or connect QuickBooks and AI agents under Integrations.
              </div>
            ) : (
              <>
                <div className="banner banner-error" style={{ justifyContent: "space-between", alignItems: "center" }}>
                  <div>
                    <strong>WO-8824 · CoC Hold — Inspection Required</strong>
                    <div style={{ fontSize: "var(--text-xs)" }}>0 physical QA inspections recorded for PRT-SHF-405.</div>
                  </div>
                  <button type="button" className="btn" onClick={() => navigate("ops.quality")}>
                    <ShieldAlert size={13} />
                    <span>Inspect</span>
                  </button>
                </div>
                <div className="banner banner-warn" style={{ justifyContent: "space-between", alignItems: "center" }}>
                  <div>
                    <strong>WC-HAAS-VF4 · Maintenance Breakdown (PM-BD-404)</strong>
                    <div style={{ fontSize: "var(--text-xs)" }}>Spindle drawbar down 5.5 hrs; WO-8829 auto-shifted on CM25.</div>
                  </div>
                  <button type="button" className="btn" onClick={() => navigate("ops.planning")}>
                    <Activity size={13} />
                    <span>Open CM25</span>
                  </button>
                </div>
              </>
            )}
          </div>
        </div>

        <div className="card">
          <div className="card-header">
            <h2 className="card-title">Quick Destinations</h2>
          </div>
          {isNonMfg ? (
            <div className="card-body" style={{ display: "grid", gridTemplateColumns: "1fr 1fr", gap: 8 }}>
              <button type="button" className="btn" onClick={() => navigate("ops.review")}>
                <Inbox size={14} />
                <span>Approvals</span>
              </button>
              <button type="button" className="btn" onClick={() => navigate("ops.master")}>
                <Users size={14} />
                <span>Contacts &amp; Accounts</span>
              </button>
              <button type="button" className="btn" onClick={() => navigate("ops.integrations")}>
                <Plug size={14} />
                <span>Integrations</span>
              </button>
              <button type="button" className="btn" onClick={() => navigate("books.overview")}>
                <Activity size={14} />
                <span>Books Overview</span>
              </button>
            </div>
          ) : (
            <div className="card-body" style={{ display: "grid", gridTemplateColumns: "1fr 1fr", gap: 8 }}>
              <button type="button" className="btn" onClick={() => navigate("ops.review")}>
                <Inbox size={14} />
                <span>Approvals</span>
              </button>
              <button type="button" className="btn" onClick={() => navigate("ops.planning")}>
                <Activity size={14} />
                <span>Planning &amp; CM25</span>
              </button>
              <button type="button" className="btn" onClick={() => navigate("ops.inventory")}>
                <Boxes size={14} />
                <span>Remnants &amp; Stock</span>
              </button>
              <button type="button" className="btn" onClick={() => navigate("ops.mes")}>
                <Wrench size={14} />
                <span>Shop Floor MES</span>
              </button>
            </div>
          )}
        </div>
      </div>
    </>
  );
}
