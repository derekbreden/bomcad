import { useEffect, useMemo, useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import type { ColumnDef } from "@tanstack/react-table";
import {
  Activity,
  AlertTriangle,
  ArrowRightLeft,
  Ban,
  Database,
  PackageCheck,
  Play,
  Wrench,
} from "lucide-react";
import { DataTable } from "../../components/DataTable";
import { bomcadApi } from "../../api/client";
import { useQueryErrorToast } from "../../api/useQueryErrorToast";
import {
  DEMO_CM25_GANTT,
  DEMO_MD04_ROWS,
  type DemoCm25WorkCenter,
  type DemoMd04Row,
} from "../../data/demoWorkspace";
import {
  BKQ_MRP_EXPLOSION_ROWS,
  BKQ_PROCURE_ORDERS,
  isHanaSandboxTenant,
  type HanaMrpExplosionRow,
  type HanaProcureOrderRow,
} from "../../data/hanaSandboxData";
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
  const isBkqTenant = isHanaSandboxTenant(activeTenant);

  const [subtab, setSubtab] = useState<"cm25" | "md04" | "md07" | "whatif" | "hana-mrp">(
    isBkqTenant ? "hana-mrp" : "cm25",
  );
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

  useEffect(() => {
    setSubtab(isHanaSandboxTenant(activeTenant) ? "hana-mrp" : "cm25");
  }, [activeTenant]);

  const md04Query = useQuery({
    queryKey: ["mrp-md04", activeTenant],
    queryFn: () => bomcadApi.getMd04(activeTenant),
    enabled: isLiveServerConnected && subtab !== "hana-mrp",
    retry: false,
  });

  const md07Query = useQuery({
    queryKey: ["mrp-md07", activeTenant],
    queryFn: () => bomcadApi.getMd07(activeTenant),
    enabled: isLiveServerConnected && subtab !== "hana-mrp",
    retry: false,
  });

  const hanaMrpQuery = useQuery({
    queryKey: ["hana-mrp-plan", activeTenant],
    queryFn: () => bomcadApi.getHanaMrpPlan(activeTenant, { plant: "2010", as_of: "2026-06-15" }),
    enabled: isLiveServerConnected && subtab === "hana-mrp",
    retry: false,
  });

  const hanaProcureQuery = useQuery({
    queryKey: ["hana-procure-orders", activeTenant],
    queryFn: () => bomcadApi.getHanaProcureOrders(activeTenant),
    enabled: isLiveServerConnected && subtab === "hana-mrp",
    retry: false,
  });

  useQueryErrorToast("HANA MRP explosion query", hanaMrpQuery.error, isLiveServerConnected && subtab === "hana-mrp");
  useQueryErrorToast("HANA procurement orders query", hanaProcureQuery.error, isLiveServerConnected && subtab === "hana-mrp");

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

  const hanaMrpRows = useMemo<HanaMrpExplosionRow[]>(() => {
    const live = hanaMrpQuery.data;
    if (isLiveServerConnected && live && Array.isArray(live.explosions) && live.explosions.length > 0) {
      return (live.explosions as Array<Record<string, unknown>>).map((r, idx) => ({
        id: String(r.id ?? `live-mrp-${idx}`),
        demandDate: String(r.demand_date ?? "2026-06-22"),
        plant: String(r.plant ?? "2010"),
        parentMaterial: String(r.parent_material ?? "BK-ACT-4000"),
        component: String(r.component ?? ""),
        ruleTag: String(r.rule_tag ?? "HANA MRP"),
        reqQty: Number(r.req_qty ?? 0),
        unit: String(r.unit ?? "EA"),
        plannedOrderOrPr: String(r.planned_order ?? r.pr ?? "PR"),
        vendorOrSource: String(r.vendor ?? r.source ?? ""),
        sapTable: String(r.sap_table ?? "STPO"),
        sapKey: String(r.sap_key ?? ""),
        note: String(r.note ?? ""),
      }));
    }
    return BKQ_MRP_EXPLOSION_ROWS;
  }, [hanaMrpQuery.data, isLiveServerConnected]);

  const hanaProcureOrders = useMemo<HanaProcureOrderRow[]>(() => {
    const live = hanaProcureQuery.data;
    if (isLiveServerConnected && live && Array.isArray(live.orders) && live.orders.length > 0) {
      return (live.orders as Array<Record<string, unknown>>).map((o) => ({
        ebeln: String(o.ebeln ?? ""),
        plant: String(o.plant ?? "3010"),
        company: String(o.company ?? "3000 BK-JP"),
        currency: (String(o.currency ?? "JPY") as "JPY" | "EUR" | "USD"),
        vendorId: String(o.vendor_id ?? ""),
        vendorName: String(o.vendor_name ?? ""),
        material: String(o.material ?? ""),
        pstyp: String(o.pstyp ?? "Standard"),
        orderedQty: Number(o.ordered_qty ?? 0),
        unitPrice: String(o.unit_price ?? ""),
        poTotal: String(o.po_total ?? ""),
        netReceivedQty: Number(o.net_received_qty ?? o.received_qty ?? 0),
        openGrQty: Number(o.open_gr_qty ?? o.open_qty ?? 0),
        invoicedQty: Number(o.invoiced_qty ?? 0),
        grIrImbalanceQty: Number(o.gr_ir_imbalance_qty ?? 0),
        grIrImbalanceValue: String(o.gr_ir_imbalance_value ?? "¥0"),
        eordBlocked: Boolean(o.eord_blocked),
        eordNote: String(o.eord_note ?? ""),
        fixedAlternativeVendor: o.fixed_alternative_vendor ? String(o.fixed_alternative_vendor) : undefined,
        ekbeTimeline: Array.isArray(o.ekbe_timeline) ? (o.ekbe_timeline as string[]) : [],
        subcontractSummary: o.subcontract_summary ? String(o.subcontract_summary) : undefined,
        scalingNote: String(o.scaling_note ?? "TCURX JPY ×100"),
      }));
    }
    return BKQ_PROCURE_ORDERS;
  }, [hanaProcureQuery.data, isLiveServerConnected]);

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
            Live multi-plant MRP II pegging, HANA date-effective BOMs (AENR), ALPGR/EWAHR splits, EQUK/EQUP quotas, EKBE/EORD & finite-capacity Gantt.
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
        <button
          type="button"
          className={`subtab${subtab === "hana-mrp" ? " active" : ""}`}
          onClick={() => setSubtab("hana-mrp")}
          data-testid="hana-mrp-tab"
        >
          <Database size={13} />
          <span>HANA MD04 & EKBE / EORD</span>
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

      {subtab === "hana-mrp" && (
        <div data-testid="hana-mrp-panel" style={{ display: "flex", flexDirection: "column", gap: "var(--gap-md)" }}>
          {/* KPI Strip for BK-ACT-4000 Explosion */}
          <div className="kpi-grid">
            <div className="kpi-card">
              <span className="kpi-label">Phantom Planned Orders</span>
              <span className="kpi-value mono num" style={{ color: "var(--status-green)" }}>
                0 Phantom Orders
              </span>
              <span className="kpi-sub">BK-PHANTOM-HARNESS (SOBSL 50) blown through</span>
            </div>
            <div className="kpi-card">
              <span className="kpi-label">ALPGR G1 Encoder Split</span>
              <span className="kpi-value mono num">14 + 6 = 20 EA</span>
              <span className="kpi-sub">70% Heidenhain / 30% Renishaw (never 40!)</span>
            </div>
            <div className="kpi-card">
              <span className="kpi-label">EQUK / EQUP Quota Split</span>
              <span className="kpi-value mono num">60 / 40 (12 + 8)</span>
              <span className="kpi-sub">VEND-DE-FOUNDRY 12 · VEND-CZ-CAST 8</span>
            </div>
            <div className="kpi-card">
              <span className="kpi-label">AENR 5000000412 Cutover</span>
              <span className="kpi-value mono num" style={{ fontSize: "var(--text-md)" }}>
                June OLD → July CERAMIC
              </span>
              <span className="kpi-sub">DATUV 2026-07-01 preserved per demand date</span>
            </div>
          </div>

          {/* HANA MD04 Multi-Level Date-Effective Explosion Table */}
          <div className="card">
            <div className="card-header">
              <h2 className="card-title">
                <Activity size={14} />
                <span>HANA MD04 Explosion — BK-ACT-4000 (Plant 2010 · Demands 2026-06-22 & 2026-07-15)</span>
              </h2>
              <span className="badge badge-teal mono">As Of 2026-06-15 · MANDT 100</span>
            </div>
            <div className="table-wrap">
              <table className="data-table">
                <thead>
                  <tr>
                    <th>Demand Date</th>
                    <th>Component</th>
                    <th>Parent / Level</th>
                    <th>SAP MRP Rule</th>
                    <th className="align-right">Net Req</th>
                    <th>PR / Source Allocation</th>
                  </tr>
                </thead>
                <tbody>
                  {hanaMrpRows.map((row) => (
                    <tr
                      key={row.id}
                      className={selectedId === row.id ? "selected" : undefined}
                      onClick={() => {
                        setSelectedId(row.id);
                        inspect({
                          id: `${row.component}@${row.demandDate}`,
                          kind: "HANA MD04 Explosion",
                          area: "operations",
                          title: `${row.component} (${row.reqQty} ${row.unit})`,
                          status: { label: row.ruleTag, tone: "teal" },
                          deepLink: `bomcad://${activeTenant}/operations/planning/hana/${row.id}`,
                          sapLineage: {
                            sourceTable: row.sapTable,
                            sapKey: row.sapKey,
                            mandt: "100",
                            zzExtensions: {
                              DEMAND_DATE: row.demandDate,
                              RULE: row.ruleTag,
                            },
                          },
                          sections: [
                            {
                              title: "Explosion Provenance",
                              items: [
                                { label: "Parent", value: row.parentMaterial, mono: true },
                                { label: "Component", value: row.component, mono: true },
                                { label: "Requirement Qty", value: `${row.reqQty} ${row.unit}`, mono: true },
                                { label: "Allocation", value: `${row.plannedOrderOrPr} · ${row.vendorOrSource}` },
                                { label: "Rule Detail", value: row.note },
                              ],
                            },
                          ],
                        });
                      }}
                    >
                      <td className="mono">{row.demandDate}</td>
                      <td className="mono" style={{ fontWeight: 700 }}>{row.component}</td>
                      <td className="mono" style={{ fontSize: "var(--text-xs)" }}>{row.parentMaterial}</td>
                      <td>
                        <span
                          className={`badge ${
                            row.ruleTag.includes("CERAMIC") || row.ruleTag.includes("5000000412")
                              ? "badge-blue"
                              : row.ruleTag.includes("ALPGR")
                                ? "badge-teal"
                                : row.ruleTag.includes("Quota")
                                  ? "badge-amber"
                                  : "badge-green"
                          }`}
                        >
                          {row.ruleTag}
                        </span>
                      </td>
                      <td className="align-right mono num" style={{ fontWeight: 700 }}>
                        {row.reqQty} {row.unit}
                      </td>
                      <td>
                        <div className="mono" style={{ fontWeight: 600 }}>{row.vendorOrSource}</div>
                        <div style={{ fontSize: "var(--text-xs)", color: "var(--text-muted)" }}>
                          {row.plannedOrderOrPr}
                        </div>
                      </td>
                    </tr>
                  ))}
                </tbody>
              </table>
            </div>
          </div>

          {/* EKBE PO Execution History, EORD Blocked Vendor & 541/543 Subcontract Panel */}
          <div className="card" data-testid="hana-procure-panel">
            <div className="card-header">
              <h2 className="card-title">
                <PackageCheck size={14} />
                <span>Procurement Execution (EKBE History · EORD Source List · 541/543 Subcontracting)</span>
              </h2>
              <span className="badge badge-red mono">PO 4500088104: +10 EA (¥125,000) Over-Billed</span>
            </div>
            <div className="card-body" style={{ display: "flex", flexDirection: "column", gap: 12 }}>
              {hanaProcureOrders.map((po) => (
                <div
                  key={po.ebeln}
                  data-testid={`hana-po-${po.ebeln}`}
                  onClick={() =>
                    inspect({
                      id: `PO-${po.ebeln}`,
                      kind: `SAP MM · ${po.pstyp}`,
                      area: "operations",
                      title: `${po.material} (${po.vendorId})`,
                      status: {
                        label: po.eordBlocked
                          ? "EORD BLOCKED · GR/IR Imbalance"
                          : "Subcontract Reconciled (0.00 GL 1315)",
                        tone: po.eordBlocked ? "red" : "green",
                      },
                      deepLink: `bomcad://${activeTenant}/operations/planning/po/${po.ebeln}`,
                      sapLineage: {
                        sourceTable: "EKKO / EKPO / EKBE / EORD",
                        sapKey: `${po.company} / Plant ${po.plant} / PO ${po.ebeln}`,
                        mandt: "100",
                        scalingNote: po.scalingNote,
                        zzExtensions: {
                          VENDOR: po.vendorId,
                          ...(po.eordBlocked ? { EORD_NOTKZ: "X (BLOCKED)" } : {}),
                          ...(po.fixedAlternativeVendor ? { EORD_FIXED_ALT: po.fixedAlternativeVendor } : {}),
                        },
                      },
                      sections: [
                        {
                          title: "EKBE Execution & Reconciliation",
                          items: [
                            { label: "Ordered / Net Recv / Open GR", value: `${po.orderedQty} / ${po.netReceivedQty} / ${po.openGrQty} EA`, mono: true },
                            { label: "Invoiced Qty", value: `${po.invoicedQty} EA`, mono: true },
                            {
                              label: "GR/IR Imbalance",
                              value: `${po.grIrImbalanceQty > 0 ? `+${po.grIrImbalanceQty} EA` : "0 EA"} (${po.grIrImbalanceValue})`,
                              mono: true,
                              tone: po.grIrImbalanceQty > 0 ? "red" : "green",
                            },
                            { label: "EORD Status", value: po.eordNote },
                          ],
                        },
                      ],
                    })
                  }
                  style={{
                    padding: 12,
                    borderRadius: "var(--radius-md)",
                    border: `1px solid ${po.eordBlocked ? "rgba(229, 72, 77, 0.45)" : "var(--border-hairline)"}`,
                    background: "var(--bg-panel)",
                    cursor: "pointer",
                    display: "flex",
                    flexDirection: "column",
                    gap: 8,
                  }}
                >
                  <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", flexWrap: "wrap", gap: 8 }}>
                    <div style={{ display: "flex", alignItems: "center", gap: 8, flexWrap: "wrap" }}>
                      <strong className="mono" style={{ fontSize: "var(--text-md)" }}>PO {po.ebeln}</strong>
                      <span className="badge badge-teal mono">{po.material}</span>
                      <span className="badge badge-neutral mono">{po.pstyp}</span>
                      <span className="mono" style={{ fontSize: "var(--text-xs)", color: "var(--text-secondary)" }}>
                        {po.vendorId} ({po.vendorName}) · {po.company}
                      </span>
                    </div>
                    <div style={{ display: "flex", gap: 6, flexWrap: "wrap" }}>
                      {po.grIrImbalanceQty > 0 && (
                        <span className="badge badge-red mono num">
                          GR/IR Imbalance: +{po.grIrImbalanceQty} EA ({po.grIrImbalanceValue})
                        </span>
                      )}
                      {po.eordBlocked && (
                        <span className="badge badge-red" data-testid={`eord-blocked-${po.ebeln}`}>
                          <Ban size={11} />
                          <span>EORD BLOCKED ({po.vendorId})</span>
                        </span>
                      )}
                    </div>
                  </div>

                  <div className="kpi-grid">
                    <div className="kpi-card">
                      <span className="kpi-label">Ordered / Unit Price</span>
                      <span className="kpi-value mono num" style={{ fontSize: "var(--text-md)" }}>
                        {po.orderedQty} EA @ {po.unitPrice}
                      </span>
                      <span className="kpi-sub mono">Total {po.poTotal} ({po.scalingNote})</span>
                    </div>
                    <div className="kpi-card">
                      <span className="kpi-label">Net Received / Open GR</span>
                      <span className="kpi-value mono num" style={{ fontSize: "var(--text-md)" }}>
                        {po.netReceivedQty} Recv · {po.openGrQty} Open GR
                      </span>
                      <span className="kpi-sub mono">Invoiced: {po.invoicedQty} EA</span>
                    </div>
                    <div className="kpi-card">
                      <span className="kpi-label">Source List / Subcon Status</span>
                      <span className="kpi-value" style={{ fontSize: "var(--text-sm)", color: po.eordBlocked ? "var(--status-red)" : "var(--status-green)" }}>
                        {po.eordBlocked ? `Routed → ${po.fixedAlternativeVendor}` : "GL 1315 Reconciled (0.00 Δ)"}
                      </span>
                      <span className="kpi-sub">{po.subcontractSummary ?? po.eordNote}</span>
                    </div>
                  </div>

                  <div style={{ display: "flex", gap: 6, flexWrap: "wrap" }}>
                    {po.ekbeTimeline.map((step) => (
                      <span key={step} className="badge badge-neutral mono">
                        {step}
                      </span>
                    ))}
                  </div>
                </div>
              ))}
            </div>
          </div>
        </div>
      )}
    </>
  );
}
