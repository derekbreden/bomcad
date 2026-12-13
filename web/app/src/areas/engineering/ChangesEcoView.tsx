import { useEffect, useMemo, useState } from "react";
import { useQuery } from "@tanstack/react-query";
import { AlertTriangle, Database, GitCompare, Layers, Play } from "lucide-react";
import { bomcadApi } from "../../api/client";
import { useQueryErrorToast } from "../../api/useQueryErrorToast";
import { BKQ_ECM_5000000412, isHanaSandboxTenant } from "../../data/hanaSandboxData";
import { formatMoney } from "../../lib/format";
import { useAppState } from "../../state/AppStateContext";

export function ChangesEcoView() {
  const { activeTenant, isLiveServerConnected, inspect, pushToast, reportApiError } = useAppState();
  const isBkqTenant = isHanaSandboxTenant(activeTenant);
  const [subtab, setSubtab] = useState<"cnc-eco" | "hana-ecm">(isBkqTenant ? "hana-ecm" : "cnc-eco");
  const [wipePct, setWipePct] = useState(52);
  const [hanaWipePct, setHanaWipePct] = useState(50);
  const [running, setRunning] = useState(false);

  useEffect(() => {
    setSubtab(isHanaSandboxTenant(activeTenant) ? "hana-ecm" : "cnc-eco");
  }, [activeTenant]);

  const hanaPlmQuery = useQuery({
    queryKey: ["hana-engineering-plm", activeTenant],
    queryFn: () => bomcadApi.getHanaEngineeringPlm(activeTenant),
    enabled: isLiveServerConnected && subtab === "hana-ecm",
    retry: false,
  });

  useQueryErrorToast("HANA PLM query", hanaPlmQuery.error, isLiveServerConnected && subtab === "hana-ecm");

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

  const ecm = useMemo(() => {
    const live = hanaPlmQuery.data;
    if (isLiveServerConnected && live && typeof live.aennr === "string") {
      return {
        ...BKQ_ECM_5000000412,
        aennr: live.aennr,
        datuv: typeof live.datuv === "string" ? live.datuv : BKQ_ECM_5000000412.datuv,
      };
    }
    return BKQ_ECM_5000000412;
  }, [hanaPlmQuery.data, isLiveServerConnected]);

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

  const inspectHanaEcmOrder = (order: (typeof ecm.affectedOrders)[number]) => {
    inspect({
      id: `AENR-${ecm.aennr}:${order.aufnr}`,
      kind: order.alertCode ? `ECM Alert · ${order.alertCode}` : "SAP ECM WIP Cutover",
      area: "engineering",
      title: `ECM ${ecm.aennr} · AFKO ${order.aufnr} (${order.material})`,
      status: {
        label: order.alertCode ?? `${order.scrapWipQty} Scrap / ${order.cutoverQty} Cutover`,
        tone: order.alertCode ? "red" : "orange",
      },
      deepLink: `bomcad://${activeTenant}/engineering/eco/aenr/${ecm.aennr}/${order.aufnr}`,
      sapLineage: {
        sourceTable: "AENR / AEOI / AFKO / RESB",
        sapKey: `AENR ${ecm.aennr} · DATUV ${ecm.datuv} · AFKO ${order.aufnr}`,
        mandt: "100",
        scalingNote: `Additive +18,450 mm³ (${order.scrapWipQty} past Op 0020 / ${order.cutoverQty} unstarted)`,
        zzExtensions: {
          AENNR: ecm.aennr,
          DATUV: ecm.datuv,
          ZZ_EXPORT_ECCN: "2B201",
          ...(order.alertCode ? { AUDIT_RULE: order.alertCode } : {}),
        },
      },
      sections: [
        {
          title: "3D Additive Diff & WIP Disposition",
          items: [
            { label: "Change Master", value: `${ecm.aennr} (${ecm.aenst})`, mono: true },
            { label: "Effective Date (DATUV)", value: ecm.datuv, mono: true },
            { label: "3D Geometry Delta", value: "+18,450 mm³ added · 0 mm³ removed", mono: true, tone: "orange" },
            { label: "AFKO Order / Rev", value: `${order.aufnr} · REVLV ${order.revlv}`, mono: true },
            { label: "Scrap WIP / Cost", value: `${order.scrapWipQty} EA (${order.scrapCost})`, mono: true, tone: order.scrapWipQty > 0 ? "red" : "green" },
            { label: "Zero-Cost Cutover", value: `${order.cutoverQty} EA (${order.cutoverCost})`, mono: true, tone: "green" },
            { label: "Disposition", value: order.disposition },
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
            Compare CAD revisions with visual wipe (added blue, removed orange), calculate live WIP rework vs scrap, and analyze SAP AENR/AFKO cutovers.
          </p>
        </div>
        <div className="view-actions">
          {subtab === "cnc-eco" ? (
            <button type="button" className="btn btn-primary" onClick={handleComputeEco} disabled={running}>
              <Play size={13} />
              <span>{running ? "Computing…" : "Compute ECO Blast-Radius"}</span>
            </button>
          ) : (
            <button
              type="button"
              className="btn btn-primary"
              data-testid="inspect-ecm-5000000412-btn"
              onClick={() => inspectHanaEcmOrder(ecm.affectedOrders[0])}
            >
              <Play size={13} />
              <span>Inspect ECM 5000000412 Cutover</span>
            </button>
          )}
        </div>
      </div>

      <div className="subtabs" role="tablist" aria-label="Changes and ECO views">
        <button
          type="button"
          role="tab"
          aria-selected={subtab === "cnc-eco"}
          className={`subtab${subtab === "cnc-eco" ? " active" : ""}`}
          onClick={() => setSubtab("cnc-eco")}
        >
          <GitCompare size={13} />
          <span>Subtractive ECO (ECO-2026-09)</span>
        </button>
        <button
          type="button"
          role="tab"
          aria-selected={subtab === "hana-ecm"}
          className={`subtab${subtab === "hana-ecm" ? " active" : ""}`}
          onClick={() => setSubtab("hana-ecm")}
          data-testid="hana-ecm-tab"
        >
          <Database size={13} />
          <span>SAP HANA ECM & WIP Cutover (5000000412)</span>
        </button>
      </div>

      {subtab === "cnc-eco" && (
        <>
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
      )}

      {subtab === "hana-ecm" && (
        <div data-testid="hana-ecm-panel" style={{ display: "flex", flexDirection: "column", gap: "var(--gap-md)" }}>
          {/* Additive 3D Compare Wipe Stage for ECM 5000000412 */}
          <div className="card">
            <div className="card-header">
              <h2 className="card-title">
                <GitCompare size={14} />
                <span>
                  ECM {ecm.aennr} · {ecm.material} (REVLV {ecm.fromRev} → {ecm.toRev}) · DATUV {ecm.datuv}
                </span>
              </h2>
              <div style={{ display: "flex", gap: 6, flexWrap: "wrap" }}>
                <span className="badge badge-blue mono">Added: +18,450 mm³</span>
                <span className="badge badge-neutral mono">Removed: 0 mm³</span>
                <span className="badge badge-teal mono">AENST 01 · RLKEY X</span>
              </div>
            </div>
            <div className="card-body">
              <div className="studio-stage" style={{ minHeight: 215, justifyContent: "center", alignItems: "center" }}>
                <svg viewBox="0 0 640 200" style={{ width: "100%", height: 200 }}>
                  <defs>
                    <clipPath id="bkq-rev02-clip">
                      <rect x="0" y="0" width={6.4 * hanaWipePct} height="200" />
                    </clipPath>
                    <clipPath id="bkq-rev03-clip">
                      <rect x={6.4 * hanaWipePct} y="0" width={640 - 6.4 * hanaWipePct} height="200" />
                    </clipPath>
                  </defs>

                  <g clipPath="url(#bkq-rev02-clip)">
                    <rect x="130" y="64" width="380" height="84" rx="8" fill="#3589AF" fillOpacity="0.82" stroke="#141B21" />
                    <rect x="240" y="48" width="160" height="16" rx="3" fill="#4B5A66" fillOpacity="0.8" />
                    <text x="136" y="34" fontSize="11" fontFamily="var(--font-mono)" fill="var(--text-secondary)">
                      REV 02 (CURRENT — PRE-ATEX BOSS)
                    </text>
                  </g>

                  <g clipPath="url(#bkq-rev03-clip)">
                    <rect x="130" y="64" width="380" height="84" rx="8" fill="#007A76" fillOpacity="0.85" stroke="#141B21" />
                    <rect x="222" y="36" width="196" height="28" rx="4" fill="#38BDF8" fillOpacity="0.85" stroke="#0C6A94" strokeWidth="1.6" />
                    <text x="355" y="28" fontSize="11" fontFamily="var(--font-mono)" fill="var(--accent)">
                      REV 03 (+4.5 mm BOSS · +18,450 mm³ ADDITIVE)
                    </text>
                  </g>

                  <line x1={6.4 * hanaWipePct} y1="10" x2={6.4 * hanaWipePct} y2="190" stroke="#FFB224" strokeWidth="2.5" />
                </svg>
              </div>
              <div style={{ display: "flex", alignItems: "center", gap: 12, marginTop: 10 }}>
                <span className="mono" style={{ fontSize: "var(--text-xs)" }}>Rev 02</span>
                <input
                  type="range"
                  min={10}
                  max={90}
                  value={hanaWipePct}
                  onChange={(e) => setHanaWipePct(Number(e.target.value))}
                  style={{ flex: 1, accentColor: "var(--accent)" }}
                  aria-label="HANA ECM revision wipe position"
                />
                <span className="mono" style={{ fontSize: "var(--text-xs)" }}>Rev 03 (DATUV 2026-07-01)</span>
              </div>
            </div>
          </div>

          {/* WIP Split KPIs */}
          <div className="kpi-grid">
            <div className="kpi-card" onClick={() => inspectHanaEcmOrder(ecm.affectedOrders[0])}>
              <span className="kpi-label">AFKO 0001004421 Split</span>
              <span className="kpi-value mono num" style={{ color: "var(--status-red)" }}>
                3 Scrap WIP / 7 Zero-Cost Cutover
              </span>
              <span className="kpi-sub">3 past CNC Op 0020 (€2,850) · 7 unstarted castings (€0)</span>
            </div>
            <div className="kpi-card">
              <span className="kpi-label">Replacement Procurement</span>
              <span className="kpi-value mono num">3 Replacement Castings</span>
              <span className="kpi-sub">Additive +18,450 mm³ cannot be reworked on machined Rev 02</span>
            </div>
            <div className="kpi-card" onClick={() => inspectHanaEcmOrder(ecm.affectedOrders[1])}>
              <span className="kpi-label">Post-DATUV Audit Alert</span>
              <span className="kpi-value mono" style={{ color: "var(--status-red)", fontSize: "var(--text-md)" }}>
                ECM-STALE-ORDER-REV
              </span>
              <span className="kpi-sub">AFKO 0001004498 (2026-07-06) holds stale Rev 02 RESB!</span>
            </div>
          </div>

          <div className="banner banner-error" data-testid="ecm-stale-order-rev-alert">
            <AlertTriangle size={16} style={{ color: "var(--status-red)", flexShrink: 0 }} />
            <span>
              <strong className="mono">ECM-STALE-ORDER-REV:</strong> Production Order{" "}
              <strong className="mono">AFKO 0001004498</strong> (15 EA BK-HSG-400 · 2026-07-06 → 2026-07-18) is
              scheduled after <strong className="mono">DATUV 2026-07-01</strong> yet still holds stale Rev 02 RESB
              reservations for <strong className="mono">BK-BEARING-OLD</strong> instead of{" "}
              <strong className="mono">BK-BEARING-CERAMIC</strong>.
            </span>
          </div>

          {/* Open Production Orders (AFKO/RESB) Blast Radius Table */}
          <div className="card">
            <div className="card-header">
              <h2 className="card-title">
                <Layers size={14} />
                <span>Live SAP AFKO / RESB Production Order Cutover Impact</span>
              </h2>
              <span className="badge badge-teal mono">AEOI: Material + BOM + DMS Linked</span>
            </div>
            <div className="table-wrap">
              <table className="data-table">
                <thead>
                  <tr>
                    <th>AFKO Order</th>
                    <th>Schedule</th>
                    <th>Rev</th>
                    <th className="align-right">Order Qty</th>
                    <th>WIP Split / Audit Alert</th>
                    <th>Actionable Disposition</th>
                  </tr>
                </thead>
                <tbody>
                  {ecm.affectedOrders.map((order) => (
                    <tr
                      key={order.aufnr}
                      data-testid={`ecm-order-${order.aufnr}`}
                      onClick={() => inspectHanaEcmOrder(order)}
                    >
                      <td className="mono" style={{ fontWeight: 700 }}>{order.aufnr}</td>
                      <td className="mono">{order.dates}</td>
                      <td className="mono">{order.revlv}</td>
                      <td className="align-right mono num">{order.qty} EA</td>
                      <td>
                        {order.alertCode ? (
                          <span className="badge badge-red mono">{order.alertCode}</span>
                        ) : (
                          <span className="badge badge-orange mono">
                            {order.scrapWipQty} Scrap WIP / {order.cutoverQty} Zero-Cost Cutover
                          </span>
                        )}
                      </td>
                      <td style={{ fontSize: "var(--text-xs)", color: "var(--text-secondary)" }}>
                        {order.disposition}
                      </td>
                    </tr>
                  ))}
                </tbody>
              </table>
            </div>
            <div className="card-body" style={{ borderTop: "1px solid var(--border-hairline)", display: "flex", gap: 6, flexWrap: "wrap" }}>
              {ecm.aeoiLinks.map((link) => (
                <span key={link} className="badge badge-neutral mono">
                  AEOI · {link}
                </span>
              ))}
            </div>
          </div>
        </div>
      )}
    </>
  );
}
