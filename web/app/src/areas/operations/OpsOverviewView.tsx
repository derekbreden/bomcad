import { useQuery } from "@tanstack/react-query";
import { Activity, AlertTriangle, Boxes, Inbox, ShieldAlert, Wrench } from "lucide-react";
import { bomcadApi } from "../../api/client";
import {
  DEMO_CM25_GANTT,
  DEMO_MD04_ROWS,
  DEMO_PROPOSALS,
  DEMO_QUALITY_CERTS,
  DEMO_REMNANTS,
} from "../../data/demoWorkspace";
import { useAppState } from "../../state/AppStateContext";

export function OpsOverviewView() {
  const { activeTenant, isLiveServerConnected, navigate } = useAppState();

  const overviewQuery = useQuery({
    queryKey: ["overview", activeTenant, "operations"],
    queryFn: () => bomcadApi.getOverview(activeTenant, { area: "operations" }),
    enabled: isLiveServerConnected,
    retry: false,
  });

  const live = overviewQuery.data;

  const readyProposals = isLiveServerConnected
    ? Number(live?.verified_proposals ?? live?.pending_proposals ?? 0)
    : DEMO_PROPOSALS.filter((p) => p.status === "verified").length;
  const blockedCoc = isLiveServerConnected
    ? Number(live?.coc_blocked_count ?? 0)
    : DEMO_QUALITY_CERTS.filter((c) => c.cocStatus === "COC_EVIDENCE_MISSING").length;
  const shortages = isLiveServerConnected
    ? Number(live?.md07_exceptions ?? live?.shortages ?? 0)
    : DEMO_MD04_ROWS.filter((r) => r.exception !== null).length;
  const pmOutages = isLiveServerConnected
    ? Number(live?.pm_outages ?? 0)
    : DEMO_CM25_GANTT.flatMap((w) => w.bars).filter((b) => b.kind === "pm-outage").length;
  const remnantCount = isLiveServerConnected
    ? Number(live?.remnant_count ?? 0)
    : DEMO_REMNANTS.length;

  const liveAlerts = Array.isArray(live?.alerts) ? live.alerts : null;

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
            {isLiveServerConnected && liveAlerts ? (
              liveAlerts.length === 0 ? (
                <div className="banner banner-ok">
                  No active CoC holds or work-center breakdown blockers in {activeTenant}.
                </div>
              ) : (
                liveAlerts.map((alert, idx) => (
                  <div
                    key={alert.id ?? idx}
                    className={`banner ${alert.severity === "error" || alert.severity === "critical" ? "banner-error" : "banner-warn"}`}
                    style={{ justifyContent: "space-between", alignItems: "center" }}
                  >
                    <div>
                      <strong>{alert.title}</strong>
                      {alert.detail && <div style={{ fontSize: "var(--text-xs)" }}>{alert.detail}</div>}
                    </div>
                  </div>
                ))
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
