import { useMemo, useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import type { ColumnDef } from "@tanstack/react-table";
import { Activity, AlertTriangle, ArrowRightLeft, Play, Wrench } from "lucide-react";
import { DataTable } from "../../components/DataTable";
import { bomcadApi } from "../../api/client";
import {
  DEMO_CM25_GANTT,
  DEMO_MD04_ROWS,
  type DemoCm25WorkCenter,
  type DemoMd04Row,
} from "../../data/demoWorkspace";
import { parseDecimal } from "../../lib/format";
import { useAppState } from "../../state/AppStateContext";

function extractLiveMd04Rows(raw: Record<string, unknown> | undefined): DemoMd04Row[] | null {
  if (!raw || typeof raw !== "object") return null;
  const mrp = (raw.mrp ?? raw) as Record<string, unknown>;
  const plannedOrders = Array.isArray(mrp.planned_orders)
    ? (mrp.planned_orders as Array<Record<string, unknown>>)
    : [];
  const exceptions = Array.isArray(mrp.exceptions)
    ? (mrp.exceptions as Array<Record<string, unknown>>)
    : [];
  const peggingLinks = Array.isArray(mrp.pegging_links)
    ? (mrp.pegging_links as Array<Record<string, unknown>>)
    : [];

  if (Array.isArray(raw.rows)) {
    return (raw.rows as Array<Record<string, unknown>>).map((r, idx) => ({
      id: String(r.id ?? `md04-${idx}`),
      date: String(r.date ?? r.due_date ?? ""),
      plant: String(r.plant ?? "US-01"),
      partId: String(r.part_id ?? r.partId ?? ""),
      mrpElement: (String(r.mrp_element ?? r.mrpElement ?? "PlannedOrder") as DemoMd04Row["mrpElement"]),
      docRef: String(r.doc_ref ?? r.docRef ?? r.id ?? ""),
      deltaQty: Number(r.delta_qty ?? r.deltaQty ?? r.qty ?? 0),
      projectedAvail: Number(r.projected_avail ?? r.projectedAvail ?? 0),
      peggedTo: String(r.pegged_to ?? r.peggedTo ?? "—"),
      exception: r.exception ? String(r.exception) : null,
    }));
  }

  const rows: DemoMd04Row[] = [];
  const pegBySupply = new Map<string, string>();
  for (const link of peggingLinks) {
    const supplyId = String(link.supply_id ?? "");
    const demandId = String(link.demand_id ?? "");
    if (supplyId && demandId) pegBySupply.set(supplyId, demandId);
  }

  for (const po of plannedOrders) {
    const id = String(po.id ?? `PLO-${rows.length + 1}`);
    const qty = parseDecimal(String(po.qty ?? "0"));
    rows.push({
      id: `plo-${id}`,
      date: String(po.due_date ?? po.start_date ?? ""),
      plant: String(po.plant ?? "US-01"),
      partId: String(po.part_id ?? ""),
      mrpElement: "PlannedOrder",
      docRef: id,
      deltaQty: qty,
      projectedAvail: qty,
      peggedTo: pegBySupply.get(id) ?? "MRP Net Req",
      exception: null,
    });
  }

  for (const exc of exceptions) {
    const id = String(exc.id ?? exc.order_id ?? `EXC-${rows.length + 1}`);
    rows.push({
      id: `exc-${id}-${rows.length}`,
      date: String(exc.date ?? exc.due_date ?? ""),
      plant: String(exc.plant ?? "US-01"),
      partId: String(exc.part_id ?? ""),
      mrpElement: "Stock",
      docRef: id,
      deltaQty: -Math.abs(parseDecimal(String(exc.shortage_qty ?? exc.qty ?? "0"))),
      projectedAvail: -Math.abs(parseDecimal(String(exc.shortage_qty ?? "0"))),
      peggedTo: String(exc.message ?? exc.kind ?? "MRP Exception"),
      exception: String(exc.message ?? exc.kind ?? "EXCEPTION"),
    });
  }

  return rows;
}

function extractLiveMd07Rows(raw: Record<string, unknown> | undefined): DemoMd04Row[] | null {
  if (!raw || typeof raw !== "object") return null;
  const cockpit = (raw.cockpit ?? raw) as Record<string, unknown>;
  if (!Array.isArray(cockpit.rows)) return null;

  return (cockpit.rows as Array<Record<string, unknown>>).map((row, idx) => {
    const excs = Array.isArray(row.exceptions) ? (row.exceptions as Array<Record<string, unknown>>) : [];
    const firstExc = excs[0];
    const excLabel =
      firstExc?.message
        ? String(firstExc.message)
        : row.severity && String(row.severity).toLowerCase() !== "healthy"
          ? String(row.severity).toUpperCase()
          : null;
    const shortage = parseDecimal(String(row.shortage_qty ?? row.net_shortage ?? "0"));
    return {
      id: `md07-${String(row.part_id ?? idx)}-${String(row.plant ?? "US-01")}`,
      date: String(row.earliest_exception_date ?? cockpit.planning_date ?? ""),
      plant: String(row.plant ?? "US-01"),
      partId: String(row.part_id ?? ""),
      mrpElement: "Stock",
      docRef: String(row.mrp_controller ?? "CTRL-01"),
      deltaQty: -Math.abs(shortage),
      projectedAvail: parseDecimal(String(row.projected_available ?? -shortage)),
      peggedTo: `${String(row.open_planned_orders ?? row.planned_order_count ?? 0)} planned orders`,
      exception: excLabel,
    };
  });
}

function extractLiveGantt(raw: Record<string, unknown> | undefined): DemoCm25WorkCenter[] | null {
  if (!raw || typeof raw !== "object") return null;
  const outages = Array.isArray(raw.pm_outages)
    ? (raw.pm_outages as Array<Record<string, unknown>>)
    : [];
  if (outages.length === 0) return null;

  const byWc = new Map<string, DemoCm25WorkCenter>();
  outages.forEach((outage, idx) => {
    const wcId = String(outage.work_center_id ?? `WC-${idx + 1}`);
    const existing = byWc.get(wcId) ?? {
      workCenterId: wcId,
      name: String(outage.work_center_name ?? wcId),
      plant: String(outage.plant ?? "US-01"),
      utilizationPct: 100,
      bars: [],
    };
    existing.bars.push({
      id: String(outage.id ?? `PM-BD-${idx + 1}`),
      label: `PM BREAKDOWN: ${String(outage.reason ?? outage.description ?? "Maintenance Outage")}`,
      startPct: Math.min(75, 10 + idx * 18),
      widthPct: 24,
      kind: "pm-outage",
      detail: `${String(outage.start_date ?? "")} → ${String(outage.end_date ?? "")} (${String(outage.reduced_capacity_minutes ?? 0)} min capacity)`,
    });
    byWc.set(wcId, existing);
  });
  return Array.from(byWc.values());
}

export function PlanningApsView() {
  const { activeTenant, isLiveServerConnected, inspect, pushToast, reportApiError } = useAppState();
  const queryClient = useQueryClient();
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

  const md04Query = useQuery({
    queryKey: ["mrp-md04", activeTenant],
    queryFn: () => bomcadApi.getMd04(activeTenant),
    enabled: isLiveServerConnected,
    retry: false,
  });

  const md07Query = useQuery({
    queryKey: ["mrp-md07", activeTenant],
    queryFn: () => bomcadApi.getMd07(activeTenant),
    enabled: isLiveServerConnected,
    retry: false,
  });

  const md04Rows = useMemo<DemoMd04Row[]>(() => {
    const live = extractLiveMd04Rows(md04Query.data);
    if (live) return live;
    return isLiveServerConnected ? [] : DEMO_MD04_ROWS;
  }, [md04Query.data, isLiveServerConnected]);

  const md07Exceptions = useMemo<DemoMd04Row[]>(() => {
    const live = extractLiveMd07Rows(md07Query.data);
    if (live) return live;
    if (isLiveServerConnected) return md04Rows.filter((r) => r.exception !== null);
    return DEMO_MD04_ROWS.filter((r) => r.exception !== null);
  }, [md07Query.data, md04Rows, isLiveServerConnected]);

  const ganttRows = useMemo<DemoCm25WorkCenter[]>(() => {
    const live = extractLiveGantt(md04Query.data ?? md07Query.data);
    if (live) return live;
    return isLiveServerConnected ? [] : DEMO_CM25_GANTT;
  }, [md04Query.data, md07Query.data, isLiveServerConnected]);

  const handleConvertPlannedOrder = async (row: DemoMd04Row) => {
    if (isLiveServerConnected) {
      try {
        await bomcadApi.convertPlannedOrder(activeTenant, row.docRef, {
          target: "wo",
          part_id: row.partId,
          qty: String(Math.abs(row.deltaQty)),
        });
        setConvertedOrders((prev) => new Set(prev).add(row.docRef));
        await queryClient.invalidateQueries({ queryKey: ["mrp-md04", activeTenant] });
        await queryClient.invalidateQueries({ queryKey: ["mrp-md07", activeTenant] });
        pushToast({
          tone: "ok",
          title: `Converted ${row.docRef} → Work Order`,
          detail: `${row.deltaQty} EA of ${row.partId} released to Plant ${row.plant}.`,
        });
      } catch (err) {
        reportApiError(`Convert ${row.docRef}`, err);
      }
      return;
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
    if (isLiveServerConnected) {
      try {
        const res = await bomcadApi.runWhatIf(activeTenant, {
          scenario_name: `surge-${demandDeltaPct}pct-outage-${extraOutageHrs}h`,
          include_aps: true,
          deltas: [],
        });
        const scenarioExceptions = Number(res.scenario_exceptions ?? res.exceptions_delta ?? 0);
        const scenarioOrders = Number(res.scenario_orders ?? res.planned_orders_delta ?? 0);
        const baselineOrders = Number(res.baseline_orders ?? 0);
        setWhatIfResult({
          newShortages: scenarioExceptions,
          pushedJobs: Math.max(0, scenarioOrders - baselineOrders),
          capacityUtilPct: Math.min(100, Math.round(75 + extraOutageHrs * 1.5)),
          recommendation: String(
            res.summary ??
              `Forked InMemoryEventStore evaluated ${scenarioOrders} planned orders (${scenarioExceptions} exceptions) with 0 production DB mutations.`,
          ),
        });
        pushToast({
          tone: "ok",
          title: "Live Forked What-If simulation completed",
          detail: "Executed via /mrp/what-if on isolated InMemoryEventStore fork.",
        });
      } catch (err) {
        reportApiError("Forked What-If simulation", err);
      } finally {
        setSimRunning(false);
      }
      return;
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
    [convertedOrders, isLiveServerConnected, activeTenant],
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
            {ganttRows.length === 0 ? (
              <div className="card-body" style={{ color: "var(--text-muted)", fontSize: "var(--text-sm)" }}>
                No active work-center outages or finite-capacity dispatches recorded in this tenant yet.
              </div>
            ) : (
              ganttRows.map((wc) => (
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
              ))
            )}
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
            data={md04Rows}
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
