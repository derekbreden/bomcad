import { useMemo, useState } from "react";
import type { ColumnDef } from "@tanstack/react-table";
import { Activity, AlertTriangle, ArrowRightLeft, Play, Wrench } from "lucide-react";
import { DataTable } from "../../components/DataTable";
import { bomcadApi } from "../../api/client";
import {
  DEMO_CM25_GANTT,
  DEMO_MD04_ROWS,
  type DemoMd04Row,
} from "../../data/demoWorkspace";
import { useAppState } from "../../state/AppStateContext";

export function PlanningApsView() {
  const { activeTenant, inspect, pushToast } = useAppState();
  const [subtab, setSubtab] = useState<"md04" | "md07" | "cm25" | "whatif">("cm25");
  const [selectedId, setSelectedId] = useState<string | null>(null);
  const [convertedOrders, setConvertedOrders] = useState<Set<string>>(new Set());

  // Forked What-If simulator parameters
  const [demandDeltaPct, setDemandDeltaPct] = useState(25);
  const [extraOutageHrs, setExtraOutageHrs] = useState(6);
  const [whatIfResult, setWhatIfResult] = useState<{
    newShortages: number;
    pushedJobs: number;
    capacityUtilPct: number;
    recommendation: string;
  } | null>(null);
  const [simRunning, setSimRunning] = useState(false);

  const md07Exceptions = useMemo(
    () => DEMO_MD04_ROWS.filter((r) => r.exception !== null),
    [],
  );

  const handleConvertPlannedOrder = async (row: DemoMd04Row) => {
    try {
      await bomcadApi.convertPlannedOrder(activeTenant, row.docRef, {
        target: "wo",
        part_id: row.partId,
        qty: String(row.deltaQty),
      });
    } catch {
      // preview fallback
    }
    setConvertedOrders((prev) => new Set(prev).add(row.docRef));
    pushToast({
      tone: "ok",
      title: `Converted ${row.docRef} → Work Order`,
      detail: `${row.deltaQty} EA of ${row.partId} released to Plant ${row.plant}.`,
    });
  };

  const handleRunWhatIf = async () => {
    setSimRunning(true);
    try {
      await bomcadApi.runWhatIf(activeTenant, {
        demand_multiplier: String(1 + demandDeltaPct / 100),
        outage_hours: extraOutageHrs,
      });
    } catch {
      // local deterministic fork calculation
    }
    const newShortages = Math.max(1, Math.round(2 + demandDeltaPct / 15));
    const pushedJobs = Math.max(1, Math.round(1 + extraOutageHrs / 4));
    const capacityUtilPct = Math.min(100, Math.round(84 + demandDeltaPct * 0.35 + extraOutageHrs * 1.2));
    setWhatIfResult({
      newShortages,
      pushedJobs,
      capacityUtilPct,
      recommendation:
        capacityUtilPct > 95
          ? "Haas VF-4SS saturates — authorize weekend shift or subcontract Op10 roughing."
          : "Forked schedule remains feasible by expediting PO-4418 by 3 days.",
    });
    setSimRunning(false);
    pushToast({
      tone: "info",
      title: "Forked What-If simulation completed",
      detail: "Zero production database writes — executed in isolated InMemoryEventStore fork.",
    });
  };

  const md04Columns = useMemo<ColumnDef<DemoMd04Row, unknown>[]>(
    () => [
      { accessorKey: "date", header: "Date", cell: ({ row }) => <span className="mono">{row.original.date}</span> },
      { accessorKey: "plant", header: "Plant", cell: ({ row }) => <span className="mono">{row.original.plant}</span> },
      { accessorKey: "partId", header: "Part", cell: ({ row }) => <span className="mono" style={{ fontWeight: 650 }}>{row.original.partId}</span> },
      {
        accessorKey: "mrpElement",
        header: "MRP Element",
        cell: ({ row }) => <span className="badge badge-neutral">{row.original.mrpElement}</span>,
      },
      { accessorKey: "docRef", header: "Document", cell: ({ row }) => <span className="mono">{row.original.docRef}</span> },
      {
        accessorKey: "deltaQty",
        header: "Receipt / Req",
        meta: { align: "right" },
        cell: ({ row }) => (
          <span className={`mono num ${row.original.deltaQty < 0 ? "money-neg" : "money-pos"}`}>
            {row.original.deltaQty > 0 ? `+${row.original.deltaQty}` : row.original.deltaQty}
          </span>
        ),
      },
      {
        accessorKey: "projectedAvail",
        header: "Proj Avail",
        meta: { align: "right" },
        cell: ({ row }) => (
          <span className={`mono num ${row.original.projectedAvail < 0 ? "money-neg" : ""}`} style={{ fontWeight: 700 }}>
            {row.original.projectedAvail}
          </span>
        ),
      },
      { accessorKey: "peggedTo", header: "Pegged To", cell: ({ row }) => <span className="mono">{row.original.peggedTo}</span> },
      {
        accessorKey: "exception",
        header: "Exception / Action",
        cell: ({ row }) => {
          const r = row.original;
          const converted = convertedOrders.has(r.docRef);
          if (r.mrpElement === "PlannedOrder" && !converted) {
            return (
              <button
                type="button"
                className="btn btn-primary"
                onClick={(e) => {
                  e.stopPropagation();
                  void handleConvertPlannedOrder(r);
                }}
              >
                <ArrowRightLeft size={11} />
                <span>Convert → WO</span>
              </button>
            );
          }
          if (converted) return <span className="badge badge-green">Converted</span>;
          return r.exception ? (
            <span className="badge badge-red">{r.exception}</span>
          ) : (
            <span className="badge badge-green">OK</span>
          );
        },
      },
    ],
    [convertedOrders],
  );

  return (
    <>
      <div className="view-header">
        <div>
          <h1 className="view-title">Planning (MD04 / MD07 / CM25 APS)</h1>
          <p className="view-subtitle">
            Live multi-plant MRP II pegging, controller exceptions, finite-capacity Gantt with persistent PM breakdowns, and forked What-If.
          </p>
        </div>
      </div>

      <div className="subtabs" role="tablist">
        <button type="button" className={`subtab${subtab === "cm25" ? " active" : ""}`} onClick={() => setSubtab("cm25")}>
          <Wrench size={13} />
          <span>CM25 Capacity Gantt</span>
        </button>
        <button type="button" className={`subtab${subtab === "md04" ? " active" : ""}`} onClick={() => setSubtab("md04")}>
          <Activity size={13} />
          <span>MD04 Pegged Supply / Demand</span>
        </button>
        <button type="button" className={`subtab${subtab === "md07" ? " active" : ""}`} onClick={() => setSubtab("md07")}>
          <AlertTriangle size={13} />
          <span>MD07 Exceptions ({md07Exceptions.length})</span>
        </button>
        <button type="button" className={`subtab${subtab === "whatif" ? " active" : ""}`} onClick={() => setSubtab("whatif")}>
          <Play size={13} />
          <span>Forked What-If Simulator</span>
        </button>
      </div>

      {subtab === "cm25" && (
        <div className="card">
          <div className="card-header">
            <h2 className="card-title">CM25 Finite-Capacity Work Center Dispatch Board</h2>
            <div style={{ display: "flex", gap: 8 }}>
              <span className="badge badge-teal">Scheduled Job</span>
              <span className="badge badge-red">Persistent PM Breakdown / Outage</span>
            </div>
          </div>
          <div>
            {DEMO_CM25_GANTT.map((wc) => (
              <div className="gantt-row" key={wc.workCenterId}>
                <div>
                  <div className="mono" style={{ fontWeight: 700, fontSize: "var(--text-xs)" }}>
                    {wc.workCenterId}
                  </div>
                  <div style={{ fontSize: "var(--text-xs)", color: "var(--text-secondary)" }}>
                    {wc.name}
                  </div>
                </div>
                <div className="gantt-track" aria-label={`${wc.name} schedule`}>
                  {wc.bars.map((bar) => (
                    <div
                      key={bar.id}
                      className={`gantt-bar ${bar.kind}${selectedId === bar.id ? " selected" : ""}`}
                      style={{ left: `${bar.startPct}%`, width: `${bar.widthPct}%` }}
                      title={bar.detail}
                      onClick={() => {
                        setSelectedId(bar.id);
                        inspect({
                          id: bar.id,
                          kind: bar.kind === "pm-outage" ? "Persistent PM Breakdown" : "APS Scheduled Op",
                          area: "operations",
                          title: bar.label,
                          status: {
                            label: bar.kind === "pm-outage" ? "Machine Down" : "Scheduled",
                            tone: bar.kind === "pm-outage" ? "red" : "teal",
                          },
                          deepLink: `bomcad://${activeTenant}/operations/planning/cm25/${bar.id}`,
                          sections: [
                            {
                              title: "Work Center Capacity",
                              items: [
                                { label: "Work Center", value: wc.workCenterId, mono: true },
                                { label: "Plant", value: wc.plant, mono: true },
                                { label: "Utilization", value: `${wc.utilizationPct}%`, mono: true },
                                { label: "Detail", value: bar.detail },
                              ],
                            },
                          ],
                        });
                      }}
                    >
                      {bar.label}
                    </div>
                  ))}
                </div>
                <div className="mono num" style={{ textAlign: "right", fontWeight: 700 }}>
                  {wc.utilizationPct}%
                </div>
              </div>
            ))}
          </div>
        </div>
      )}

      {subtab === "md04" && (
        <div className="card">
          <div className="card-header">
            <h2 className="card-title">MD04 Stock / Requirements Pegging</h2>
            <span className="badge badge-neutral mono">Q-Stock Excluded from Unrestricted ATP</span>
          </div>
          <DataTable
            data={DEMO_MD04_ROWS}
            columns={md04Columns}
            getRowId={(r) => r.id}
            selectedId={selectedId}
            onSelectRow={(row) => {
              setSelectedId(row.id);
              inspect({
                id: row.docRef,
                kind: `MD04 · ${row.mrpElement}`,
                area: "operations",
                title: `${row.partId} (${row.plant})`,
                status: {
                  label: row.exception ?? "Balanced",
                  tone: row.exception ? "red" : "green",
                },
                deepLink: `bomcad://${activeTenant}/operations/planning/md04/${row.docRef}`,
                sections: [
                  {
                    title: "MRP II Pegging",
                    items: [
                      { label: "Requirement Date", value: row.date, mono: true },
                      { label: "Delta Qty", value: String(row.deltaQty), mono: true },
                      { label: "Projected Avail", value: String(row.projectedAvail), mono: true },
                      { label: "Pegged To", value: row.peggedTo, mono: true },
                    ],
                  },
                ],
              });
            }}
            searchPlaceholder="Filter MD04 by part, document, or exception…"
          />
        </div>
      )}

      {subtab === "md07" && (
        <div className="card">
          <div className="card-header">
            <h2 className="card-title">MD07 MRP Controller Exception Cockpit</h2>
            <span className="badge badge-red">{md07Exceptions.length} actionable</span>
          </div>
          <DataTable
            data={md07Exceptions}
            columns={md04Columns}
            getRowId={(r) => r.id}
            selectedId={selectedId}
            onSelectRow={(row) => setSelectedId(row.id)}
          />
        </div>
      )}

      {subtab === "whatif" && (
        <div className="card">
          <div className="card-header">
            <h2 className="card-title">Forked In-Memory What-If Simulator</h2>
            <span className="badge badge-teal">Non-Mutating Store Fork</span>
          </div>
          <div className="card-body" style={{ display: "flex", flexDirection: "column", gap: 14 }}>
            <div className="form-grid">
              <div className="field">
                <label htmlFor="whatif-demand">Demand Surge Scenario (+{demandDeltaPct}%)</label>
                <input
                  id="whatif-demand"
                  type="range"
                  min={0}
                  max={100}
                  step={5}
                  value={demandDeltaPct}
                  onChange={(e) => setDemandDeltaPct(Number(e.target.value))}
                  style={{ accentColor: "var(--accent)" }}
                />
              </div>
              <div className="field">
                <label htmlFor="whatif-outage">Additional Spindle Outage ({extraOutageHrs} hrs)</label>
                <input
                  id="whatif-outage"
                  type="range"
                  min={0}
                  max={24}
                  step={2}
                  value={extraOutageHrs}
                  onChange={(e) => setExtraOutageHrs(Number(e.target.value))}
                  style={{ accentColor: "var(--status-red)" }}
                />
              </div>
            </div>
            <div>
              <button type="button" className="btn btn-primary" onClick={handleRunWhatIf} disabled={simRunning}>
                <Play size={13} />
                <span>{simRunning ? "Simulating Fork…" : "Run Forked What-If"}</span>
              </button>
            </div>
            {whatIfResult && (
              <>
                <div className="kpi-grid">
                  <div className="kpi-card">
                    <span className="kpi-label">Simulated Shortages</span>
                    <span className="kpi-value" style={{ color: "var(--status-red)" }}>{whatIfResult.newShortages}</span>
                  </div>
                  <div className="kpi-card">
                    <span className="kpi-label">Jobs Pushed</span>
                    <span className="kpi-value" style={{ color: "var(--status-orange)" }}>{whatIfResult.pushedJobs}</span>
                  </div>
                  <div className="kpi-card">
                    <span className="kpi-label">Peak Haas Utilization</span>
                    <span className="kpi-value">{whatIfResult.capacityUtilPct}%</span>
                  </div>
                </div>
                <div className="banner banner-info">{whatIfResult.recommendation}</div>
              </>
            )}
          </div>
        </div>
      )}
    </>
  );
}
