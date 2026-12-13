import { useQuery } from "@tanstack/react-query";
import { Activity, AlertTriangle, Boxes, Inbox, RefreshCw, ShieldAlert, Wrench } from "lucide-react";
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

export function OpsOverviewView() {
  const { activeTenant, isLiveServerConnected, navigate } = useAppState();

  const overviewQuery = useQuery({
    queryKey: ["overview", activeTenant, "operations"],
    queryFn: () => bomcadApi.getOverview(activeTenant, { area: "operations" }),
    enabled: isLiveServerConnected,
    retry: false,
  });

  useQueryErrorToast("Operations overview", overviewQuery.error, isLiveServerConnected);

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

  return (
    <>
      <div className="view-header">
        <div>
          <h1 className="view-title">Operations Overview</h1>
          <p className="view-subtitle">
            Unified shop-floor, planning, inventory, quality, and ProposalBus control plane.
          </p>
        </div>
      </div>

      <div className="kpi-grid">
        <div className="kpi-card" onClick={() => navigate("ops.review")}>
          <span className="kpi-label">Pending Review Ready</span>
          <span className="kpi-value" style={{ color: "var(--accent)" }}>{readyProposals}</span>
          <span className="kpi-sub">1-click Batch Approve ready</span>
        </div>
        <div className="kpi-card" onClick={() => navigate("ops.planning")}>
          <span className="kpi-label">MD07 Exceptions</span>
          <span className="kpi-value" style={{ color: "var(--status-orange)" }}>{shortages}</span>
          <span className="kpi-sub">{pmOutages} active PM outages on CM25</span>
        </div>
        <div className="kpi-card" onClick={() => navigate("ops.quality")}>
          <span className="kpi-label">Fail-Closed CoC Holds</span>
          <span className="kpi-value" style={{ color: "var(--status-red)" }}>{blockedCoc}</span>
          <span className="kpi-sub mono">COC_EVIDENCE_MISSING</span>
        </div>
        <div className="kpi-card" onClick={() => navigate("ops.inventory")}>
          <span className="kpi-label">6-dp Bar Remnants</span>
          <span className="kpi-value">{remnantCount}</span>
          <span className="kpi-sub">Heat/MTR lot tracked</span>
        </div>
      </div>

      <div className="grid-2">
        <div className="card">
          <div className="card-header">
            <h2 className="card-title">
              <AlertTriangle size={14} style={{ color: "var(--status-red)" }} />
              <span>Active Blockers & Shop Alerts</span>
            </h2>
          </div>
          <div className="card-body" style={{ display: "flex", flexDirection: "column", gap: 10 }}>
            {isLiveServerConnected ? (
              overviewQuery.isLoading ? (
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
              ) : blockedCoc > 0 || pmOutages > 0 || shortages > 0 ? (
                <>
                  {blockedCoc > 0 && (
                    <div
                      className="banner banner-error"
                      style={{ justifyContent: "space-between", alignItems: "center" }}
                    >
                      <div>
                        <strong>
                          {blockedCoc} Fail-Closed CoC Hold{blockedCoc === 1 ? "" : "s"} (COC_EVIDENCE_MISSING)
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
                          {shortages} Open MD07 Planning Exception{shortages === 1 ? "" : "s"}
                        </strong>
                        <div style={{ fontSize: "var(--text-xs)" }}>
                          Review material shortages and reschedule suggestions in MD07.
                        </div>
                      </div>
                      <button type="button" className="btn" onClick={() => navigate("ops.planning")}>
                        <Activity size={13} />
                        <span>Review MD07</span>
                      </button>
                    </div>
                  )}
                </>
              ) : (
                <div className="banner banner-ok">
                  No active CoC holds, planning exceptions, or work-center breakdown blockers in{" "}
                  {activeTenant}.
                </div>
              )
            ) : (
              <>
                <div className="banner banner-error" style={{ justifyContent: "space-between", alignItems: "center" }}>
                  <div>
                    <strong>WO-8824 · CoC Blocked (COC_EVIDENCE_MISSING)</strong>
                    <div style={{ fontSize: "var(--text-xs)" }}>0 physical QA inspections recorded for PRT-SHF-405.</div>
                  </div>
                  <button type="button" className="btn" onClick={() => navigate("ops.quality")}>
                    <ShieldAlert size={13} />
                    <span>Inspect</span>
                  </button>
                </div>
                <div className="banner banner-warn" style={{ justifyContent: "space-between", alignItems: "center" }}>
                  <div>
                    <strong>WC-HAAS-VF4 · Persistent PM Breakdown (PM-BD-404)</strong>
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
            <h2 className="card-title">Quick Operations Destinations</h2>
          </div>
          <div className="card-body" style={{ display: "grid", gridTemplateColumns: "1fr 1fr", gap: 8 }}>
            <button type="button" className="btn" onClick={() => navigate("ops.review")}>
              <Inbox size={14} />
              <span>Pending Review</span>
            </button>
            <button type="button" className="btn" onClick={() => navigate("ops.planning")}>
              <Activity size={14} />
              <span>MD04 / CM25</span>
            </button>
            <button type="button" className="btn" onClick={() => navigate("ops.inventory")}>
              <Boxes size={14} />
              <span>Remnants & Stock</span>
            </button>
            <button type="button" className="btn" onClick={() => navigate("ops.mes")}>
              <Wrench size={14} />
              <span>Shop Floor MES</span>
            </button>
          </div>
        </div>
      </div>
    </>
  );
}
