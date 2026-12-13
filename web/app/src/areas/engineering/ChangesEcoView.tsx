import { useState } from "react";
import { GitCompare, Play } from "lucide-react";
import { bomcadApi } from "../../api/client";
import { formatMoney } from "../../lib/format";
import { useAppState } from "../../state/AppStateContext";

export function ChangesEcoView() {
  const { activeTenant, isLiveServerConnected, inspect, pushToast, reportApiError } = useAppState();
  const [wipePct, setWipePct] = useState(52);
  const [running, setRunning] = useState(false);

  const blastRadius = {
    ecoId: "ECO-2026-09",
    partId: "PRT-SHF-405",
    fromRev: "D",
    toRev: "E",
    processKind: "Subtractive (CNC Turning)",
    reworkableWipQty: 4,
    scrappedWipQty: 0,
    reworkCostEst: "475.00",
    openPoExposed: 1,
    materialAddedMm3: 0,
    materialRemovedMm3: 184.2,
    disposition: "REWORK IN PLACE — Material removed only (+0.08 mm shoulder relief); existing WIP salvable.",
  };

  const handleComputeEco = async () => {
    setRunning(true);
    try {
      await bomcadApi.cadCompareEco(activeTenant, {
        eco_id: blastRadius.ecoId,
        part_id: blastRadius.partId,
        from_rev: blastRadius.fromRev,
        to_rev: blastRadius.toRev,
        process: "subtractive",
      });
      pushToast({ tone: "ok", title: "Live ECO blast-radius computed from /cad/compare-eco" });
    } catch (err) {
      if (isLiveServerConnected) {
        reportApiError("ECO blast-radius analysis", err);
        return;
      }
      pushToast({
        tone: "info",
        title: "Subtractive ECO blast-radius preview loaded",
        detail: "4 WIP shafts reworkable ($475.00), 0 scrapped.",
      });
    } finally {
      setRunning(false);
    }
    inspect({
      id: blastRadius.ecoId,
      kind: "Engineering Change Order",
      area: "engineering",
      title: `${blastRadius.partId} Rev ${blastRadius.fromRev} → ${blastRadius.toRev}`,
      status: { label: "Reworkable WIP", tone: "green" },
      deepLink: `bomcad://${activeTenant}/engineering/eco/${blastRadius.ecoId}`,
      sections: [
        {
          title: "3D Compare & Subtractive Delta",
          items: [
            { label: "Process Kind", value: blastRadius.processKind },
            { label: "Added Volume", value: `${blastRadius.materialAddedMm3.toFixed(1)} mm³`, mono: true },
            { label: "Removed Volume", value: `${blastRadius.materialRemovedMm3.toFixed(1)} mm³`, mono: true },
            { label: "WIP Reworkable", value: `${blastRadius.reworkableWipQty} EA`, mono: true, tone: "green" },
            { label: "WIP Scrapped", value: `${blastRadius.scrappedWipQty} EA`, mono: true },
            { label: "Est. Rework Cost", value: formatMoney(blastRadius.reworkCostEst), mono: true },
          ],
        },
      ],
    });
  };

  return (
    <>
      <div className="view-header">
        <div>
          <h1 className="view-title">Changes & Subtractive ECO Blast-Radius</h1>
          <p className="view-subtitle">
            Compare CAD revisions with visual wipe (added blue, removed orange) and calculate live WIP rework vs scrap.
          </p>
        </div>
        <div className="view-actions">
          <button type="button" className="btn btn-primary" onClick={handleComputeEco} disabled={running}>
            <Play size={13} />
            <span>{running ? "Computing…" : "Compute ECO Blast-Radius"}</span>
          </button>
        </div>
      </div>

      {/* Visual Revision Wipe Stage */}
      <div className="card">
        <div className="card-header">
          <h2 className="card-title">
            <GitCompare size={14} />
            <span>3D Revision Compare · PRT-SHF-405 Rev D vs Rev E</span>
          </h2>
          <div style={{ display: "flex", gap: 8, alignItems: "center" }}>
            <span className="badge badge-blue">Added: 0.0 mm³</span>
            <span className="badge badge-orange">Removed: 184.2 mm³</span>
          </div>
        </div>
        <div className="card-body">
          <div className="studio-stage" style={{ minHeight: 220, justifyContent: "center", alignItems: "center" }}>
            <svg viewBox="0 0 640 200" style={{ width: "100%", height: 200 }}>
              {/* Rev D (Left of Wipe) */}
              <defs>
                <clipPath id="rev-d-clip">
                  <rect x="0" y="0" width={6.4 * wipePct} height="200" />
                </clipPath>
                <clipPath id="rev-e-clip">
                  <rect x={6.4 * wipePct} y="0" width={640 - 6.4 * wipePct} height="200" />
                </clipPath>
              </defs>

              <g clipPath="url(#rev-d-clip)">
                <rect x="110" y="65" width="420" height="70" rx="6" fill="#3589AF" fillOpacity="0.82" stroke="#141B21" />
                <rect x="260" y="48" width="120" height="104" rx="4" fill="#FB7C45" fillOpacity="0.85" stroke="#141B21" />
                <text x="126" y="42" fontSize="11" fontFamily="var(--font-mono)" fill="var(--text-secondary)">
                  REV D (EARLIER — -0.04 mm INTERFERENCE)
                </text>
              </g>

              <g clipPath="url(#rev-e-clip)">
                <rect x="110" y="65" width="420" height="70" rx="6" fill="#007A76" fillOpacity="0.82" stroke="#141B21" />
                <rect x="264" y="54" width="112" height="92" rx="4" fill="#38BDF8" fillOpacity="0.35" stroke="#007A76" strokeDasharray="4 3" />
                <text x="396" y="42" fontSize="11" fontFamily="var(--font-mono)" fill="var(--accent)">
                  REV E (+0.08 mm RELIEF · CLEAR)
                </text>
              </g>

              <line x1={6.4 * wipePct} y1="10" x2={6.4 * wipePct} y2="190" stroke="#FFB224" strokeWidth="2.5" />
            </svg>
          </div>
          <div style={{ display: "flex", alignItems: "center", gap: 12, marginTop: 10 }}>
            <span className="mono" style={{ fontSize: "var(--text-xs)" }}>Rev D</span>
            <input
              type="range"
              min={10}
              max={90}
              value={wipePct}
              onChange={(e) => setWipePct(Number(e.target.value))}
              style={{ flex: 1, accentColor: "var(--accent)" }}
              aria-label="Revision compare wipe position"
            />
            <span className="mono" style={{ fontSize: "var(--text-xs)" }}>Rev E</span>
          </div>
        </div>
      </div>

      <div className="kpi-grid">
        <div className="kpi-card">
          <span className="kpi-label">Disposition</span>
          <span className="kpi-value" style={{ color: "var(--status-green)" }}>Reworkable</span>
          <span className="kpi-sub">Subtractive cut only</span>
        </div>
        <div className="kpi-card">
          <span className="kpi-label">WIP Units Salvaged</span>
          <span className="kpi-value">{blastRadius.reworkableWipQty} EA</span>
          <span className="kpi-sub">0 units scrapped</span>
        </div>
        <div className="kpi-card">
          <span className="kpi-label">Rework Estimate</span>
          <span className="kpi-value">{formatMoney(blastRadius.reworkCostEst)}</span>
          <span className="kpi-sub">1 open PO flagged</span>
        </div>
      </div>

      <div className="banner banner-ok">{blastRadius.disposition}</div>
    </>
  );
}
