import { unitOptions } from "../../lib/stockUnits";
import React, { useEffect, useMemo, useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import {
  ArrowUpDown,
  CalendarClock,
  CheckCircle2,
  ClipboardCheck,
  Flame,
  LayoutGrid,
  ListChecks,
  Moon,
  PackageCheck,
  Play,
  Plus,
  Printer,
  QrCode,
  RefreshCw,
  RotateCcw,
  Search,
  Split,
  Square,
  Table2,
  Trash2,
  Wrench,
  XCircle,
} from "lucide-react";
import { bomcadApi, BomcadApiError, formatApiError } from "../../api/client";
import { invalidateProduction } from "../../api/invalidateWorkOrders";
import { remainingUnits } from "./productionReceipt";
import { useQueryErrorToast } from "../../api/useQueryErrorToast";
import { DrawerModal } from "../../components/DrawerModal";
import { RowActionMenu, type RowActionItem } from "../../components/RowActionMenu";
import { WoReleaseModal, type WoReleaseModalJob } from "./WoReleaseModal";
import {
  formatMoney,
  formatShortDate,
  parseDecimal,
  todayIsoDate,
  triggerBlobDownload,
  countOf,
} from "../../lib/format";
import { formatStatusLabel } from "../../lib/enumLabels";
import { consumeNavHint, emitNavHints, useNavHintListener } from "../../lib/navHints";
import { usePageAddress } from "../../lib/usePageAddress";
import { hasNativeBarcodeScanner, scanBarcodeNative } from "../../lib/nativeBridge";
import { isHanaSandboxTenant } from "../../data/hanaSandboxData";
import { getProfileConfig } from "../../lib/profiles";
import { useAppState, useCapabilities } from "../../state/AppStateContext";
import type {
  ClockAction,
  ItemRecord,
  MesExecutionDto,
  PlantRecord,
  RoutingRecord,
  WorkOrderComponentAvailability,
  WorkOrderComponentRecord,
} from "../../types/domain";

type ClockPhase = "setup" | "run" | "unattended_spindle";
type WoPriority = "normal" | "high" | "rush";
type WoViewMode = "cards" | "table";
type WoFilterPill = "all" | "rush" | "missing_parts" | "running" | "paused" | "released" | "planned" | "overdue" | "on_hold";
type WoSortMode = "due_asc" | "due_desc" | "priority";

interface KitComponent extends WorkOrderComponentRecord {
  available?: number;
  reservedAhead?: number;
  firstOrder?: string;
}

interface MesJob {
  workOrderId: string;
  partId: string;
  revision: string;
  salesOrderId?: string;
  plantId: string;
  startDate: string;
  dueDate: string;
  rawStatus: string;
  priority: WoPriority;
  isRush: boolean;
  components: KitComponent[];
  opSeq: string;
  routingStepSeq: number;
  station: string;
  operator: string;
  status: "Running" | "Paused" | "Idle" | "QA Hold" | "Completed" | "Cancelled";
  phase: ClockPhase;
  goodQty: number;
  scrapQty: number;
  targetQty: number;
  remakeQty?: number;
  workInProcess?: string;
  actualLabor: string;
  actualMaterial: string;
  actualOverhead: string;
  actualOutside: string;
  actualScrap: string;
  quotedTotal?: string;
}

function remainingOn(job: MesJob) {
  return remainingUnits(job.targetQty, job.goodQty, job.scrapQty, job.remakeQty ?? 0);
}

function jobCosts(job: MesJob, sheet?: Record<string, unknown>) {
  const material = parseDecimal(String(sheet?.actual_material_cost ?? job.actualMaterial));
  const labor = parseDecimal(String(sheet?.actual_total_labor_cost ?? job.actualLabor));
  const overhead = parseDecimal(String(sheet?.actual_machine_overhead_cost ?? job.actualOverhead));
  const outside = parseDecimal(String(sheet?.outside_processing_cost ?? job.actualOutside));
  const scrap = parseDecimal(String(sheet?.scrap_cost ?? job.actualScrap));
  const direct = material + labor + overhead + outside;
  const total = parseDecimal(String(sheet?.actual_total_cost ?? (direct || scrap)));
  const complete = parseDecimal(String(sheet?.qty_completed ?? job.goodQty));
  const basis = complete || job.targetQty;
  const unit = sheet?.actual_unit_cost ?? (basis ? total / basis : null);
  return { material, labor, overhead, outside, scrap, total, unit, started: complete > 0 || total > 0 };
}

interface ComponentDraftRow {
  part_id: string;
  description: string;
  qty_required: string;
  qty_issued: string;
  unit: string;
}


function addDaysIso(isoDate: string, days: number): string {
  const base = isoDate && /^\d{4}-\d{2}-\d{2}$/.test(isoDate) ? new Date(`${isoDate}T00:00:00Z`) : new Date();
  base.setUTCDate(base.getUTCDate() + days);
  return base.toISOString().slice(0, 10);
}

function extractStockBucketKind(bucketRaw: unknown): string {
  if (typeof bucketRaw === "string") return bucketRaw.trim().toLowerCase();
  if (bucketRaw && typeof bucketRaw === "object") {
    return String((bucketRaw as Record<string, unknown>).kind ?? "unrestricted")
      .trim()
      .toLowerCase();
  }
  return "unrestricted";
}

function resolvePlantWarehousesForJob(
  positions: Array<Record<string, unknown>>,
  job: MesJob,
): { warehouses: string[]; defaultLocation: string } {
  const targetPlant = job.plantId.trim().toLowerCase();
  if (!targetPlant || positions.length === 0) {
    return { warehouses: [], defaultLocation: "" };
  }

  const unissuedParts = new Set(
    job.components
      .filter((c) => parseDecimal(c.qty_required) - parseDecimal(c.qty_issued ?? "0") > 0)
      .map((c) => c.part_id.trim().toLowerCase())
      .filter(Boolean),
  );

  const stats = new Map<
    string,
    {
      isUnrestricted: boolean;
      hasPositiveStock: boolean;
      matchedComponents: Set<string>;
      stockedCount: number;
      nonTransit: boolean;
    }
  >();

  for (const pos of positions) {
    const plant = String(pos.plant ?? pos.plant_id ?? "").trim().toLowerCase();
    if (plant !== targetPlant) continue;
    const sloc = String(pos.storage_location ?? pos.sloc ?? "").trim();
    if (!sloc) continue;
    const bucket = extractStockBucketKind(pos.bucket);
    const isInTransit = bucket === "in_transit" || bucket === "intransit";
    const isUnrestricted = bucket === "unrestricted";
    const onHand = parseDecimal(String(pos.on_hand ?? "0"));
    const reserved = parseDecimal(String(pos.reserved ?? "0"));
    const avail =
      pos.available !== undefined ? parseDecimal(String(pos.available)) : Math.max(0, onHand - reserved);
    const hasPositive = isUnrestricted && (avail > 0 || onHand > 0);
    const partKey = String(pos.part_id ?? "").trim().toLowerCase();

    const entry = stats.get(sloc) ?? {
      isUnrestricted: false,
      hasPositiveStock: false,
      matchedComponents: new Set<string>(),
      stockedCount: 0,
      nonTransit: false,
    };
    if (!isInTransit) entry.nonTransit = true;
    if (isUnrestricted) entry.isUnrestricted = true;
    if (hasPositive) {
      entry.hasPositiveStock = true;
      entry.stockedCount += 1;
      if (partKey && unissuedParts.has(partKey)) {
        entry.matchedComponents.add(partKey);
      }
    }
    stats.set(sloc, entry);
  }

  const ranked = Array.from(stats.entries())
    .filter(([, meta]) => meta.nonTransit)
    .sort(([locA, a], [locB, b]) => {
      if (a.hasPositiveStock !== b.hasPositiveStock) return a.hasPositiveStock ? -1 : 1;
      if (a.matchedComponents.size !== b.matchedComponents.size) {
        return b.matchedComponents.size - a.matchedComponents.size;
      }
      if (a.stockedCount !== b.stockedCount) return b.stockedCount - a.stockedCount;
      if (a.isUnrestricted !== b.isUnrestricted) return a.isUnrestricted ? -1 : 1;
      return locA.localeCompare(locB);
    });

  const warehouses = ranked.map(([loc]) => loc);
  const preferredUnrestricted = ranked.find(([, meta]) => meta.isUnrestricted);
  const defaultLocation = preferredUnrestricted?.[0] ?? warehouses[0] ?? "";
  return { warehouses, defaultLocation };
}

function resolveItemRevision(item: ItemRecord | undefined | null): string {
  const rec = item as (ItemRecord & { current_revision?: string; revision?: string }) | undefined | null;
  const rev = (rec?.current_revision ?? rec?.revision ?? "").trim();
  return rev || "A";
}

const INITIAL_JOBS: MesJob[] = [
  {
    workOrderId: "WO-8821",
    partId: "PRT-MNT-401",
    revision: "C",
    salesOrderId: "SO-2026-041",
    plantId: "US01-01",
    startDate: "2026-05-12",
    dueDate: "2026-05-18",
    rawStatus: "in_progress",
    priority: "normal",
    isRush: false,
    components: [
      { part_id: "RAW-AL6061-4X2", description: "6061-T6 Aluminum Flat Bar", qty_required: "12", qty_issued: "12", unit: "ea" },
      { part_id: "PRT-BRG-6004", description: "Deep-Groove Ball Bearing 6004-2RS", qty_required: "24", qty_issued: "24", unit: "ea" },
    ],
    opSeq: "OP10 · Rough & Finish Mill",
    routingStepSeq: 10,
    station: "WC-HAAS-VF4",
    operator: "O. Miller",
    status: "Running",
    phase: "run",
    goodQty: 9,
    scrapQty: 0,
    targetQty: 12,
    actualLabor: "420.00",
    actualMaterial: "684.00",
    actualOverhead: "315.00",
    actualOutside: "0.00",
    actualScrap: "0.00",
    quotedTotal: "2150.00",
  },
  {
    workOrderId: "WO-8824",
    partId: "PRT-SHF-405",
    revision: "D",
    salesOrderId: "SO-2026-044",
    plantId: "US01-01",
    startDate: "2026-05-11",
    dueDate: "2026-05-16",
    rawStatus: "on_hold",
    priority: "rush",
    isRush: true,
    components: [
      { part_id: "BAR-174PH-175", description: "17-4PH Stainless Round Bar", qty_required: "15", qty_issued: "15", unit: "ea" },
    ],
    opSeq: "OP20 · OD Grind & Inspect",
    routingStepSeq: 20,
    station: "WC-DMG-NLX",
    operator: "M. Alvarez",
    status: "QA Hold",
    phase: "setup",
    goodQty: 14,
    scrapQty: 1,
    targetQty: 15,
    actualLabor: "510.00",
    actualMaterial: "1120.00",
    actualOverhead: "390.00",
    actualOutside: "0.00",
    actualScrap: "85.00",
    quotedTotal: "2850.00",
  },
];

function formatPhaseLabel(phase: ClockPhase): string {
  if (phase === "setup") return "Setup";
  if (phase === "unattended_spindle") return "Unattended";
  return "Run";
}

function normalizePhase(raw: unknown): ClockPhase {
  const s = String(raw ?? "").toLowerCase();
  if (s.includes("unattended")) return "unattended_spindle";
  if (s.includes("setup")) return "setup";
  return "run";
}

function normalizePriority(rawPriority: unknown, rawRush: unknown): { priority: WoPriority; isRush: boolean } {
  const p = String(rawPriority ?? "normal").trim().toLowerCase();
  if (Boolean(rawRush) || p === "rush") {
    return { priority: "rush", isRush: true };
  }
  if (p === "high") {
    return { priority: "high", isRush: false };
  }
  return { priority: "normal", isRush: false };
}

function normalizeComponents(raw: unknown): KitComponent[] {
  if (!Array.isArray(raw)) return [];
  return (raw as Array<Record<string, unknown>>)
    .filter((c) => c && typeof c === "object" && String(c.part_id ?? c.item_id ?? "").trim().length > 0)
    .map((c) => ({
      part_id: String(c.part_id ?? c.item_id ?? ""),
      description: String(c.description ?? c.part_id ?? c.item_id ?? ""),
      qty_required: String(c.qty_required ?? c.qty ?? "1"),
      qty_issued: String(c.qty_issued ?? "0"),
      unit: String(c.unit ?? "ea"),
      available: c.available == null ? undefined : parseDecimal(String(c.available)),
      reservedAhead: parseDecimal(String(c.reserved_ahead ?? "0")),
      firstOrder: c.first_order ? String(c.first_order) : undefined,
    }));
}

function normalizeJobStatus(woStatus: unknown, execStatus?: unknown): MesJob["status"] {
  const s = String(woStatus ?? "").toLowerCase();
  if (s === "cancelled" || s === "canceled") return "Cancelled";
  if (s === "completed" || s === "closed") return "Completed";
  if (s === "on_hold" || s.includes("hold")) return "QA Hold";

  switch (execStatus) {
    case "blocked_by_ncr": return "QA Hold";
    case "running": return "Running";
    case "paused": return "Paused";
  }
  return "Idle";
}

function resolveWorkOrderStation(
  d: Record<string, unknown>,
  exec: MesExecutionDto | undefined,
  routingStepSeq: number,
  routings: RoutingRecord[],
): string {
  const clean = (v: unknown): string => (typeof v === "string" ? v.trim() : "");
  const execStation = clean(exec?.station_id);
  if (execStation) return execStation;

  const overrides =
    d.work_center_overrides && typeof d.work_center_overrides === "object"
      ? (d.work_center_overrides as Record<string, unknown>)
      : d.op_work_center_overrides && typeof d.op_work_center_overrides === "object"
        ? (d.op_work_center_overrides as Record<string, unknown>)
        : null;
  if (overrides) {
    const bySeq = clean(overrides[String(routingStepSeq)]);
    if (bySeq) return bySeq;
    const firstOverride = Object.values(overrides).map(clean).find(Boolean);
    if (firstOverride) return firstOverride;
  }

  const directWc =
    clean(d.dispatched_work_center_id) ||
    clean(d.work_center_id) ||
    clean(d.station_id);
  if (directWc) return directWc;

  const rawOps = Array.isArray(d.operations)
    ? (d.operations as Array<Record<string, unknown>>)
    : Array.isArray(d.routing_ops)
      ? (d.routing_ops as Array<Record<string, unknown>>)
      : [];
  if (rawOps.length > 0) {
    const matchingOp =
      rawOps.find((o) => Number(o.op_seq ?? o.seq) === routingStepSeq) ?? rawOps[0];
    const opWc = clean(matchingOp?.work_center_id) || clean(matchingOp?.station_id);
    if (opWc) return opWc;
  }

  const routingId = clean(d.routing_id);
  const partId = clean(d.item_id) || clean(d.part_id);
  const plantId = clean(d.plant_id) || clean(d.plant);
  const revision = clean(d.revision);

  const matchedRouting =
    (routingId ? routings.find((r) => r.id === routingId) : undefined) ??
    (partId && plantId && revision
      ? routings.find(
          (r) => r.item_id === partId && r.plant_id === plantId && r.revision === revision,
        )
      : undefined) ??
    (partId && plantId
      ? routings.find((r) => r.item_id === partId && r.plant_id === plantId)
      : undefined) ??
    (partId ? routings.find((r) => r.item_id === partId) : undefined);

  if (matchedRouting && Array.isArray(matchedRouting.ops) && matchedRouting.ops.length > 0) {
    const op =
      matchedRouting.ops.find((o) => o.op_seq === routingStepSeq) ?? matchedRouting.ops[0];
    const rtWc = clean(op?.work_center_id);
    if (rtWc) return rtWc;
  }

  return "";
}

function mapLiveWorkOrdersToJobs(
  items: Array<{ id: string; version: number; archived: boolean; data: Record<string, unknown> }>,
  executions: MesExecutionDto[],
  operatorFallback: string,
  routings: RoutingRecord[] = [],
): MesJob[] {
  const execByWo = new Map<string, MesExecutionDto>();
  for (const ex of executions) {
    if (ex.work_order_id) {
      execByWo.set(ex.work_order_id, ex);
    }
  }

  return items
    .filter((item) => !item.archived)
    .map((item) => {
      const d = item.data ?? {};
      const woId = String(d.id ?? item.id);
      const exec = execByWo.get(woId);
      const plantId = String(d.plant_id ?? d.plant ?? "US01-01");
      const routingStepSeq = Number(exec?.routing_step_seq ?? 10) || 10;
      const station = resolveWorkOrderStation(d, exec, routingStepSeq, routings);
      const phase = normalizePhase(exec?.phase ?? (d.status === "in_progress" ? "run" : "setup"));
      const rawStatus = String(d.status ?? "released").toLowerCase();
      const status = normalizeJobStatus(rawStatus, exec?.status);
      const { priority, isRush } = normalizePriority(d.priority, d.is_rush);

      const rawSalesOrderId = d.sales_order_id ?? d.so_id ?? d.pegged_sales_order_id;
      const salesOrderId =
        typeof rawSalesOrderId === "string" && rawSalesOrderId.trim().length > 0
          ? rawSalesOrderId.trim()
          : undefined;

      return {
        workOrderId: woId,
        partId: String(d.item_id ?? d.part_id ?? "PART"),
        revision: String(d.revision ?? "A"),
        salesOrderId,
        plantId,
        startDate: String(d.start_date ?? d.planned_start ?? ""),
        dueDate: String(d.due_date ?? d.planned_due ?? ""),
        rawStatus,
        priority,
        isRush,
        components: normalizeComponents(d.components),
        opSeq: `OP${routingStepSeq} · ${String(d.routing_id ?? `RT-${String(d.item_id ?? woId)}`)}`,
        routingStepSeq,
        station,
        operator: String(exec?.operator_id ?? operatorFallback),
        status,
        phase,
        goodQty: parseDecimal(String(d.qty_completed ?? d.completed_qty ?? exec?.good_qty ?? "0")),
        scrapQty: parseDecimal(String(d.qty_scrapped ?? d.scrapped_qty ?? exec?.scrap_qty ?? "0")),
        remakeQty: parseDecimal(String(d.qty_remake ?? "0")),
        targetQty: parseDecimal(
          String(
            d.qty_ordered ??
              (d.planned_qty && typeof d.planned_qty === "object"
                ? (d.planned_qty as { value?: string }).value
                : d.planned_qty) ??
              "1",
          ),
        ),
        workInProcess: d.wip_balance != null ? String(d.wip_balance) : undefined,
        actualLabor: String(d.actual_labor_cost ?? d.wip_labor_cost ?? "0.00"),
        actualMaterial: String(d.actual_material_cost ?? d.wip_material_cost ?? "0.00"),
        actualOverhead: String(d.actual_overhead_cost ?? d.wip_machine_cost ?? "0.00"),
        actualOutside: String(d.actual_outside_cost ?? "0.00"),
        actualScrap: String(d.actual_scrap_cost ?? d.wip_scrapped_cost ?? "0.00"),
        quotedTotal: d.quoted_total !== undefined && d.quoted_total !== null ? String(d.quoted_total) : undefined,
      };
    });
}

const READINESS_SIGNAL: Record<string, string> = {
  "badge-green": "ok",
  "badge-amber": "warn",
  "badge-red": "err",
};

export function ShopFloorMesView() {
  const {
    activeTenant,
    activeTenantProfile,
    hanaMeta,
    tenants,
    authUser,
    isLiveServerConnected,
    liveAuthenticated,
    navigate,
    inspect,
    pushToast,
    reportApiError,
  } = useAppState();
  const showHanaCodes = useMemo(
    () =>
      getProfileConfig(activeTenantProfile, {
        isLive: isLiveServerConnected,
        hasHanaSandbox: hanaMeta.active,
        isOfflineHanaTenant: isHanaSandboxTenant(activeTenant),
      }).showHanaTabs,
    [activeTenantProfile, isLiveServerConnected, hanaMeta.active, activeTenant],
  );
  const caps = useCapabilities();
  const canReleaseProduction = !isLiveServerConnected || caps.can_release_production;
  const canPostStock = !isLiveServerConnected || caps.can_post_stock;
  const canEditPlanning = !isLiveServerConnected || caps.can_edit_planning_params || caps.can_release_production;
  const queryClient = useQueryClient();

  const activeTenantObj = useMemo(
    () => tenants.find((t) => t.slug === activeTenant),
    [tenants, activeTenant],
  );
  const activeCompany = activeTenantObj?.companies?.[0] ?? "US01";
  const operatorLabel = authUser?.display_name ?? authUser?.email ?? "Shop Operator";

  const [previewJobs, setPreviewJobs] = useState<MesJob[]>(INITIAL_JOBS);
  const [selectedWo, setSelectedWo] = useState<string>("");
  usePageAddress(activeTenant, selectedWo ? "#operations/mes/" + encodeURIComponent(selectedWo) : undefined);

  // View mode and work order table controls
  const [viewMode, setViewMode] = useState<WoViewMode>("table");
  const [cohvFilter, setCohvFilter] = useState<WoFilterPill>("all");
  const [cohvSearch, setCohvSearch] = useState("");
  const [cohvSort, setCohvSort] = useState<WoSortMode>("due_asc");
  const [selectedCohvIds, setSelectedCohvIds] = useState<Set<string>>(new Set());
  const [bulkBusy, setBulkBusy] = useState(false);
  const [bulkReschedOpen, setBulkReschedOpen] = useState(false);
  const [bulkReschedDueDate, setBulkReschedDueDate] = useState(() => addDaysIso(todayIsoDate(), 7));
  const [bulkReschedReason, setBulkReschedReason] = useState("Bulk schedule adjustment");

  // Release & Missing-Parts Check modal (`GET /availability` + `POST /release`)
  const [releasingJob, setReleasingJob] = useState<WoReleaseModalJob | null>(null);

  useNavHintListener(() => {
    const modeHint = consumeNavHint("bomcad.mes.viewMode");
    if (modeHint === "table" || modeHint === "cards") {
      setViewMode(modeHint);
    }
    const orderHint = consumeNavHint("bomcad.mes.focusWorkOrderId");
    const shortHint = consumeNavHint("bomcad.mes.focusWoId");
    const focusId = orderHint ?? shortHint;
    if (focusId) {
      setSelectedWo(focusId);
      setSelectedCohvIds(new Set());
      setCohvFilter("all");
      setCohvSearch(focusId);
    }
  });

  // MES Complete Op modal
  const [completingJob, setCompletingJob] = useState<MesJob | null>(null);
  const [completeGoodQty, setCompleteGoodQty] = useState("1");
  const [completeScrapQty, setCompleteScrapQty] = useState("0");
  const [completeOpSeq, setCompleteOpSeq] = useState("10");

  // Modal: + New Work Order (`POST /ops/work-orders`)
  const [newWoOpen, setNewWoOpen] = useState(false);
  const [newWoPartId, setNewWoPartId] = useState("");
  const [newWoRevision, setNewWoRevision] = useState("A");
  const [newWoQty, setNewWoQty] = useState("10");
  const [newWoPlantId, setNewWoPlantId] = useState("");
  const [newWoStartDate, setNewWoStartDate] = useState(() => todayIsoDate());
  const [newWoDueDate, setNewWoDueDate] = useState(() => addDaysIso(todayIsoDate(), 7));
  const [newWoPriority, setNewWoPriority] = useState<WoPriority>("normal");
  const [newWoIsRush, setNewWoIsRush] = useState(false);
  const [newWoAutoRelease, setNewWoAutoRelease] = useState(false);
  const [submittingNewWo, setSubmittingNewWo] = useState(false);

  // Modal: Kit / Issue Material (`POST /ops/work-orders/{id}/kit`)
  const [kittingJob, setKittingJob] = useState<MesJob | null>(null);
  const [kitWarehouse, setKitWarehouse] = useState("");
  const [kitWarehouseTouched, setKitWarehouseTouched] = useState(false);

  // Modal: Edit components and priority (`PUT /ops/work-orders/{id}/components`)
  const [editingCompJob, setEditingCompJob] = useState<MesJob | null>(null);
  const [compDrafts, setCompDrafts] = useState<ComponentDraftRow[]>([]);
  const [compPriority, setCompPriority] = useState<WoPriority>("normal");
  const [compIsRush, setCompIsRush] = useState(false);
  const [submittingComps, setSubmittingComps] = useState(false);

  // Modal: Confirm Work Order Operation (`POST /ops/work-orders/{id}/confirm`)
  const [confirmingWoJob, setConfirmingWoJob] = useState<MesJob | null>(null);
  const [confirmSeq, setConfirmSeq] = useState("10");
  const [confirmGoodQty, setConfirmGoodQty] = useState("1");
  const [confirmScrapQty, setConfirmScrapQty] = useState("0");
  const [confirmSetupMin, setConfirmSetupMin] = useState("15");
  const [confirmRunMin, setConfirmRunMin] = useState("30");
  const [submittingConfirm, setSubmittingConfirm] = useState(false);

  // Modal: Complete Work Order FG Receipt (`POST /ops/work-orders/{id}/complete`)
  const [completingWoJob, setCompletingWoJob] = useState<MesJob | null>(null);
  const [woCompleteGoodQty, setWoCompleteGoodQty] = useState("1");
  const [woCompleteScrapQty, setWoCompleteScrapQty] = useState("0");
  const [woCompleteSloc, setWoCompleteSloc] = useState("MAIN");
  const [woCompleteClose, setWoCompleteClose] = useState(true);
  const [woCompleteSerials, setWoCompleteSerials] = useState("");
  const [submittingWoComplete, setSubmittingWoComplete] = useState(false);

  // Modal: Reschedule Work Order (`POST /ops/work-orders/{id}/reschedule`)
  const [reschedulingJob, setReschedulingJob] = useState<MesJob | null>(null);
  const [reschedStartDate, setReschedStartDate] = useState("");
  const [reschedDueDate, setReschedDueDate] = useState("");
  const [reschedReason, setReschedReason] = useState("Shop schedule update");
  const [submittingResched, setSubmittingResched] = useState(false);

  // Modal: Cancel Work Order (`POST /ops/work-orders/{id}/cancel`)
  const [cancellingJob, setCancellingJob] = useState<MesJob | null>(null);
  const [cancelReason, setCancelReason] = useState("Customer cancelled or superseded");
  const [submittingCancel, setSubmittingCancel] = useState(false);

  // Modal: Split Work Order (`POST /ops/work-orders/{id}/split`)
  const [splittingWoJob, setSplittingWoJob] = useState<MesJob | null>(null);
  const [splitWoQty, setSplitWoQty] = useState("1");
  const [splitWoIsRush, setSplitWoIsRush] = useState(true);
  const [splitWoDueDate, setSplitWoDueDate] = useState("");
  const [splitWoReason, setSplitWoReason] = useState("Expedite partial lot");
  const [submittingWoSplit, setSubmittingWoSplit] = useState(false);

  const [busyActionWoId, setBusyActionWoId] = useState<string | null>(null);
  const [togglingRushWoId, setTogglingRushWoId] = useState<string | null>(null);
  const [downloadingPickListWoId, setDownloadingPickListWoId] = useState<string | null>(null);

  const workOrdersQuery = useQuery({
    queryKey: ["master", activeTenant, "work-orders"],
    queryFn: () => bomcadApi.listMaster(activeTenant, "work-orders", { include_archived: false }),
    enabled: liveAuthenticated,
    retry: false,
  });

  const opsWorkOrdersQuery = useQuery({
    queryKey: ["ops-work-orders", activeTenant],
    queryFn: () => bomcadApi.listWorkOrders(activeTenant, { company: activeCompany }),
    enabled: liveAuthenticated,
    retry: false,
  });

  const executionsQuery = useQuery({
    queryKey: ["mes-executions", activeTenant],
    queryFn: () => bomcadApi.listMesExecutions(activeTenant, { company: activeCompany }),
    enabled: liveAuthenticated,
    retry: false,
  });

  const itemsQuery = useQuery({
    queryKey: ["master", activeTenant, "items"],
    queryFn: () => bomcadApi.listMaster<ItemRecord>(activeTenant, "items", { include_archived: false }),
    enabled: liveAuthenticated,
    retry: false,
  });

  const plantsQuery = useQuery({
    queryKey: ["master", activeTenant, "plants"],
    queryFn: () => bomcadApi.listMaster<PlantRecord>(activeTenant, "plants", { include_archived: false }),
    enabled: liveAuthenticated,
    retry: false,
  });

  const routingsQuery = useQuery({
    queryKey: ["master", activeTenant, "routings"],
    queryFn: () => bomcadApi.listMaster<RoutingRecord>(activeTenant, "routings", { include_archived: false }),
    enabled: liveAuthenticated,
    retry: false,
  });

  const ecosQuery = useQuery({
    queryKey: ["ecm-ecos", activeTenant],
    queryFn: () => bomcadApi.listEcos(activeTenant),
    enabled: liveAuthenticated,
    retry: false,
  });

  const ecoByPartId = useMemo(() => {
    const map = new Map<string, { ecoId: string; toRev: string; status: string; isClosed: boolean }>();
    const raw = (ecosQuery.data ?? {}) as Record<string, unknown>;
    const list = Array.isArray(raw.ecos) ? (raw.ecos as Array<Record<string, unknown>>) : [];
    for (const eco of list) {
      const status = String(eco.status ?? "").toLowerCase();
      if (status === "rejected" || status === "cancelled") continue;
      const partId = String(eco.part_id ?? "").trim();
      const ecoId = String(eco.eco_id ?? eco.id ?? "").trim();
      const toRev = String(eco.to_rev ?? "").trim();
      const isClosed = status === "implemented" || status === "closed";
      const existing = map.get(partId);
      if (partId && ecoId && (!existing || (existing.isClosed && !isClosed))) {
        map.set(partId, { ecoId, toRev, status, isClosed });
      }
    }
    return map;
  }, [ecosQuery.data]);

  useQueryErrorToast("work orders", workOrdersQuery.error, liveAuthenticated);
  useQueryErrorToast("work orders", opsWorkOrdersQuery.error, liveAuthenticated, {
    ignoreStatuses: [404, 405],
  });
  useQueryErrorToast("shop floor activity", executionsQuery.error, liveAuthenticated, {
    ignoreStatuses: [404, 405],
  });

  const itemsList = useMemo<ItemRecord[]>(
    () => (itemsQuery.data?.items ?? []).filter((i) => !i.archived).map((i) => i.data),
    [itemsQuery.data],
  );
  const plantsList = useMemo<PlantRecord[]>(
    () =>
      (plantsQuery.data?.items ?? [])
        .filter((p) => !p.archived)
        .map((p) => p.data)
        .sort((a, b) =>
          String(a.plant_id ?? "").localeCompare(String(b.plant_id ?? ""), undefined, {
            numeric: true,
            sensitivity: "base",
          }),
        ),
    [plantsQuery.data],
  );
  const routingsList = useMemo<RoutingRecord[]>(
    () => (routingsQuery.data?.items ?? []).filter((r) => !r.archived).map((r) => r.data),
    [routingsQuery.data],
  );
  const defaultPlantId = plantsList[0]?.plant_id ?? `${activeCompany}-01`;

  const resolveDefaultPlantForItem = (item: ItemRecord | undefined | null): string => {
    if (!item) return defaultPlantId;
    const mrpPlants = Object.keys(item.plant_mrp ?? {})
      .map((k) => k.trim())
      .filter(Boolean)
      .sort((a, b) => a.localeCompare(b, undefined, { numeric: true, sensitivity: "base" }));
    if (mrpPlants.length > 0) return mrpPlants[0];
    const routingPlants = Array.from(
      new Set(
        routingsList
          .filter((r) => r.item_id === item.id && r.plant_id?.trim())
          .map((r) => r.plant_id.trim()),
      ),
    ).sort((a, b) => a.localeCompare(b, undefined, { numeric: true, sensitivity: "base" }));
    return routingPlants[0] ?? defaultPlantId;
  };

  const newWoMatchedItem = useMemo(() => {
    const trimmed = newWoPartId.trim();
    if (!trimmed) return null;
    return itemsList.find((it) => it.id === trimmed || it.sku === trimmed) ?? null;
  }, [itemsList, newWoPartId]);

  const newWoPlantWarning = useMemo(() => {
    const plant = newWoPlantId.trim();
    if (!newWoMatchedItem || !plant) return null;
    const mrpMap = newWoMatchedItem.plant_mrp ?? {};
    const mrpPlants = Object.keys(mrpMap)
      .map((k) => k.trim())
      .filter(Boolean)
      .sort((a, b) => a.localeCompare(b, undefined, { numeric: true, sensitivity: "base" }));
    const hasPlantMrp = Object.prototype.hasOwnProperty.call(mrpMap, plant);
    const partRoutings = routingsList.filter((r) => r.item_id === newWoMatchedItem.id);
    const routingPlants = Array.from(
      new Set(partRoutings.map((r) => r.plant_id?.trim() ?? "").filter(Boolean)),
    ).sort((a, b) => a.localeCompare(b, undefined, { numeric: true, sensitivity: "base" }));
    const hasPlantRouting = routingPlants.includes(plant);

    if (hasPlantMrp && (partRoutings.length === 0 || hasPlantRouting)) {
      return null;
    }
    const configuredPlants = Array.from(
      new Set([...mrpPlants, ...routingPlants]),
    ).sort((a, b) => a.localeCompare(b, undefined, { numeric: true, sensitivity: "base" }));
    const missingDesc =
      !hasPlantMrp && !hasPlantRouting
        ? "no MRP view or routing"
        : !hasPlantMrp
          ? "no MRP view"
          : "no routing";
    return {
      plant,
      partId: newWoMatchedItem.id,
      missingDesc,
      configuredPlants,
    };
  }, [newWoMatchedItem, newWoPlantId, routingsList]);

  const jobs = useMemo<MesJob[]>(() => {
    if (!isLiveServerConnected) return previewJobs;
    const masterItems = workOrdersQuery.data?.items ?? [];
    const opsList = Array.isArray(opsWorkOrdersQuery.data?.work_orders)
      ? opsWorkOrdersQuery.data.work_orders
      : [];

    const opsById = new Map<string, Record<string, unknown>>();
    for (const wo of opsList) {
      const id = String(wo.id ?? "");
      if (id) opsById.set(id, wo);
    }

    const mergedItems: Array<{ id: string; version: number; archived: boolean; data: Record<string, unknown> }> = [];
    const seenIds = new Set<string>();

    for (const item of masterItems) {
      const id = String(item.data?.id ?? item.id);
      seenIds.add(id);
      const opsOverlay = opsById.get(id);
      mergedItems.push({
        ...item,
        data: opsOverlay ? { ...item.data, ...opsOverlay } : item.data,
      });
    }

    for (const wo of opsList) {
      const id = String(wo.id ?? "");
      if (!id || seenIds.has(id)) continue;
      mergedItems.push({
        id,
        version: 1,
        archived: false,
        data: wo,
      });
    }

    const execs = Array.isArray(executionsQuery.data?.executions) ? executionsQuery.data.executions : [];
    return mapLiveWorkOrdersToJobs(mergedItems, execs, operatorLabel, routingsList);
  }, [
    isLiveServerConnected,
    previewJobs,
    workOrdersQuery.data,
    opsWorkOrdersQuery.data,
    executionsQuery.data,
    routingsList,
    operatorLabel,
  ]);

  const selectedJob = useMemo(
    () => selectedWo ? jobs.find((j) => j.workOrderId === selectedWo) ?? null : jobs[0] ?? null,
    [jobs, selectedWo],
  );

  const costingFor = (id: string) => ({
    queryKey: ["wo-costing", activeTenant, id, activeCompany],
    queryFn: () => bomcadApi.getWorkOrderCosting(activeTenant, id, { company: activeCompany }),
    retry: false,
  });
  const costingQuery = useQuery({
    ...costingFor(selectedJob?.workOrderId ?? ""),
    enabled: liveAuthenticated && Boolean(selectedJob),
  });

  // Live availability inside Edit Components modal
  const editCompAvailabilityQuery = useQuery({
    queryKey: ["wo-availability", activeTenant, editingCompJob?.workOrderId ?? "", activeCompany],
    queryFn: () =>
      bomcadApi.getWorkOrderAvailability(activeTenant, editingCompJob!.workOrderId, activeCompany),
    enabled: liveAuthenticated && Boolean(editingCompJob?.workOrderId),
    retry: false,
  });

  const stockLedgerQuery = useQuery({
    queryKey: ["ledger-stock", activeTenant, activeCompany],
    queryFn: () => bomcadApi.getStockLedger(activeTenant, { company: activeCompany }),
    enabled: liveAuthenticated,
    retry: false,
  });

  const editCompAvailByPart = useMemo(() => {
    const map = new Map<string, WorkOrderComponentAvailability>();
    for (const c of editCompAvailabilityQuery.data?.components ?? []) {
      map.set(c.part_id, c);
    }
    return map;
  }, [editCompAvailabilityQuery.data]);

  const stockLedgerPositions = useMemo<Array<Record<string, unknown>>>(() => {
    const raw = stockLedgerQuery.data;
    return raw && Array.isArray(raw.positions) ? (raw.positions as Array<Record<string, unknown>>) : [];
  }, [stockLedgerQuery.data]);

  const kitWarehouseMeta = useMemo(
    () =>
      kittingJob
        ? resolvePlantWarehousesForJob(stockLedgerPositions, kittingJob)
        : { warehouses: [], defaultLocation: "" },
    [kittingJob, stockLedgerPositions],
  );

  useEffect(() => {
    if (!kittingJob || kitWarehouseTouched) return;
    if (!kitWarehouse && kitWarehouseMeta.defaultLocation) {
      setKitWarehouse(kitWarehouseMeta.defaultLocation);
    }
  }, [kittingJob, kitWarehouse, kitWarehouseTouched, kitWarehouseMeta.defaultLocation]);

  const stockKey = (plant: string, part: string) => JSON.stringify([plant, part]);
  const stockFallbackByPart = useMemo(() => {
    const map = new Map<string, { onHand: number; available: number }>();
    for (const pos of stockLedgerPositions) {
      const pid = String(pos.part_id ?? "").trim();
      if (!pid) continue;
      if (extractStockBucketKind(pos.bucket) !== "unrestricted") continue;
      const oh = parseDecimal(String(pos.on_hand ?? "0"));
      const res = parseDecimal(String(pos.reserved ?? "0"));
      const av = pos.available !== undefined ? parseDecimal(String(pos.available)) : Math.max(0, oh - res);
      const key = stockKey(String(pos.plant ?? pos.plant_id ?? "").trim(), pid);
      const prev = map.get(key) ?? { onHand: 0, available: 0 };
      map.set(key, { onHand: prev.onHand + oh, available: prev.available + Math.max(0, av) });
    }
    return map;
  }, [stockLedgerPositions]);

  const todayIso = todayIsoDate();

  const isJobClosedOrCancelled = (job: MesJob) =>
    job.rawStatus === "completed" ||
    job.rawStatus === "closed" ||
    job.rawStatus === "cancelled" ||
    job.status === "Completed" ||
    job.status === "Cancelled";

  const isJobPlanned = (job: MesJob) => job.rawStatus === "planned" || job.rawStatus === "draft";

  const isJobOverdue = (job: MesJob) =>
    !isJobClosedOrCancelled(job) && Boolean(job.dueDate) && job.dueDate < todayIso;

  const isJobFullyKitted = (job: MesJob) =>
    job.components.length > 0 &&
    job.components.every((c) => parseDecimal(c.qty_issued ?? "0") >= parseDecimal(c.qty_required));

  const nonInventoryItemIds = useMemo(() => {
    const set = new Set<string>();
    for (const item of itemsList) {
      const k = String(item.kind ?? "").toLowerCase();
      if (k === "service" || k === "non_inventory") {
        set.add(item.id);
      }
    }
    return set;
  }, [itemsList]);

  const getJobMissingComponentsCount = (job: MesJob): number => {
    if (job.components.length === 0 || isJobClosedOrCancelled(job) || isJobFullyKitted(job)) {
      return 0;
    }
    if (!isLiveServerConnected) return 0;
    let missing = 0;
    for (const c of job.components) {
      if (nonInventoryItemIds.has(c.part_id)) continue;
      const remaining = Math.max(0, parseDecimal(c.qty_required) - parseDecimal(c.qty_issued ?? "0"));
      if (remaining <= 0) continue;
      if (c.available == null && !stockLedgerQuery.data) continue;
      const avail = c.available ?? stockFallbackByPart.get(stockKey(job.plantId, c.part_id))?.available ?? 0;
      if (avail < remaining) missing += 1;
    }
    return missing;
  };

  const cohvCounts = useMemo(() => {
    return {
      all: jobs.length,
      rush: jobs.filter((j) => j.isRush).length,
      missing_parts: jobs.filter((j) => getJobMissingComponentsCount(j) > 0).length,
      running: jobs.filter((j) => j.status === "Running").length,
      paused: jobs.filter((j) => j.status === "Paused").length,
      released: jobs.filter((j) => j.status === "Idle" && j.rawStatus === "released").length,
      planned: jobs.filter((j) => isJobPlanned(j)).length,
      overdue: jobs.filter((j) => isJobOverdue(j)).length,
      on_hold: jobs.filter((j) => j.status === "QA Hold").length,
    };
  }, [jobs, todayIso, stockFallbackByPart, nonInventoryItemIds, isLiveServerConnected, stockLedgerQuery.data]);
  const manyJobs = jobs.length > 8;
  const woFilterChips: Array<[WoFilterPill, string, number]> = [
    ["all", "All", cohvCounts.all],
    ["rush", "Rush", cohvCounts.rush],
    ["missing_parts", "Missing parts", cohvCounts.missing_parts],
    ["running", "Running", cohvCounts.running],
    ["paused", "Paused", cohvCounts.paused],
    ["released", "Released", cohvCounts.released],
    ["planned", "Planned", cohvCounts.planned],
    ["overdue", "Overdue", cohvCounts.overdue],
    ["on_hold", "Quality hold", cohvCounts.on_hold],
  ];
  const narrowingFilters = woFilterChips.filter(([key, , count]) => key !== "all" && count > 0 && count < jobs.length).length;

  const filteredSortedCohvJobs = useMemo(() => {
    const q = cohvSearch.trim().toLowerCase();
    const filtered = jobs.filter((j) => {
      if (q) {
        const hay = `${j.workOrderId} ${j.partId} ${j.revision} ${j.salesOrderId ?? ""} ${j.priority} ${j.station} ${j.operator} ${j.opSeq}`.toLowerCase();
        if (!hay.includes(q)) return false;
      }
      switch (cohvFilter) {
        case "rush":
          return j.isRush;
        case "missing_parts":
          return getJobMissingComponentsCount(j) > 0;
        case "overdue":
          return isJobOverdue(j);
        case "running":
          return j.status === "Running";
        case "paused":
          return j.status === "Paused";
        case "released":
          return j.status === "Idle" && j.rawStatus === "released";
        case "planned":
          return isJobPlanned(j);
        case "on_hold":
          return j.status === "QA Hold";
        default:
          return true;
      }
    });
    const priorityRank = (j: MesJob) => (j.isRush ? 0 : j.priority === "high" ? 1 : 2);
    return [...filtered].sort((a, b) => {
      if (cohvSort === "priority") {
        const pd = priorityRank(a) - priorityRank(b);
        if (pd !== 0) return pd;
        return (a.dueDate || "9999-12-31").localeCompare(b.dueDate || "9999-12-31");
      }
      if (cohvSort === "due_desc") {
        return (b.dueDate || "0000-01-01").localeCompare(a.dueDate || "0000-01-01");
      }
      return (a.dueDate || "9999-12-31").localeCompare(b.dueDate || "9999-12-31");
    });
  }, [jobs, cohvFilter, cohvSearch, cohvSort, todayIso, stockFallbackByPart, nonInventoryItemIds, isLiveServerConnected, stockLedgerQuery.data]);

  const getDisplayWoStatus = (job: MesJob): { label: string; badgeClass: string; signalTone: string } => {
    if (isJobPlanned(job)) {
      return { label: formatStatusLabel("planned"), badgeClass: "badge-amber", signalTone: "warn" };
    }
    if (job.status === "Running") {
      return { label: "Running", badgeClass: "badge-green", signalTone: "ok" };
    }
    if (job.status === "Idle" && job.rawStatus === "in_progress") {
      return { label: "In progress", badgeClass: "badge-teal", signalTone: "run" };
    }
    if (job.status === "Paused") {
      return { label: "Paused", badgeClass: "badge-amber", signalTone: "warn" };
    }
    if (job.status === "QA Hold") {
      return { label: formatStatusLabel("on_hold"), badgeClass: "badge-red", signalTone: "err" };
    }
    if (job.status === "Cancelled") {
      return { label: formatStatusLabel("cancelled"), badgeClass: "badge-red", signalTone: "err" };
    }
    if (job.status === "Completed") {
      return { label: formatStatusLabel("completed"), badgeClass: "badge-blue", signalTone: "ok" };
    }
    if (job.rawStatus === "released") {
      return { label: formatStatusLabel("released"), badgeClass: "badge-teal", signalTone: "run" };
    }
    return { label: formatStatusLabel(job.rawStatus || job.status), badgeClass: "badge-neutral", signalTone: "neutral" };
  };

  const getComponentReadinessBadge = (job: MesJob): { label: string; badgeClass: string } => {
    if (job.components.length === 0) {
      return { label: "No bill of materials", badgeClass: "badge-neutral" };
    }
    if (isJobFullyKitted(job)) {
      return { label: "Kitted", badgeClass: "badge-green" };
    }
    const missingCount = getJobMissingComponentsCount(job);
    if (missingCount > 0) {
      return { label: `${missingCount} missing`, badgeClass: "badge-red" };
    }
    if (isLiveServerConnected && job.components.every((c) => c.available != null)) {
      return { label: "In stock", badgeClass: "badge-green" };
    }
    const fullyIssued = job.components.filter(
      (c) => parseDecimal(c.qty_issued ?? "0") >= parseDecimal(c.qty_required),
    ).length;
    if (fullyIssued > 0) {
      return { label: `${fullyIssued} of ${job.components.length} kitted`, badgeClass: "badge-amber" };
    }
    return { label: "Not kitted", badgeClass: isJobPlanned(job) ? "badge-amber" : "badge-neutral" };
  };

  const handleBulkReleaseSelected = async () => {
    const selectedJobs = filteredSortedCohvJobs.filter((j) => selectedCohvIds.has(j.workOrderId));
    const plannedSelected = selectedJobs.filter((j) => isJobPlanned(j));
    if (plannedSelected.length === 0) {
      pushToast({
        tone: "info",
        title: "No Planned work orders selected",
        detail: "Select one or more Planned work orders to bulk release.",
      });
      return;
    }
    setBulkBusy(true);
    let releasedCount = 0;
    let firstBlockedJob: MesJob | null = null;
    try {
      for (const job of plannedSelected) {
        if (isLiveServerConnected) {
          try {
            await bomcadApi.releaseWorkOrder(activeTenant, job.workOrderId, {
              company: activeCompany,
              release_date: todayIsoDate(),
              allow_missing_parts_override: false,
            });
            releasedCount += 1;
          } catch (err) {
            if (err instanceof BomcadApiError && err.code === "MISSING_PARTS") {
              if (!firstBlockedJob) firstBlockedJob = job;
            } else {
              reportApiError(`Bulk release ${job.workOrderId}`, err);
            }
          }
        } else {
          setPreviewJobs((prev) =>
            prev.map((j) => (j.workOrderId === job.workOrderId ? { ...j, rawStatus: "released" } : j)),
          );
          releasedCount += 1;
        }
      }
      if (releasedCount > 0 && isLiveServerConnected) {
        await invalidateLiveMes();
      }
      if (releasedCount > 0) {
        pushToast({
          tone: "ok",
          title: `Released ${countOf(releasedCount, "work order")}`,
          detail: firstBlockedJob
            ? `Opened missing-parts check for ${firstBlockedJob.workOrderId} which is short of stock.`
            : "Selected planned orders are now released to the shop floor.",
        });
      }
      if (firstBlockedJob) {
        setReleasingJob(firstBlockedJob);
      }
      setSelectedCohvIds(new Set());
    } finally {
      setBulkBusy(false);
    }
  };

  const handleBulkPrintTravelers = async () => {
    const selectedJobs = filteredSortedCohvJobs.filter((j) => selectedCohvIds.has(j.workOrderId));
    if (selectedJobs.length === 0) return;
    if (!isLiveServerConnected) {
      pushToast({
        tone: "info",
        title: `Traveler PDF preview for ${countOf(selectedJobs.length, "work order")}`,
        detail: "Connect to your workspace to download shop traveler PDFs.",
      });
      return;
    }
    setBulkBusy(true);
    let downloaded = 0;
    try {
      for (const job of selectedJobs) {
        try {
          const { blob, filename } = await bomcadApi.downloadTravelerPdf(activeTenant, {
            company: activeCompany,
            work_order_id: job.workOrderId,
          });
          triggerBlobDownload(blob, filename || `traveler-${job.workOrderId}.pdf`);
          downloaded += 1;
        } catch (err) {
          reportApiError(`Traveler PDF (${job.workOrderId})`, err);
        }
      }
      if (downloaded > 0) {
        pushToast({
          tone: "ok",
          title: `Downloaded ${countOf(downloaded, "traveler PDF")}`,
        });
      }
    } finally {
      setBulkBusy(false);
    }
  };

  const handleBulkRushSelected = async () => {
    const openSelected = filteredSortedCohvJobs.filter(
      (j) => selectedCohvIds.has(j.workOrderId) && !isJobClosedOrCancelled(j),
    );
    if (openSelected.length === 0) {
      pushToast({ tone: "info", title: "Select at least one open work order to mark Rush" });
      return;
    }
    setBulkBusy(true);
    let updated = 0;
    try {
      for (const job of openSelected) {
        if (isLiveServerConnected) {
          try {
            await bomcadApi.updateWorkOrderComponents(activeTenant, job.workOrderId, {
              company: activeCompany,
              priority: "rush",
              is_rush: true,
            });
            updated += 1;
          } catch (err) {
            reportApiError(`Mark Rush (${job.workOrderId})`, err);
          }
        } else {
          setPreviewJobs((prev) =>
            prev.map((j) =>
              j.workOrderId === job.workOrderId ? { ...j, isRush: true, priority: "rush" } : j,
            ),
          );
          updated += 1;
        }
      }
      if (updated > 0 && isLiveServerConnected) {
        await invalidateLiveMes();
      }
      if (updated > 0) {
        pushToast({
          tone: "ok",
          title: `Marked ${updated} work order${updated === 1 ? "" : "s"} as Rush`,
          detail: "The selected orders have rush priority. Their due dates are unchanged.",
        });
      }
      setSelectedCohvIds(new Set());
    } finally {
      setBulkBusy(false);
    }
  };

  const handleBulkRescheduleSubmit = async (e: React.FormEvent) => {
    e.preventDefault();
    const due = bulkReschedDueDate.trim();
    if (!due) {
      pushToast({ tone: "error", title: "Choose a target due date" });
      return;
    }
    const openSelected = filteredSortedCohvJobs.filter(
      (j) => selectedCohvIds.has(j.workOrderId) && !isJobClosedOrCancelled(j),
    );
    if (openSelected.length === 0) {
      setBulkReschedOpen(false);
      return;
    }
    setBulkBusy(true);
    let updated = 0;
    try {
      for (const job of openSelected) {
        if (isLiveServerConnected) {
          try {
            await bomcadApi.rescheduleWorkOrder(activeTenant, job.workOrderId, {
              company: activeCompany,
              start_date: job.startDate || undefined,
              due_date: due,
              reason: bulkReschedReason.trim() || "Bulk schedule adjustment",
            });
            updated += 1;
          } catch (err) {
            reportApiError(`Reschedule ${job.workOrderId}`, err);
          }
        } else {
          setPreviewJobs((prev) =>
            prev.map((j) => (j.workOrderId === job.workOrderId ? { ...j, dueDate: due } : j)),
          );
          updated += 1;
        }
      }
      if (updated > 0 && isLiveServerConnected) {
        await invalidateLiveMes();
      }
      if (updated > 0) {
        pushToast({
          tone: "ok",
          title: `Rescheduled ${updated} work order${updated === 1 ? "" : "s"}`,
          detail: `Updated due date to ${due}.`,
        });
      }
      setBulkReschedOpen(false);
      setSelectedCohvIds(new Set());
    } finally {
      setBulkBusy(false);
    }
  };

  useQueryErrorToast(
    `Job costing (${selectedJob?.workOrderId ?? ""})`,
    costingQuery.error,
    liveAuthenticated && Boolean(selectedJob?.workOrderId),
    { ignoreStatuses: [404] },
  );

  const invalidateLiveMes = async (woId?: string) => {
    await Promise.all([
      invalidateProduction(queryClient, activeTenant),
      queryClient.invalidateQueries({ queryKey: ["mes-executions", activeTenant] }),
      queryClient.invalidateQueries({ queryKey: ["mrp-cm25", activeTenant] }),
      queryClient.invalidateQueries({ queryKey: ["mrp-md04", activeTenant] }),
      queryClient.invalidateQueries({ queryKey: ["mrp-md07", activeTenant] }),
      queryClient.invalidateQueries({ queryKey: ["wo-availability", activeTenant] }),
      ...(woId
        ? [
            queryClient.invalidateQueries({ queryKey: ["wo-costing", activeTenant, woId] }),
          ]
        : []),
    ]);
  };

  const handleToggleWoRush = async (job: MesJob) => {
    const nextRush = !job.isRush;
    const nextPriority: WoPriority = nextRush ? "rush" : "normal";
    setTogglingRushWoId(job.workOrderId);
    try {
      if (isLiveServerConnected) {
        await bomcadApi.updateWorkOrderComponents(activeTenant, job.workOrderId, {
          company: activeCompany,
          priority: nextPriority,
          is_rush: nextRush,
        });
        await invalidateLiveMes(job.workOrderId);
      } else {
        setPreviewJobs((prev) =>
          prev.map((j) =>
            j.workOrderId === job.workOrderId
              ? { ...j, isRush: nextRush, priority: nextPriority }
              : j,
          ),
        );
      }
      pushToast({
        tone: "ok",
        title: nextRush
          ? `Marked ${job.workOrderId} as Rush`
          : `Cleared Rush priority on ${job.workOrderId}`,
        detail: nextRush
          ? `${job.targetQty} ${job.partId}${job.dueDate ? ` still due ${formatShortDate(job.dueDate)}` : ""}. Use Reschedule to change the date.`
          : "Returned to normal priority.",
      });
    } catch (err) {
      reportApiError(`Toggle Rush on ${job.workOrderId}`, err);
    } finally {
      setTogglingRushWoId(null);
    }
  };

  const handleDownloadPickListPdf = async (job: MesJob) => {
    if (!isLiveServerConnected) {
      pushToast({
        tone: "info",
        title: `Pick List PDF${showHanaCodes ? " (CO27)" : ""} preview for ${job.workOrderId}`,
        detail: "Connect to your workspace to download the shop-floor kitting pick sheet PDF.",
      });
      return;
    }
    setDownloadingPickListWoId(job.workOrderId);
    try {
      const { blob, filename } = await bomcadApi.downloadWorkOrderPickListPdf(
        activeTenant,
        job.workOrderId,
        { company: activeCompany },
      );
      triggerBlobDownload(blob, filename || `pick-list-${job.workOrderId}.pdf`);
      pushToast({
        tone: "ok",
        title: `Downloaded Pick List PDF for ${job.workOrderId}`,
      });
    } catch (err) {
      reportApiError(`Pick List PDF (${job.workOrderId})`, err);
    } finally {
      setDownloadingPickListWoId(null);
    }
  };

  const openSplitWoModal = (job: MesJob) => {
    const remaining = Math.max(1, job.targetQty - job.goodQty);
    const defaultSplit = Math.max(1, Math.floor(remaining / 2));
    setSplittingWoJob(job);
    setSplitWoQty(String(defaultSplit));
    setSplitWoIsRush(true);
    setSplitWoDueDate(job.dueDate || addDaysIso(todayIsoDate(), 3));
    setSplitWoReason("Expedite partial lot");
  };

  const handleSplitWoSubmit = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!splittingWoJob) return;
    const remaining = Math.max(0, splittingWoJob.targetQty - splittingWoJob.goodQty);
    const splitNum = parseDecimal(splitWoQty);
    if (splitNum <= 0 || splitNum >= remaining) {
      pushToast({
        tone: "error",
        title: "Invalid split quantity",
        detail: `Enter a quantity greater than 0 and less than remaining open quantity (${remaining}).`,
      });
      return;
    }
    setSubmittingWoSplit(true);
    try {
      if (isLiveServerConnected) {
        const res = await bomcadApi.splitWorkOrder(activeTenant, splittingWoJob.workOrderId, {
          company: activeCompany,
          split_qty: String(splitNum),
          new_is_rush: splitWoIsRush,
          new_priority: splitWoIsRush ? "rush" : splittingWoJob.priority,
          new_due_date: splitWoDueDate.trim() || undefined,
          reason: splitWoReason.trim() || undefined,
        });
        await invalidateLiveMes(splittingWoJob.workOrderId);
        const childId = res.child_work_order?.id ?? `${splittingWoJob.workOrderId}-S1`;
        pushToast({
          tone: "ok",
          title: `Split ${splittingWoJob.workOrderId} → created ${childId}`,
          detail: `${splitNum} EA moved to ${childId}${splitWoIsRush ? " (RUSH)" : ""}${
            splitWoDueDate ? ` · Due ${splitWoDueDate}` : ""
          }.`,
        });
      } else {
        const childId = `${splittingWoJob.workOrderId}-S1`;
        const childJob: MesJob = {
          ...splittingWoJob,
          workOrderId: childId,
          targetQty: splitNum,
          goodQty: 0,
          scrapQty: 0,
          isRush: splitWoIsRush,
          priority: splitWoIsRush ? "rush" : splittingWoJob.priority,
          dueDate: splitWoDueDate.trim() || splittingWoJob.dueDate,
        };
        setPreviewJobs((prev) => [
          childJob,
          ...prev.map((j) =>
            j.workOrderId === splittingWoJob.workOrderId
              ? { ...j, targetQty: Math.max(1, j.targetQty - splitNum) }
              : j,
          ),
        ]);
        pushToast({
          tone: "ok",
          title: `Split ${splittingWoJob.workOrderId} → created ${childId}`,
          detail: `${splitNum} EA moved to ${childId}${splitWoIsRush ? " (RUSH)" : ""}.`,
        });
      }
      setSplittingWoJob(null);
    } catch (err) {
      reportApiError(`Split ${splittingWoJob.workOrderId}`, err);
    } finally {
      setSubmittingWoSplit(false);
    }
  };

  // Work order creation and execution handlers

  const openNewWoModal = () => {
    const firstItem = itemsList[0];
    setNewWoPartId(firstItem?.id ?? "");
    setNewWoRevision(resolveItemRevision(firstItem));
    setNewWoQty("10");
    setNewWoPlantId(resolveDefaultPlantForItem(firstItem));
    const today = todayIsoDate();
    setNewWoStartDate(today);
    setNewWoDueDate(addDaysIso(today, 7));
    setNewWoPriority("normal");
    setNewWoIsRush(false);
    setNewWoAutoRelease(false);
    setNewWoOpen(true);
  };

  const handleCreateWorkOrder = async (e: React.FormEvent) => {
    e.preventDefault();
    const itemId = newWoPartId.trim();
    const qtyNum = parseDecimal(newWoQty);
    if (!itemId || qtyNum <= 0) {
      pushToast({ tone: "error", title: "Part ID and a positive quantity are required" });
      return;
    }
    const matchedItem = itemsList.find((it) => it.id === itemId || it.sku === itemId);
    const resolvedRevision = newWoRevision.trim() || resolveItemRevision(matchedItem);
    const effectiveRush = newWoIsRush || newWoPriority === "rush";
    const effectivePriority: WoPriority = effectiveRush ? "rush" : newWoPriority;
    const resolvedPlantId = newWoPlantId.trim() || defaultPlantId;
    const resolvedStartDate = newWoStartDate || todayIsoDate();
    const resolvedDueDate = newWoDueDate || addDaysIso(resolvedStartDate, 7);

    setSubmittingNewWo(true);
    try {
      if (isLiveServerConnected) {
        const res = await bomcadApi.createWorkOrder(activeTenant, {
          company: activeCompany,
          plant_id: resolvedPlantId,
          item_id: itemId,
          revision: resolvedRevision,
          qty_ordered: String(qtyNum),
          start_date: resolvedStartDate,
          due_date: resolvedDueDate,
          priority: effectivePriority,
          is_rush: effectiveRush,
          auto_release: newWoAutoRelease,
        });
        const rec = res.record as Record<string, unknown> | undefined;
        const wo = res.work_order as Record<string, unknown> | undefined;
        const createdId = String(rec?.id ?? wo?.id ?? "");
        const createdStatusRaw = String(
          rec?.status ?? wo?.status ?? (newWoAutoRelease ? "released" : "planned"),
        )
          .trim()
          .toLowerCase();
        const isCreatedReleased = createdStatusRaw === "released";
        await invalidateLiveMes(createdId);
        if (createdId) setSelectedWo(createdId);
        pushToast({
          tone: "ok",
          title: `Created ${isCreatedReleased ? "Released" : "Planned"} Work Order${createdId ? ` ${createdId}` : ""}${effectiveRush ? " (RUSH)" : ""}`,
          detail: isCreatedReleased
            ? `${qtyNum} EA of ${itemId} · Due ${resolvedDueDate} · Released to shop floor.`
            : `${qtyNum} EA of ${itemId} · Due ${resolvedDueDate} · Staged as Planned for missing-parts review.`,
        });
      } else {
        const woId = `WO-${String(Date.now()).slice(-4)}`;
        const created: MesJob = {
          workOrderId: woId,
          partId: itemId,
          revision: resolvedRevision,
          plantId: resolvedPlantId,
          startDate: resolvedStartDate,
          dueDate: resolvedDueDate,
          rawStatus: newWoAutoRelease ? "released" : "planned",
          priority: effectivePriority,
          isRush: effectiveRush,
          components: [],
          opSeq: `OP10 · Machining ${itemId}`,
          routingStepSeq: 10,
          station: "WC-HAAS-VF4",
          operator: operatorLabel,
          status: "Idle",
          phase: "setup",
          goodQty: 0,
          scrapQty: 0,
          targetQty: qtyNum,
          actualLabor: "0.00",
          actualMaterial: "0.00",
          actualOverhead: "0.00",
          actualOutside: "0.00",
          actualScrap: "0.00",
        };
        setPreviewJobs((prev) => [created, ...prev]);
        setSelectedWo(woId);
        pushToast({
          tone: "ok",
          title: `Created ${newWoAutoRelease ? "Released" : "Planned"} Work Order ${woId}${effectiveRush ? " (RUSH)" : ""}`,
          detail: newWoAutoRelease
            ? `${qtyNum} EA of ${itemId} · Due ${resolvedDueDate} · Released to shop floor.`
            : `${qtyNum} EA of ${itemId} · Due ${resolvedDueDate} · Staged as Planned for missing-parts review.`,
        });
      }
      setNewWoOpen(false);
    } catch (err) {
      if (
        isLiveServerConnected &&
        newWoAutoRelease &&
        err instanceof BomcadApiError &&
        (err.status === 409 || err.code === "MISSING_PARTS")
      ) {
        const details =
          err.details && typeof err.details === "object"
            ? (err.details as Record<string, unknown>)
            : null;
        const shortageWoId = String(
          details?.work_order_id ??
            details?.id ??
            (details?.record as Record<string, unknown> | undefined)?.id ??
            (details?.work_order as Record<string, unknown> | undefined)?.id ??
            "",
        ).trim();
        await invalidateLiveMes(shortageWoId || undefined);
        if (shortageWoId) {
          const rawComps = Array.isArray(details?.components)
            ? (details.components as Array<Record<string, unknown>>)
            : [];
          const components: WorkOrderComponentRecord[] = rawComps
            .filter((c) => c && typeof c === "object" && String(c.part_id ?? "").trim().length > 0)
            .map((c) => ({
              part_id: String(c.part_id),
              description: String(c.description ?? c.part_id),
              qty_required: String(c.qty_required ?? "0"),
              qty_issued: String(c.qty_issued ?? "0"),
              unit: String(c.unit ?? "ea"),
            }));
          setSelectedWo(shortageWoId);
          setNewWoOpen(false);
          setReleasingJob({
            workOrderId: shortageWoId,
            partId: itemId,
            targetQty: qtyNum,
            dueDate: resolvedDueDate,
            plantId: resolvedPlantId,
            components,
          });
          pushToast({
            tone: "warn",
            title: `Work Order ${shortageWoId} staged as Planned`,
            detail:
              err.message ||
              "Component shortages blocked immediate release. Review availability or confirm an override.",
          });
        } else {
          setNewWoAutoRelease(false);
          pushToast({
            tone: "warn",
            title: "Immediate release blocked by missing parts",
            detail:
              err.message ||
              "Leave immediate release unchecked to create this work order as Planned and review shortages.",
          });
        }
        return;
      }
      reportApiError("Create Work Order", err);
    } finally {
      setSubmittingNewWo(false);
    }
  };

  const openKitWoModal = (job: MesJob) => {
    const resolved = resolvePlantWarehousesForJob(stockLedgerPositions, job);
    setKittingJob(job);
    setKitWarehouse(resolved.defaultLocation);
    setKitWarehouseTouched(false);
  };

  const handleKitWorkOrder = async (job: MesJob, selectedWarehouse?: string) => {
    setBusyActionWoId(job.workOrderId);
    try {
      const unissuedLines = job.components
        .map((c) => ({
          item_id: c.part_id,
          rem: Math.max(0, parseDecimal(c.qty_required) - parseDecimal(c.qty_issued ?? "0")),
        }))
        .filter((l) => l.rem > 0)
        .map((l) => ({ item_id: l.item_id, qty: String(l.rem) }));

      const resolvedSloc =
        selectedWarehouse !== undefined
          ? selectedWarehouse.trim()
          : resolvePlantWarehousesForJob(stockLedgerPositions, job).defaultLocation;

      if (isLiveServerConnected) {
        await bomcadApi.kitWorkOrder(activeTenant, job.workOrderId, {
          company: activeCompany,
          posting_date: todayIsoDate(),
          ...(resolvedSloc ? { storage_location: resolvedSloc } : {}),
          ...(unissuedLines.length > 0 ? { lines: unissuedLines } : {}),
        });
        await invalidateLiveMes(job.workOrderId);
      } else {
        setPreviewJobs((prev) =>
          prev.map((j) =>
            j.workOrderId === job.workOrderId
              ? {
                  ...j,
                  rawStatus: "in_progress",
                  components: j.components.map((c) => ({ ...c, qty_issued: c.qty_required })),
                }
              : j,
          ),
        );
      }
      setKittingJob(null);
      const fromLabel = resolvedSloc ? `from ${resolvedSloc}` : "from plant stock";
      pushToast({
        tone: "ok",
        title: `Issued material kit to ${job.workOrderId}`,
        detail:
          unissuedLines.length > 0
            ? `${countOf(unissuedLines.length, "component line")} issued ${fromLabel} to WIP.`
            : `BOM reservations issued ${fromLabel} to WIP.`,
      });
    } catch (err) {
      reportApiError(`Kit ${job.workOrderId}`, err);
    } finally {
      setBusyActionWoId(null);
    }
  };

  const openEditComponentsModal = (job: MesJob) => {
    setEditingCompJob(job);
    setCompPriority(job.priority);
    setCompIsRush(job.isRush);
    setCompDrafts(
      job.components.length > 0
        ? job.components.map((c) => ({
            part_id: c.part_id,
            description: c.description || c.part_id,
            qty_required: c.qty_required,
            qty_issued: c.qty_issued ?? "0",
            unit: c.unit || "ea",
          }))
        : [],
    );
  };

  const handleSaveComponents = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!editingCompJob) return;
    const cleaned = compDrafts
      .filter((c) => c.part_id.trim().length > 0)
      .map((c) => ({
        part_id: c.part_id.trim(),
        description: c.description.trim() || c.part_id.trim(),
        qty_required: String(Math.max(0.0001, parseDecimal(c.qty_required) || 1)),
        qty_issued: String(Math.max(0, parseDecimal(c.qty_issued) || 0)),
        unit: (c.unit || "ea").toLowerCase(),
      }));
    const effectiveRush = compIsRush || compPriority === "rush";
    const effectivePriority: WoPriority = effectiveRush ? "rush" : compPriority;

    setSubmittingComps(true);
    try {
      if (isLiveServerConnected) {
        await bomcadApi.updateWorkOrderComponents(activeTenant, editingCompJob.workOrderId, {
          company: activeCompany,
          components: cleaned,
          priority: effectivePriority,
          is_rush: effectiveRush,
        });
        await invalidateLiveMes(editingCompJob.workOrderId);
      } else {
        setPreviewJobs((prev) =>
          prev.map((j) =>
            j.workOrderId === editingCompJob.workOrderId
              ? {
                  ...j,
                  components: cleaned,
                  priority: effectivePriority,
                  isRush: effectiveRush,
                }
              : j,
          ),
        );
      }
      pushToast({
        tone: "ok",
        title: `Updated components & priority for ${editingCompJob.workOrderId}`,
        detail: `${countOf(cleaned.length, "component line")}${effectiveRush ? " · Marked RUSH" : ""}.`,
      });
      setEditingCompJob(null);
    } catch (err) {
      reportApiError(`Edit components on ${editingCompJob.workOrderId}`, err);
    } finally {
      setSubmittingComps(false);
    }
  };

  const openConfirmWoModal = (job: MesJob) => {
    setConfirmingWoJob(job);
    setConfirmSeq(String(job.routingStepSeq || 10));
    setConfirmGoodQty(String(Math.max(1, job.targetQty - job.goodQty)));
    setConfirmScrapQty("0");
    setConfirmSetupMin("15");
    setConfirmRunMin("30");
  };

  const handleConfirmWoSubmit = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!confirmingWoJob) return;
    setSubmittingConfirm(true);
    try {
      const goodNum = Math.max(0, parseDecimal(confirmGoodQty));
      const scrapNum = Math.max(0, parseDecimal(confirmScrapQty));
      const seqNum = Math.max(1, Number.parseInt(confirmSeq, 10) || 10);
      if (isLiveServerConnected) {
        await bomcadApi.confirmWorkOrder(activeTenant, confirmingWoJob.workOrderId, {
          company: activeCompany,
          seq: seqNum,
          good_qty: String(goodNum),
          scrap_qty: String(scrapNum),
          actual_setup_minutes: confirmSetupMin.trim() || "0",
          actual_run_minutes: confirmRunMin.trim() || "0",
          confirmed_at: todayIsoDate(),
        });
        await invalidateLiveMes(confirmingWoJob.workOrderId);
      } else {
        setPreviewJobs((prev) =>
          prev.map((j) =>
            j.workOrderId === confirmingWoJob.workOrderId
              ? { ...j, goodQty: j.goodQty + goodNum, scrapQty: j.scrapQty + scrapNum }
              : j,
          ),
        );
      }
      pushToast({
        tone: "ok",
        title: `Confirmed Op ${seqNum} on ${confirmingWoJob.workOrderId}`,
        detail: `Recorded ${goodNum} good / ${scrapNum} scrap · Setup ${confirmSetupMin}m · Run ${confirmRunMin}m.`,
      });
      setConfirmingWoJob(null);
    } catch (err) {
      reportApiError(`Confirm ${confirmingWoJob.workOrderId}`, err);
    } finally {
      setSubmittingConfirm(false);
    }
  };

  const openCompleteWoModal = (job: MesJob) => {
    const resolved = resolvePlantWarehousesForJob(stockLedgerPositions, job);
    setCompletingWoJob(job);
    setWoCompleteGoodQty(String(remainingOn(job)));
    setWoCompleteScrapQty("0");
    setWoCompleteSloc(resolved.defaultLocation || "MAIN");
    setWoCompleteClose(true);
    setWoCompleteSerials("");
  };

  const handleCompleteWoSubmit = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!completingWoJob) return;
    const goodNum = parseDecimal(woCompleteGoodQty);
    const scrapNum = parseDecimal(woCompleteScrapQty);
    if (goodNum <= 0) {
      pushToast({ tone: "error", title: "Good quantity to complete must be positive" });
      return;
    }
    if (scrapNum < 0) {
      pushToast({ tone: "error", title: "Enter a scrap quantity of zero or more." });
      return;
    }
    const remaining = Number((remainingOn(completingWoJob) - goodNum - scrapNum).toFixed(6));
    if (remaining < 0) {
      pushToast({ tone: "error", title: "The finished and scrapped quantities exceed this work order." });
      return;
    }
    const serials = woCompleteSerials.split("\n").map((serial) => serial.trim()).filter(Boolean);
    if (serials.length > 0 && serials.length !== goodNum) {
      pushToast({
        tone: "error",
        title: `${countOf(serials.length, "serial number")} for ${countOf(goodNum, "good unit")}. Enter one per unit.`,
      });
      return;
    }
    const repeated = serials.find((serial, index) => serials.indexOf(serial) !== index);
    if (repeated) {
      pushToast({ tone: "error", title: `Serial number ${repeated} is entered twice. Each unit needs its own.` });
      return;
    }
    setSubmittingWoComplete(true);
    try {
      if (isLiveServerConnected) {
        await bomcadApi.completeWorkOrder(activeTenant, completingWoJob.workOrderId, {
          company: activeCompany,
          good_qty: String(goodNum),
          scrap_qty: String(scrapNum),
          completion_date: todayIsoDate(),
          storage_location: woCompleteSloc.trim() || "MAIN",
          close_when_complete: woCompleteClose,
          ...(serials.length > 0 ? { serials } : {}),
        });
        await invalidateLiveMes(completingWoJob.workOrderId);
      } else {
        setPreviewJobs((prev) =>
          prev.map((j) =>
            j.workOrderId === completingWoJob.workOrderId
              ? {
                  ...j,
                  rawStatus: remaining > 0 ? "in_progress" : "completed",
                  status: remaining > 0 ? j.status : "Completed",
                  goodQty: j.goodQty + goodNum,
                  scrapQty: j.scrapQty + scrapNum,
                }
              : j,
          ),
        );
      }
      pushToast({
        tone: "ok",
        title: `Received ${goodNum} of ${completingWoJob.partId}`,
        detail: remaining > 0 ? `${remaining} left on ${completingWoJob.workOrderId}.` : `${completingWoJob.workOrderId} complete.`,
      });
      setCompletingWoJob(null);
    } catch (err) {
      reportApiError(`Complete ${completingWoJob.workOrderId}`, err);
    } finally {
      setSubmittingWoComplete(false);
    }
  };

  const openRescheduleModal = (job: MesJob) => {
    setReschedulingJob(job);
    setReschedStartDate(job.startDate || todayIsoDate());
    setReschedDueDate(job.dueDate || addDaysIso(todayIsoDate(), 7));
    setReschedReason("Updated shop schedule");
  };

  const handleRescheduleSubmit = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!reschedulingJob || !reschedDueDate.trim()) return;
    setSubmittingResched(true);
    try {
      if (isLiveServerConnected) {
        await bomcadApi.rescheduleWorkOrder(activeTenant, reschedulingJob.workOrderId, {
          company: activeCompany,
          start_date: reschedStartDate.trim() || undefined,
          due_date: reschedDueDate.trim(),
          reason: reschedReason.trim() || "Rescheduled on shop floor",
        });
        await invalidateLiveMes(reschedulingJob.workOrderId);
      } else {
        setPreviewJobs((prev) =>
          prev.map((j) =>
            j.workOrderId === reschedulingJob.workOrderId
              ? { ...j, startDate: reschedStartDate.trim(), dueDate: reschedDueDate.trim() }
              : j,
          ),
        );
      }
      pushToast({
        tone: "ok",
        title: `Rescheduled ${reschedulingJob.workOrderId}`,
        detail: `New due date: ${reschedDueDate.trim()}.`,
      });
      setReschedulingJob(null);
    } catch (err) {
      reportApiError(`Reschedule ${reschedulingJob.workOrderId}`, err);
    } finally {
      setSubmittingResched(false);
    }
  };

  const handleCancelWoSubmit = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!cancellingJob) return;
    setSubmittingCancel(true);
    try {
      if (isLiveServerConnected) {
        await bomcadApi.cancelWorkOrder(activeTenant, cancellingJob.workOrderId, {
          company: activeCompany,
          reason: cancelReason.trim() || "Cancelled from shop floor",
        });
        await invalidateLiveMes(cancellingJob.workOrderId);
      } else {
        setPreviewJobs((prev) =>
          prev.map((j) =>
            j.workOrderId === cancellingJob.workOrderId
              ? { ...j, rawStatus: "cancelled", status: "Cancelled" }
              : j,
          ),
        );
      }
      pushToast({ tone: "info", title: `Cancelled Work Order ${cancellingJob.workOrderId}` });
      setCancellingJob(null);
    } catch (err) {
      reportApiError(`Cancel ${cancellingJob.workOrderId}`, err);
    } finally {
      setSubmittingCancel(false);
    }
  };

  // MES clocking and scrap/remake handlers

  const sendClockAction = async (
    job: MesJob,
    intent: "start_setup" | "start_run" | "start_unattended_spindle" | "pause" | "resume",
  ) => {
    const nowIso = new Date().toISOString();
    let payload: ClockAction;
    let nextStatus: MesJob["status"] = "Running";
    let nextPhase: ClockPhase = job.phase;
    let toastTitle = "";

    switch (intent) {
      case "start_setup":
        payload = {
          action: "start_setup",
          work_order_id: job.workOrderId,
          routing_step_seq: job.routingStepSeq,
          station_id: job.station,
          started_at: nowIso,
        };
        nextStatus = "Running";
        nextPhase = "setup";
        toastTitle = `Clocked In (SETUP) · ${job.workOrderId}`;
        break;
      case "start_run":
        payload = {
          action: "start_run",
          work_order_id: job.workOrderId,
          routing_step_seq: job.routingStepSeq,
          station_id: job.station,
          started_at: nowIso,
        };
        nextStatus = "Running";
        nextPhase = "run";
        toastTitle = `Clocked In (RUN) · ${job.workOrderId}`;
        break;
      case "start_unattended_spindle":
        payload = {
          action: "start_unattended_spindle",
          work_order_id: job.workOrderId,
          routing_step_seq: job.routingStepSeq,
          started_at: nowIso,
        };
        nextStatus = "Running";
        nextPhase = "unattended_spindle";
        toastTitle = `Unattended Spindle Active · ${job.workOrderId}`;
        break;
      case "pause":
        payload = {
          action: "pause",
          work_order_id: job.workOrderId,
          routing_step_seq: job.routingStepSeq,
          paused_at: nowIso,
          reason: "Operator clocked out / paused",
        };
        nextStatus = "Paused";
        toastTitle = `Clocked Out (Paused) · ${job.workOrderId}`;
        break;
      case "resume":
        payload = {
          action: "resume",
          work_order_id: job.workOrderId,
          routing_step_seq: job.routingStepSeq,
          resumed_at: nowIso,
        };
        nextStatus = "Running";
        toastTitle = `Resumed (${formatPhaseLabel(job.phase).toUpperCase()}) · ${job.workOrderId}`;
        break;
    }

    if (isLiveServerConnected) {
      try {
        await bomcadApi.postMesClock(activeTenant, {
          company: activeCompany,
          ...payload,
        });
        await invalidateLiveMes(job.workOrderId);
      } catch (err) {
        reportApiError(`MES ${intent} on ${job.workOrderId}`, err);
        return;
      }
    } else {
      setPreviewJobs((prev) =>
        prev.map((j) =>
          j.workOrderId === job.workOrderId
            ? { ...j, status: nextStatus, phase: nextPhase }
            : j,
        ),
      );
    }

    pushToast({
      tone: "ok",
      title: toastTitle,
      detail: `${job.station ? `${job.station} · ` : ""}Op ${job.routingStepSeq} (${job.operator})`,
    });
  };

  const handleClockIn = async (job: MesJob) => {
    if (job.status === "Paused") {
      await sendClockAction(job, "resume");
      return;
    }
    await sendClockAction(job, job.phase === "setup" ? "start_setup" : "start_run");
  };

  const openCompleteModal = (job: MesJob) => {
    setCompletingJob(job);
    const remaining = Math.max(1, job.targetQty - job.goodQty);
    setCompleteGoodQty(String(remaining));
    setCompleteScrapQty("0");
    setCompleteOpSeq(String(job.routingStepSeq));
  };

  const handleSubmitCompleteOperation = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!completingJob) return;
    const goodQtyNum = Math.max(0, parseDecimal(completeGoodQty));
    const scrapQtyNum = Math.max(0, parseDecimal(completeScrapQty));
    const opSeqNum = Math.max(1, Number.parseInt(completeOpSeq, 10) || completingJob.routingStepSeq);
    const completedAt = new Date().toISOString();

    const payload: ClockAction = {
      action: "complete_operation",
      work_order_id: completingJob.workOrderId,
      routing_step_seq: opSeqNum,
      completed_at: completedAt,
      good_qty: goodQtyNum.toString(),
      scrap_qty: scrapQtyNum.toString(),
    };

    if (isLiveServerConnected) {
      try {
        await bomcadApi.postMesClock(activeTenant, {
          company: activeCompany,
          ...payload,
        });
        await invalidateLiveMes(completingJob.workOrderId);
      } catch (err) {
        reportApiError(`Complete operation on ${completingJob.workOrderId}`, err);
        return;
      }
    } else {
      setPreviewJobs((prev) =>
        prev.map((j) =>
          j.workOrderId === completingJob.workOrderId
            ? {
                ...j,
                status: "Completed",
                goodQty: j.goodQty + goodQtyNum,
                scrapQty: j.scrapQty + scrapQtyNum,
              }
            : j,
        ),
      );
    }

    pushToast({
      tone: "ok",
      title: `Completed Op ${opSeqNum} on ${completingJob.workOrderId}`,
      detail: `Good ${goodQtyNum} / Scrap ${scrapQtyNum} · Labor and overhead absorbed into WIP.`,
    });
    setCompletingJob(null);
  };

  const handleScrapRemake = async (job: MesJob) => {
    const scrapDate = todayIsoDate();
    if (isLiveServerConnected) {
      try {
        await bomcadApi.postScrapRemake(activeTenant, {
          company: activeCompany,
          work_order_id: job.workOrderId,
          seq: job.routingStepSeq,
          scrap_qty: "1",
          scrap_date: scrapDate,
          reason: "Tool chatter — auto-issue remake bar stock",
        });
        await invalidateLiveMes(job.workOrderId);
      } catch (err) {
        reportApiError(`Scrap & remake on ${job.workOrderId}`, err);
        return;
      }
    } else {
      setPreviewJobs((prev) =>
        prev.map((j) =>
          j.workOrderId === job.workOrderId ? { ...j, scrapQty: j.scrapQty + 1 } : j,
        ),
      );
    }

    pushToast({
      tone: "warn",
      title: `Recorded 1 scrap & queued remake on ${job.workOrderId}`,
      detail: `Op ${job.routingStepSeq} (${scrapDate}) · Variance posted to GL 5120 Scrap / Remnant Variance.`,
    });
  };

  const handleDownloadTraveler = async (job: MesJob) => {
    if (!isLiveServerConnected) {
      pushToast({
        tone: "info",
        title: `Traveler PDF preview for ${job.workOrderId}`,
        detail: "Connect to your workspace to download a shop traveler PDF.",
      });
      return;
    }
    try {
      const { blob, filename } = await bomcadApi.downloadTravelerPdf(activeTenant, {
        company: activeCompany,
        work_order_id: job.workOrderId,
      });
      triggerBlobDownload(blob, filename || `traveler-${job.workOrderId}.pdf`);
      pushToast({ tone: "ok", title: `Downloaded traveler PDF for ${job.workOrderId}` });
    } catch (err) {
      reportApiError(`Traveler PDF (${job.workOrderId})`, err);
    }
  };

  const handleNativeBarcodeScan = async () => {
    try {
      const scanned = await scanBarcodeNative({
        prompt: "Scan traveler barcode",
      });
      if (!scanned?.value) return;
      const match = jobs.find(
        (j) =>
          j.workOrderId.toLowerCase() === scanned.value.trim().toLowerCase() ||
          scanned.value.includes(j.workOrderId),
      );
      if (match) {
        setSelectedWo(match.workOrderId);
        pushToast({ tone: "ok", title: `Focused ${match.workOrderId} from traveler scan` });
      } else {
        pushToast({
          tone: "warn",
          title: `Scanned code "${scanned.value}" not found in active work orders`,
        });
      }
    } catch (err) {
      reportApiError("Barcode scan", err);
    }
  };

  const costingData = costingQuery.data;
  const costs = selectedJob && (!isLiveServerConnected || costingData)
    ? jobCosts(selectedJob, costingData)
    : undefined;
  const woErr = workOrdersQuery.isError ? formatApiError(workOrdersQuery.error) : null;
  const inspecting = React.useRef("");

  useEffect(() => () => { inspecting.current = ""; }, [activeTenant, activeCompany]);

  const inspectJob = async (job: MesJob) => {
    const displayStatus = getDisplayWoStatus(job);
    inspecting.current = job.workOrderId;
    setSelectedWo(job.workOrderId);
    const sheet = liveAuthenticated
      ? await queryClient.fetchQuery(costingFor(job.workOrderId)).catch(() => undefined)
      : undefined;
    if (inspecting.current !== job.workOrderId) return;
    const detail = !isLiveServerConnected || sheet ? jobCosts(job, sheet) : undefined;
    inspect({
      id: job.workOrderId,
      kind: "Work Order",
      area: "operations",
      title: `${job.partId} · ${job.opSeq}`,
      status: {
        label: displayStatus.label,
        tone:
          job.status === "Running"
            ? "green"
            : job.status === "QA Hold" || job.status === "Cancelled"
              ? "red"
              : job.status === "Completed"
                ? "blue"
                : isJobPlanned(job) || job.status === "Paused"
                  ? "amber"
                  : "teal",
      },
      deepLink: `bomcad://${activeTenant}/operations/mes/${job.workOrderId}`,
      sections: [
        {
          title: "Schedule & Priority",
          items: [
            {
              label: "Priority",
              value: job.isRush ? "Rush" : job.priority === "high" ? "High" : "Standard",
              tone: job.isRush ? "red" : undefined,
            },
            { label: "ECO Revision", value: `Rev ${job.revision}`, mono: true },
            ...(job.salesOrderId ? [{ label: "Sales Order", value: job.salesOrderId, mono: true }] : []),
            { label: "Due Date", value: job.dueDate || "—", mono: true },
            { label: "Start Date", value: job.startDate || "—", mono: true },
            { label: "Components", value: `${countOf(job.components.length, "line")}`, mono: true },
          ],
        },
        {
          title: "Job costing",
          items: [
            { label: "Station", value: job.station || "—", mono: Boolean(job.station) },
            { label: "Clock phase", value: formatPhaseLabel(job.phase) },
            { label: "Operator", value: job.operator },
            {
              label: "Good / Scrap / Target",
              value: `${job.goodQty} / ${job.scrapQty} / ${job.targetQty}`,
            },
            ...(detail ? [
              { label: "Direct material", value: formatMoney(detail.material) },
              { label: "Direct labor", value: formatMoney(detail.labor) },
              { label: "Machine overhead", value: formatMoney(detail.overhead) },
              { label: "Outside processing", value: formatMoney(detail.outside) },
              { label: "Total job cost", value: formatMoney(detail.total) },
            ] : [{ label: "Job cost", value: "Unavailable" }]),
          ],
        },
        ...(job.components.length > 0
          ? [
              {
                title: `Work Order Components (${job.components.length})`,
                items: job.components.map((c) => ({
                  label: c.description || c.part_id,
                  value: `${c.qty_issued ?? "0"}/${c.qty_required} ${c.unit} (${c.part_id})`,
                  mono: true,
                })),
              },
            ]
          : []),
      ],
    });
  };

  const buildRowActions = (job: MesJob): {
    primary?: RowActionItem;
    secondary?: RowActionItem;
    overflow: RowActionItem[];
  } => {
    const closed = isJobClosedOrCancelled(job);
    const planned = isJobPlanned(job);
    const fullyKitted = isJobFullyKitted(job);
    const remainingQty = remainingOn(job);
    const receive: RowActionItem = {
      label: fullyKitted ? `Receive ${remainingQty}` : "Receive finished goods",
      testId: `wo-complete-btn-${job.workOrderId}`,
      onClick: () => openCompleteWoModal(job),
      disabled: remainingQty <= 0,
    };
    const isBusy = busyActionWoId === job.workOrderId;
    const isTogglingRush = togglingRushWoId === job.workOrderId;
    const isDownloadingPick = downloadingPickListWoId === job.workOrderId;

    if (closed || job.status === "QA Hold") {
      return {
        primary: {
          label: "Print Traveler",
          onClick: () => void handleDownloadTraveler(job),
        },
        overflow: [
          {
            label: isDownloadingPick ? "Exporting Pick List…" : "Pick List PDF",
            disabled: isDownloadingPick,
            testId: `wo-pick-list-pdf-${job.workOrderId}`,
            onClick: () => void handleDownloadPickListPdf(job),
          },
          {
            label: "Inspect",
            onClick: () => inspectJob(job),
          },
        ],
      };
    }

    let primary: RowActionItem | undefined;
    let secondary: RowActionItem | undefined;
    let promotedRush = false;
    let promotedReschedule = false;

    if (planned && canReleaseProduction) {
      primary = {
        label: "Release",
        testId: `wo-release-btn-${job.workOrderId}`,
        onClick: () => setReleasingJob(job),
      };
      if (!canPostStock && canEditPlanning) {
        secondary = {
          label: isTogglingRush ? "Updating…" : job.isRush ? "Clear Rush" : "Rush",
          disabled: isTogglingRush,
          testId: `wo-rush-toggle-${job.workOrderId}`,
          onClick: () => void handleToggleWoRush(job),
        };
        promotedRush = true;
      }
    } else if (canPostStock) {
      primary =
        job.status === "Running"
          ? {
              label: "Clock out",
              testId: `wo-clock-out-btn-${job.workOrderId}`,
              onClick: () => void sendClockAction(job, "pause"),
            }
          : {
              label: "Clock in",
              testId: `wo-clock-in-btn-${job.workOrderId}`,
              onClick: () => void handleClockIn(job),
            };
      if (!fullyKitted) {
        secondary = {
          label: isBusy ? "Kitting…" : "Kit",
          disabled: isBusy,
          testId: `wo-kit-btn-${job.workOrderId}`,
          onClick: () => openKitWoModal(job),
        };
      } else {
        secondary = receive;
      }
    } else if (canEditPlanning) {
      primary = {
        label: "Reschedule",
        testId: `wo-reschedule-btn-${job.workOrderId}`,
        onClick: () => openRescheduleModal(job),
      };
      secondary = {
        label: isTogglingRush ? "Updating…" : job.isRush ? "Clear Rush" : "Rush",
        disabled: isTogglingRush,
        testId: `wo-rush-toggle-${job.workOrderId}`,
        onClick: () => void handleToggleWoRush(job),
      };
      promotedReschedule = true;
      promotedRush = true;
    }

    const overflow: RowActionItem[] = [];

    if (canPostStock) {
      if (planned) {
        overflow.push({
          label: isBusy ? "Kitting…" : fullyKitted ? "Kitted" : "Kit",
          disabled: isBusy || fullyKitted,
          testId: `wo-kit-btn-${job.workOrderId}`,
          onClick: () => openKitWoModal(job),
        });
      } else {
        overflow.push({
          label: "Record yield",
          testId: `wo-confirm-btn-${job.workOrderId}`,
          onClick: () => openConfirmWoModal(job),
        });
        if (!fullyKitted) overflow.push(receive);
      }
      overflow.push(
        {
          label: "Start Setup",
          onClick: () => void sendClockAction(job, "start_setup"),
        },
        {
          label: "Unattended Spindle",
          onClick: () => void sendClockAction(job, "start_unattended_spindle"),
        },
        {
          label: "Scrap + Remake",
          onClick: () => void handleScrapRemake(job),
        },
      );
    }

    const plannerItems: RowActionItem[] = [];
    if (canEditPlanning && !promotedRush) {
      plannerItems.push({
        label: isTogglingRush ? "Updating Rush…" : job.isRush ? "Clear Rush" : "Mark as rush",
        disabled: isTogglingRush,
        testId: `wo-rush-toggle-${job.workOrderId}`,
        onClick: () => void handleToggleWoRush(job),
      });
    }
    if (canEditPlanning && !promotedReschedule) {
      plannerItems.push({
        label: "Reschedule",
        testId: `wo-reschedule-btn-${job.workOrderId}`,
        onClick: () => openRescheduleModal(job),
      });
    }
    if (canReleaseProduction) {
      plannerItems.push({
        label: "Edit Components",
        testId: `wo-edit-components-btn-${job.workOrderId}`,
        onClick: () => openEditComponentsModal(job),
      });
      if (remainingQty > 1) {
        plannerItems.push({
          label: "Split WO",
          testId: `wo-split-btn-${job.workOrderId}`,
          onClick: () => openSplitWoModal(job),
        });
      }
    }
    if (plannerItems.length > 0) {
      if (overflow.length > 0) plannerItems[0].dividerBefore = true;
      overflow.push(...plannerItems);
    }

    overflow.push(
      {
        label: isDownloadingPick ? "Exporting Pick List…" : "Pick List PDF",
        disabled: isDownloadingPick,
        dividerBefore: overflow.length > 0,
        testId: `wo-pick-list-pdf-${job.workOrderId}`,
        onClick: () => void handleDownloadPickListPdf(job),
      },
      {
        label: "Print Traveler",
        onClick: () => void handleDownloadTraveler(job),
      },
      {
        label: "Inspect",
        onClick: () => inspectJob(job),
      },
    );

    if (canReleaseProduction) {
      overflow.push({
        label: "Cancel WO",
        tone: "danger",
        dividerBefore: true,
        testId: `wo-cancel-btn-${job.workOrderId}`,
        onClick: () => {
          setCancellingJob(job);
          setCancelReason("Order cancelled on shop floor");
        },
      });
    }

    return { primary, secondary, overflow };
  };

  return (
    <>
      <div className="page-header">
        <h1 className="page-title">Work Orders</h1>
        <div className="page-actions">
          {hasNativeBarcodeScanner() && (
            <button type="button" className="btn" onClick={() => void handleNativeBarcodeScan()}>
              <QrCode size={13} />
              <span>Scan Traveler</span>
            </button>
          )}
          {canReleaseProduction && (
            <button
              type="button"
              className="btn btn-primary"
              data-testid="new-work-order-btn"
              onClick={openNewWoModal}
            >
              <Plus size={13} />
              <span>New Work Order</span>
            </button>
          )}
        </div>
      </div>

      <div className="subtabs" role="tablist" aria-label="Work order view mode">
        <button
          type="button"
          role="tab"
          aria-selected={viewMode === "table"}
          className={`subtab${viewMode === "table" ? " active" : ""}`}
          data-testid="wo-view-table-btn"
          onClick={() => setViewMode("table")}
        >
          <Table2 size={13} />
          <span>Work Orders</span>
          {jobs.length > 0 && <span className="tab-count num">{jobs.length}</span>}
        </button>
        <button
          type="button"
          role="tab"
          aria-selected={viewMode === "cards"}
          className={`subtab${viewMode === "cards" ? " active" : ""}`}
          data-testid="wo-view-cards-btn"
          onClick={() => setViewMode("cards")}
        >
          <LayoutGrid size={13} />
          <span>Cards</span>
        </button>
      </div>

      {isLiveServerConnected && workOrdersQuery.isLoading ? (
        <div className="banner banner-info">Loading work orders…</div>
      ) : isLiveServerConnected && woErr ? (
        <div
          className="banner banner-error"
          style={{ justifyContent: "space-between", alignItems: "center" }}
        >
          <div>
            <strong>Failed to load work orders ({woErr.title})</strong>
            <div style={{ fontSize: "var(--text-xs)" }}>{woErr.message}</div>
          </div>
          <button type="button" className="btn" onClick={() => void workOrdersQuery.refetch()}>
            <RefreshCw size={13} />
            <span>Retry</span>
          </button>
        </div>
      ) : isLiveServerConnected && jobs.length === 0 ? (
        <div className="card">
          <div
            className="card-body"
            style={{ display: "flex", justifyContent: "space-between", alignItems: "center", gap: 12, flexWrap: "wrap" }}
          >
            <div>
              <strong>No work orders in {activeTenantObj?.legal_name?.trim() || "this workspace"} yet</strong>
              <div style={{ fontSize: "var(--text-xs)", color: "var(--text-secondary)", marginTop: 4 }}>
                Create your first work order to kit materials, clock setup and run time, and track job costs, or release planned orders from Planning.
              </div>
            </div>
            <div style={{ display: "flex", gap: 8 }}>
              {canReleaseProduction && (
                <button type="button" className="btn btn-primary" onClick={openNewWoModal}>
                  <Plus size={13} />
                  <span>New Work Order</span>
                </button>
              )}
              <button type="button" className="btn" onClick={() => navigate("ops.planning")}>
                <span>Open Planning</span>
              </button>
            </div>
          </div>
        </div>
      ) : viewMode === "table" ? (
        <div
          data-testid="wo-cohv-table"
          style={{ display: "flex", flexDirection: "column", gap: "var(--gap-sm)" }}
        >
          {(manyJobs || cohvSearch || selectedCohvIds.size > 0 || cohvFilter !== "all" || narrowingFilters > 1) && (
          <div className="filter-bar">
            <div className="chip-group" role="group" aria-label="Filter work orders">
              {woFilterChips
                .filter(([key, , count]) => key === "all" || count > 0 || cohvFilter === key)
                .map(([key, label, count]) => (
                <button
                  key={key}
                  type="button"
                  data-testid={`wo-filter-${key}`}
                  className={`filter-chip${cohvFilter === key ? " active" : ""}`}
                  onClick={() => setCohvFilter(key)}
                >
                  <span>{label}</span>
                  {(key === "all" || count > 0) && (
                    <span className="num cell-muted">{count}</span>
                  )}
                </button>
              ))}
            </div>
            <div className="ops-filter-fields" style={{ flexWrap: "wrap" }}>
              {(manyJobs || cohvSearch) && (
              <label className="table-search">
                <Search size={13} style={{ color: "var(--text-muted)", flexShrink: 0 }} />
                <input
                  type="search"
                  data-testid="wo-cohv-search"
                  aria-label="Find a work order"
                  placeholder="Find a work order or part"
                  value={cohvSearch}
                  onChange={(e) => setCohvSearch(e.target.value)}
                />
              </label>
              )}
              {manyJobs && (
              <button
                type="button"
                className="btn"
                data-testid="wo-cohv-sort-btn"
                style={{ minHeight: 28, padding: "0 10px" }}
                onClick={() =>
                  setCohvSort((prev) =>
                    prev === "due_asc" ? "due_desc" : prev === "due_desc" ? "priority" : "due_asc",
                  )
                }
              >
                <ArrowUpDown size={12} />
                <span>
                  {cohvSort === "due_asc"
                    ? "Due ↑"
                    : cohvSort === "due_desc"
                      ? "Due ↓"
                      : "Priority"}
                </span>
              </button>
              )}
              {selectedCohvIds.size > 0 && (
                <>
                  {canReleaseProduction && (
                    <button
                      type="button"
                      className="btn btn-primary"
                      data-testid="wo-bulk-release-btn"
                      disabled={bulkBusy}
                      onClick={() => void handleBulkReleaseSelected()}
                    >
                      <Play size={12} />
                      <span>Release {selectedCohvIds.size}</span>
                    </button>
                  )}
                  {canEditPlanning && (
                    <>
                      <button
                        type="button"
                        className="btn"
                        data-testid="wo-bulk-rush-btn"
                        disabled={bulkBusy}
                        onClick={() => void handleBulkRushSelected()}
                      >
                        <Flame size={12} />
                        <span>Rush {selectedCohvIds.size}</span>
                      </button>
                      <button
                        type="button"
                        className="btn"
                        data-testid="wo-bulk-reschedule-btn"
                        disabled={bulkBusy}
                        onClick={() => {
                          setBulkReschedDueDate(addDaysIso(todayIsoDate(), 7));
                          setBulkReschedReason("Bulk schedule adjustment");
                          setBulkReschedOpen(true);
                        }}
                      >
                        <CalendarClock size={12} />
                        <span>Reschedule {selectedCohvIds.size}</span>
                      </button>
                    </>
                  )}
                  <button
                    type="button"
                    className="btn"
                    data-testid="wo-bulk-travelers-btn"
                    disabled={bulkBusy}
                    onClick={() => void handleBulkPrintTravelers()}
                  >
                    <Printer size={12} />
                    <span>Print {selectedCohvIds.size} travelers</span>
                  </button>
                </>
              )}
            </div>
          </div>
          )}

          {filteredSortedCohvJobs.length === 0 ? (
            <div
              style={{
                padding: "28px 12px",
                textAlign: "center",
                fontSize: "var(--text-sm)",
                color: "var(--text-muted)",
                display: "flex",
                flexDirection: "column",
                alignItems: "center",
                gap: 8,
              }}
            >
              <span>No work orders match.</span>
              {(cohvFilter !== "all" || cohvSearch.trim()) && (
                <button
                  type="button"
                  className="btn"
                  onClick={() => {
                    setCohvFilter("all");
                    setCohvSearch("");
                  }}
                >
                  Show every work order
                </button>
              )}
            </div>
          ) : (
            <div className="table-wrap">
              <table className="data-table data-table--compact stack-on-phone" style={{ width: "100%", tableLayout: "fixed" }}>
                <colgroup>
                  <col style={{ width: 26 }} />
                  <col style={{ width: 132 }} />
                  <col />
                  <col style={{ width: 100 }} />
                  <col style={{ width: 64 }} />
                  <col style={{ width: 60 }} />
                  <col style={{ width: 92 }} />
                  <col style={{ width: 110 }} />
                  <col style={{ width: 96 }} />
                  <col style={{ width: 220 }} />
                </colgroup>
                <thead>
                  <tr>
                    <th>
                      <input
                        type="checkbox"
                        aria-label="Select all visible work orders"
                        checked={
                          filteredSortedCohvJobs.length > 0 &&
                          filteredSortedCohvJobs.every((j) => selectedCohvIds.has(j.workOrderId))
                        }
                        onChange={(e) => {
                          if (e.target.checked) {
                            setSelectedCohvIds(new Set(filteredSortedCohvJobs.map((j) => j.workOrderId)));
                          } else {
                            setSelectedCohvIds(new Set());
                          }
                        }}
                      />
                    </th>
                    <th>Work Order</th>
                    <th>Part</th>
                    <th>Sales Order</th>
                    <th className="align-right">Done</th>
                    <th>Due</th>
                    <th>Status</th>
                    <th>Parts</th>
                    <th>Work Center</th>
                    <th className="align-right" aria-label="Actions" />
                  </tr>
                </thead>
                <tbody>
                  {filteredSortedCohvJobs.map((job) => {
                    const overdue = isJobOverdue(job);
                    const statusBadge = getDisplayWoStatus(job);
                    const readiness = getComponentReadinessBadge(job);
                    const checked = selectedCohvIds.has(job.workOrderId);
                    const rowMenu = buildRowActions(job);
                    const activeEco = ecoByPartId.get(job.partId);
                    return (
                      <tr
                        key={job.workOrderId}
                        className={checked || selectedWo === job.workOrderId ? "selected" : undefined}
                        data-testid={`wo-table-row-${job.workOrderId}`}
                        onClick={() => inspectJob(job)}
                      >
                        <td className="hide-on-phone" onClick={(e) => e.stopPropagation()}>
                          <input
                            type="checkbox"
                            data-testid={`wo-select-${job.workOrderId}`}
                            aria-label={`Select ${job.workOrderId}`}
                            checked={checked}
                            onChange={(e) => {
                              setSelectedCohvIds((prev) => {
                                const next = new Set(prev);
                                if (e.target.checked) next.add(job.workOrderId);
                                else next.delete(job.workOrderId);
                                return next;
                              });
                            }}
                          />
                        </td>
                        <td className="lead-on-phone inline-on-phone" style={{ overflow: "hidden" }} title={job.workOrderId}>
                          <div className="mono cell-clip" style={{ fontWeight: 600 }}>
                            {job.workOrderId}
                          </div>
                          {job.isRush ? (
                            <span className="rush-mark" data-testid={`wo-rush-pill-${job.workOrderId}`}>
                              <Flame size={10} />
                              <span>Rush</span>
                            </span>
                          ) : job.priority === "high" ? (
                            <span style={{ fontSize: "var(--text-xs)", color: "var(--warn-ink)" }}>High priority</span>
                          ) : null}
                        </td>
                        <td className="lead-on-phone inline-on-phone" style={{ overflow: "hidden" }} title={job.partId}>
                          <div className="mono cell-clip">{job.partId}</div>
                          <div className="cell-muted" style={{ fontSize: "var(--text-xs)" }}>
                            Rev {job.revision}
                            {activeEco && (
                              <>
                                {" · "}
                                <button
                                  type="button"
                                  className="record-link"
                                  data-testid={`wo-eco-link-${job.workOrderId}`}
                                  onClick={(e) => {
                                    e.stopPropagation();
                                    emitNavHints({ "bomcad.eco.focusEcoId": activeEco.ecoId });
                                    navigate("eng.eco");
                                  }}
                                >
                                  {activeEco.toRev && activeEco.toRev !== job.revision
                                    ? `Rev ${activeEco.toRev} coming`
                                    : activeEco.ecoId}
                                </button>
                              </>
                            )}
                          </div>
                        </td>
                        <td
                          data-label={job.salesOrderId ? "Sales order" : undefined}
                          className={job.salesOrderId ? "mono" : "mono hide-on-phone"}
                          style={{
                            color: job.salesOrderId ? "var(--ink-secondary)" : "var(--ink-muted)",
                            overflow: "hidden",
                            textOverflow: "ellipsis",
                            whiteSpace: "nowrap",
                          }}
                          title={job.salesOrderId || undefined}
                        >
                          {job.salesOrderId || "—"}
                        </td>
                        <td className="align-right num nowrap" data-label="Done">
                          {job.goodQty} of {job.targetQty}
                        </td>
                        <td
                          data-label="Due"
                          className="num date-cell nowrap"
                          title={overdue ? `${job.dueDate} (Overdue)` : job.dueDate || undefined}
                        >
                          <span
                            style={{ color: overdue ? "var(--err-ink)" : undefined, fontWeight: overdue ? 600 : 450 }}
                          >
                            {formatShortDate(job.dueDate)}
                          </span>
                        </td>
                        <td className="nowrap" data-label="Status">
                          <span className={`status-signal ${statusBadge.signalTone}`}>
                            <span className="dot" aria-hidden="true" />
                            <span>{statusBadge.label}</span>
                          </span>
                        </td>
                        <td data-label="Parts">
                          <span className={`status-signal ${READINESS_SIGNAL[readiness.badgeClass] ?? "neutral"}`}>
                            <span className="dot" aria-hidden="true" />
                            <span>{readiness.label}</span>
                          </span>
                        </td>
                        <td
                          data-label={job.station ? "Work center" : undefined}
                          className={job.station ? "mono" : "cell-muted hide-on-phone"}
                          style={{
                            overflow: "hidden",
                            textOverflow: "ellipsis",
                            whiteSpace: "nowrap",
                          }}
                          title={job.station || "Unassigned"}
                        >
                          {job.station || "—"}
                        </td>
                        <td className="align-right row-actions" onClick={(e) => e.stopPropagation()}>
                          <RowActionMenu
                            primary={rowMenu.primary}
                            secondary={rowMenu.secondary}
                            overflow={rowMenu.overflow}
                            reserveOverflowSlot
                            menuLabel={`Actions for ${job.workOrderId}`}
                          />
                        </td>
                      </tr>
                    );
                  })}
                </tbody>
              </table>
            </div>
          )}
        </div>
      ) : (
        <div style={{ display: "grid", gap: "var(--gap-md)" }}>
          {jobs.map((job) => {
            const cardCosts = isLiveServerConnected
              ? selectedJob?.workOrderId === job.workOrderId ? costs : undefined
              : jobCosts(job);
            const isClosedOrCancelled = isJobClosedOrCancelled(job);
            const statusBadge = getDisplayWoStatus(job);
            const rowMenu = buildRowActions(job);

            return (
              <div
                key={job.workOrderId}
                className="card"
                data-testid={`wo-card-${job.workOrderId}`}
                onClick={() => inspectJob(job)}
                style={{
                  cursor: "pointer",
                  borderColor:
                    selectedWo === job.workOrderId
                      ? "var(--selection-amber)"
                      : job.isRush && !isClosedOrCancelled
                        ? "var(--status-red)"
                        : undefined,
                }}
              >
                <div className="card-header" style={{ flexWrap: "wrap", gap: 8 }}>
                  <div style={{ display: "flex", alignItems: "center", gap: 8, flexWrap: "wrap" }}>
                    <Wrench size={14} style={{ color: "var(--accent-ink)" }} />
                    <span className="mono" style={{ fontWeight: 700 }}>{job.workOrderId}</span>
                    <span>· {job.partId}</span>
                    {job.isRush && (
                      <span className="rush-mark" data-testid={`wo-rush-pill-${job.workOrderId}`}>
                        <Flame size={10} />
                        <span>Rush</span>
                      </span>
                    )}
                    <span className={`status-signal ${statusBadge.signalTone}`}>
                      <span className="dot" aria-hidden="true" />
                      <span>{statusBadge.label}</span>
                    </span>
                    {job.status !== "QA Hold" && <span className="badge badge-teal">{formatPhaseLabel(job.phase)}</span>}
                    {job.dueDate && (
                      <span className="num" style={{ fontSize: "var(--text-xs)", color: "var(--text-secondary)" }} title={job.dueDate}>
                        Due {formatShortDate(job.dueDate)}
                      </span>
                    )}
                  </div>
                  <div
                    style={{ display: "flex", gap: 6, alignItems: "center", flexWrap: "wrap" }}
                    onClick={(e) => e.stopPropagation()}
                  >
                    {canPostStock && !isClosedOrCancelled && job.status !== "QA Hold" && (
                      <>
                        <div className="segmented" role="group" aria-label={`Clock phase for ${job.workOrderId}`}>
                          <button
                            type="button"
                            className={job.phase === "setup" ? "active" : ""}
                            onClick={() => void sendClockAction(job, "start_setup")}
                          >
                            Setup
                          </button>
                          <button
                            type="button"
                            className={job.phase === "run" ? "active" : ""}
                            onClick={() => void sendClockAction(job, "start_run")}
                          >
                            Run
                          </button>
                        </div>
                        <button
                          type="button"
                          className={`btn ${job.phase === "unattended_spindle" ? "btn-primary" : ""}`}
                          onClick={() => void sendClockAction(job, "start_unattended_spindle")}
                          title="Lights-out unattended spindle run (tracks machine time without direct labor)"
                        >
                          <Moon size={12} />
                          <span>Unattended Spindle</span>
                        </button>
                        {job.status === "Running" ? (
                          <button
                            type="button"
                            className="btn"
                            onClick={() => void sendClockAction(job, "pause")}
                          >
                            <Square size={12} />
                            <span>Clock Out</span>
                          </button>
                        ) : (
                          <button
                            type="button"
                            className="btn btn-primary"
                            onClick={() => void handleClockIn(job)}
                          >
                            <Play size={12} />
                            <span>Clock In</span>
                          </button>
                        )}
                        <button
                          type="button"
                          className="btn"
                          onClick={() => openCompleteModal(job)}
                          title="Complete operation and absorb Labor/Overhead to WIP"
                        >
                          <CheckCircle2 size={12} />
                          <span>Complete Op</span>
                        </button>
                        <button type="button" className="btn" onClick={() => void handleScrapRemake(job)}>
                          <RotateCcw size={12} />
                          <span>Scrap + Remake</span>
                        </button>
                      </>
                    )}
                    <RowActionMenu
                      primary={isJobPlanned(job) && canReleaseProduction ? rowMenu.primary : undefined}
                      overflow={rowMenu.overflow}
                      menuLabel={`Actions for ${job.workOrderId}`}
                    />
                  </div>
                </div>

                <div className="card-body">
                  <div className="kpi-grid">
                    <div>
                      <div className="kpi-label">Station / Op</div>
                      <div className={job.station ? "mono" : "cell-muted"} style={{ fontWeight: 600 }}>
                        {job.station || "—"}
                      </div>
                      <div style={{ fontSize: "var(--text-xs)", color: "var(--text-secondary)" }}>
                        {job.opSeq}
                      </div>
                    </div>
                    <div>
                      <div className="kpi-label">Due date &amp; components</div>
                      <div className="num" style={{ fontWeight: 600 }} title={job.dueDate || undefined}>
                        {job.dueDate ? formatShortDate(job.dueDate) : "Not scheduled"}
                      </div>
                      <div style={{ fontSize: "var(--text-xs)", color: "var(--text-secondary)" }}>
                        {countOf(job.components.length, "component")} · {job.isRush ? "Rush" : formatStatusLabel(job.priority)}
                      </div>
                    </div>
                    <div>
                      <div className="kpi-label">Yield (Good / Scrap / Target)</div>
                      <div className="num" style={{ fontWeight: 650 }}>
                        {job.goodQty} / <span className="money-neg">{job.scrapQty}</span> / {job.targetQty} EA
                      </div>
                    </div>
                    <div>
                      {cardCosts ? (
                        <>
                          <div className="kpi-label">Job cost</div>
                          <div className="money" style={{ fontWeight: 650 }}>{formatMoney(cardCosts.total)}</div>
                          <div className="num" style={{ fontSize: "var(--text-xs)", color: "var(--text-muted)" }}>
                            Mat {formatMoney(cardCosts.material)} · Lab {formatMoney(cardCosts.labor)}
                          </div>
                        </>
                      ) : (
                        <button type="button" className="btn" onClick={(e) => {
                          e.stopPropagation();
                          inspecting.current = "";
                          setSelectedWo(job.workOrderId);
                          if (selectedJob?.workOrderId === job.workOrderId) void costingQuery.refetch();
                        }}>
                          {selectedJob?.workOrderId !== job.workOrderId ? "View job cost" :
                            costingQuery.isFetching ? "Loading job cost…" : "Retry job cost"}
                        </button>
                      )}
                    </div>
                  </div>
                </div>
              </div>
            );
          })}
        </div>
      )}

      {selectedJob && (
        <section
          data-testid="mes-job-costing-card"
          style={{
            marginTop: "var(--gap-sm)",
            paddingTop: "var(--gap-md)",
            borderTop: "1px solid var(--line-default)",
          }}
        >
          <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", marginBottom: 12 }}>
            <h2 className="card-title">
              <span>
                Job costing · <span className="mono">{selectedJob.workOrderId}</span>
              </span>
            </h2>
          </div>
          {!costs ? (
            <div style={{ fontSize: "var(--text-sm)", color: "var(--text-secondary)" }}>
              {costingQuery.isFetching ? "Loading job cost…" : "Job cost unavailable"}
            </div>
          ) : (
            <div className="kpi-grid">
              <div>
                <div className="kpi-label">Quoted revenue</div>
                <div className="money" style={{ fontWeight: 650 }}>
                  {formatMoney(String(costingData?.quoted_revenue ?? selectedJob.quotedTotal ?? "0.00"))}
                </div>
                <div className="num" style={{ fontSize: "var(--text-xs)", color: "var(--text-muted)" }}>
                  {!costs.started ? (
                    <>Gross margin: — (Not started)</>
                  ) : costingData?.actual_gross_margin_pct !== undefined &&
                    costingData?.actual_gross_margin_pct !== null ? (
                    <>Gross margin: {String(costingData.actual_gross_margin_pct)}%</>
                  ) : (
                    <>Gross margin: —</>
                  )}
                </div>
              </div>
              <div>
                <div className="kpi-label">Net direct material</div>
                <div className="money" style={{ fontWeight: 650 }}>
                  {formatMoney(costs.material)}
                </div>
                <div className="num" style={{ fontSize: "var(--text-xs)", color: "var(--text-muted)" }}>
                  Remnant credit: {formatMoney(String(costingData?.remnant_credit_cost ?? "0.00"))}
                </div>
              </div>
              <div>
                <div className="kpi-label">Setup + Run labor</div>
                <div className="money" style={{ fontWeight: 650 }}>
                  {formatMoney(costs.labor)}
                </div>
                <div className="num" style={{ fontSize: "var(--text-xs)", color: "var(--text-muted)" }}>
                  Setup {String(costingData?.actual_setup_minutes ?? "0")}m · Run{" "}
                  {String(costingData?.actual_run_minutes ?? "0")}m
                </div>
              </div>
              <div>
                <div className="kpi-label">Overhead · Outside processing</div>
                <div className="money" style={{ fontWeight: 650 }}>
                  {formatMoney(costs.overhead + costs.outside)}
                </div>
                <div className="num" style={{ fontSize: "var(--text-xs)", color: "var(--text-muted)" }}>
                  {selectedJob.workInProcess != null && remainingOn(selectedJob) > 0
                    ? `Work in process · ${formatMoney(selectedJob.workInProcess)}`
                    : `Unit cost · ${costs.started && costs.unit != null ? formatMoney(String(costs.unit)) : "—"}`}
                  {costs.scrap > 0 && ` · Scrap ${formatMoney(costs.scrap)}`}
                  {costingData?.effective_shop_rate_per_hr
                    ? ` · ${formatMoney(String(costingData.effective_shop_rate_per_hr))}/hr`
                    : ""}
                </div>
              </div>
            </div>
          )}
        </section>
      )}

      {/* Shared part datalist */}
      <datalist id="mes-part-options">
        {itemsList.map((it) => (
          <option key={it.id} value={it.id}>
            {it.name}
          </option>
        ))}
      </datalist>

      {/* ===================================================================== */}
      {/* MODAL: + New Work Order (`POST /ops/work-orders`)                     */}
      {/* ===================================================================== */}
      <DrawerModal
        open={newWoOpen}
        onClose={() => setNewWoOpen(false)}
        title="New Work Order"
        subtitle="Stage a planned work order for material review before shop-floor release, with optional Rush priority."
        variant="modal"
        width="md"
        testId="new-work-order-modal"
        footer={
          <>
            <button type="button" className="btn" onClick={() => setNewWoOpen(false)}>
              Cancel
            </button>
            <button
              type="submit"
              form="new-wo-form"
              className="btn btn-primary"
              data-testid="submit-new-wo-btn"
              disabled={submittingNewWo}
            >
              <Plus size={13} />
              <span>
                {submittingNewWo
                  ? "Creating…"
                  : newWoAutoRelease
                    ? "Create & Release"
                    : "Create Work Order"}
              </span>
            </button>
          </>
        }
      >
        <form id="new-wo-form" onSubmit={(e) => void handleCreateWorkOrder(e)} className="form-grid">
          <div className="field" style={{ gridColumn: "1 / -1" }}>
            <label htmlFor="new-wo-part">Part to Build</label>
            <input
              id="new-wo-part"
              list="mes-part-options"
              className="input mono"
              data-testid="new-wo-part-input"
              required
              placeholder="Choose or enter part ID"
              value={newWoPartId}
              onChange={(e) => {
                const val = e.target.value;
                setNewWoPartId(val);
                const matched = itemsList.find((it) => it.id === val || it.sku === val);
                if (matched) {
                  setNewWoRevision(resolveItemRevision(matched));
                  setNewWoPlantId(resolveDefaultPlantForItem(matched));
                }
              }}
            />
          </div>
          <div className="field">
            <label htmlFor="new-wo-qty">Quantity</label>
            <input
              id="new-wo-qty"
              className="input mono num"
              required
              value={newWoQty}
              onChange={(e) => setNewWoQty(e.target.value)}
            />
          </div>
          <div className="field">
            <label htmlFor="new-wo-rev">Revision</label>
            <input
              id="new-wo-rev"
              className="input mono"
              data-testid="new-wo-revision-input"
              value={newWoRevision}
              onChange={(e) => setNewWoRevision(e.target.value)}
            />
          </div>
          <div className="field">
            <label htmlFor="new-wo-plant">Plant</label>
            {plantsList.length > 0 ? (
              <select
                id="new-wo-plant"
                className="select"
                style={{ width: "100%" }}
                value={newWoPlantId}
                onChange={(e) => setNewWoPlantId(e.target.value)}
              >
                {plantsList.map((p) => (
                  <option key={p.plant_id} value={p.plant_id}>
                    {p.name && p.name !== p.plant_id ? `${p.plant_id} — ${p.name}` : p.plant_id}
                  </option>
                ))}
              </select>
            ) : (
              <input
                id="new-wo-plant"
                className="input mono"
                value={newWoPlantId}
                onChange={(e) => setNewWoPlantId(e.target.value)}
              />
            )}
          </div>
          {newWoPlantWarning && (
            <div
              className="banner banner-warn"
              data-testid="new-wo-plant-warning"
              style={{
                gridColumn: "1 / -1",
                display: "flex",
                alignItems: "center",
                justifyContent: "space-between",
                gap: 10,
                flexWrap: "wrap",
                fontSize: "var(--text-xs)",
              }}
            >
              <span>
                <strong>Plant {newWoPlantWarning.plant}</strong> has {newWoPlantWarning.missingDesc} configured for{" "}
                <span className="mono">{newWoPlantWarning.partId}</span>.
                {newWoPlantWarning.configuredPlants.length > 0
                  ? ` Configured ${newWoPlantWarning.configuredPlants.length === 1 ? "plant" : "plants"}: ${newWoPlantWarning.configuredPlants.join(", ")}.`
                  : ""}
              </span>
              {newWoPlantWarning.configuredPlants.length > 0 && (
                <button
                  type="button"
                  className="btn btn-sm"
                  data-testid="new-wo-switch-configured-plant-btn"
                  onClick={() => setNewWoPlantId(newWoPlantWarning.configuredPlants[0])}
                >
                  Use {newWoPlantWarning.configuredPlants[0]}
                </button>
              )}
            </div>
          )}
          <div className="field">
            <label htmlFor="new-wo-priority">Priority</label>
            <select
              id="new-wo-priority"
              className="select"
              value={newWoPriority}
              onChange={(e) => {
                const next = e.target.value as WoPriority;
                setNewWoPriority(next);
                setNewWoIsRush(next === "rush");
              }}
            >
              <option value="normal">Normal</option>
              <option value="high">High</option>
              <option value="rush">Rush (Expedite)</option>
            </select>
          </div>
          <div className="field">
            <label htmlFor="new-wo-start">Start Date</label>
            <input
              id="new-wo-start"
              type="date"
              className="input mono"
              required
              value={newWoStartDate}
              onChange={(e) => setNewWoStartDate(e.target.value)}
            />
          </div>
          <div className="field">
            <label htmlFor="new-wo-due">Due Date</label>
            <input
              id="new-wo-due"
              type="date"
              className="input mono"
              required
              value={newWoDueDate}
              onChange={(e) => setNewWoDueDate(e.target.value)}
            />
          </div>
          <div className="field" style={{ gridColumn: "1 / -1" }}>
            <label
              htmlFor="new-wo-rush"
              style={{ display: "inline-flex", alignItems: "center", gap: 8, cursor: "pointer" }}
            >
              <input
                id="new-wo-rush"
                type="checkbox"
                checked={newWoIsRush}
                onChange={(e) => {
                  setNewWoIsRush(e.target.checked);
                  setNewWoPriority(e.target.checked ? "rush" : "normal");
                }}
              />
              <span>
                <strong>Rush Order</strong> — pin to the top of the dispatch queue
              </span>
            </label>
          </div>
          <div className="field" style={{ gridColumn: "1 / -1" }}>
            <label
              htmlFor="new-wo-auto-release"
              style={{ display: "inline-flex", alignItems: "center", gap: 8, cursor: "pointer" }}
            >
              <input
                id="new-wo-auto-release"
                type="checkbox"
                data-testid="new-wo-auto-release-checkbox"
                checked={newWoAutoRelease}
                disabled={!canReleaseProduction}
                onChange={(e) => setNewWoAutoRelease(e.target.checked)}
              />
              <span>
                <strong>Release to shop floor immediately</strong> — leave unchecked to stage as Planned for missing-parts review
              </span>
            </label>
          </div>
        </form>
      </DrawerModal>

      {/* ===================================================================== */}
      {/* MODAL: Issue Material Kit (`POST /ops/work-orders/{id}/kit`)          */}
      {/* ===================================================================== */}
      <DrawerModal
        open={Boolean(kittingJob)}
        onClose={() => setKittingJob(null)}
        title={kittingJob ? `Issue Material Kit · ${kittingJob.workOrderId}` : "Issue Material Kit"}
        subtitle={
          kittingJob
            ? `Issue open BOM components for ${kittingJob.partId} from plant ${kittingJob.plantId} warehouse stock.`
            : undefined
        }
        variant="modal"
        width="sm"
        testId="wo-kit-modal"
        footer={
          <>
            <button type="button" className="btn" onClick={() => setKittingJob(null)}>
              Cancel
            </button>
            <button
              type="submit"
              form="wo-kit-form"
              className="btn btn-primary"
              data-testid="wo-kit-confirm-btn"
              disabled={Boolean(kittingJob && (busyActionWoId === kittingJob.workOrderId || getJobMissingComponentsCount(kittingJob) > 0))}
            >
              <PackageCheck size={13} />
              <span>
                {kittingJob && busyActionWoId === kittingJob.workOrderId ? "Kitting…" : "Issue Kit"}
              </span>
            </button>
          </>
        }
      >
        {kittingJob && (() => {
          const pendingComponents = kittingJob.components
            .map((c) => ({
              partId: c.part_id,
              description: c.description || c.part_id,
              available: c.available,
              firstOrder: c.firstOrder,
              reservedAhead: c.reservedAhead,
              remaining: Math.max(0, parseDecimal(c.qty_required) - parseDecimal(c.qty_issued ?? "0")),
              unit: c.unit || "ea",
            }))
            .filter((c) => c.remaining > 0);

          return (
            <form
              id="wo-kit-form"
              onSubmit={(e) => {
                e.preventDefault();
                void handleKitWorkOrder(kittingJob, kitWarehouse);
              }}
              style={{ display: "flex", flexDirection: "column", gap: 12 }}
            >
              <div className="field">
                <label htmlFor="wo-kit-warehouse">Warehouse ({kittingJob.plantId})</label>
                <select
                  id="wo-kit-warehouse"
                  className="select mono"
                  data-testid="wo-kit-warehouse-select"
                  value={kitWarehouse}
                  onChange={(e) => {
                    setKitWarehouseTouched(true);
                    setKitWarehouse(e.target.value);
                  }}
                >
                  {kitWarehouseMeta.warehouses.map((loc) => (
                    <option key={loc} value={loc}>
                      {loc}
                    </option>
                  ))}
                  <option value="">Auto-resolve plant warehouse</option>
                </select>
              </div>
              {pendingComponents.length > 0 ? (
                <div style={{ display: "flex", flexDirection: "column", gap: 6 }}>
                  <div style={{ fontSize: "var(--text-xs)", color: "var(--text-secondary)", fontWeight: 600 }}>
                    Components to issue ({pendingComponents.length})
                  </div>
                  <div
                    style={{
                      display: "flex",
                      flexDirection: "column",
                      gap: 4,
                      maxHeight: 180,
                      overflowY: "auto",
                      padding: 8,
                      borderRadius: "var(--radius-sm)",
                      border: "1px solid var(--border-hairline)",
                      background: "var(--bg-panel)",
                    }}
                  >
                    {pendingComponents.map((comp) => (
                      <div
                        key={comp.partId}
                        style={{
                          display: "flex",
                          justifyContent: "space-between",
                          alignItems: "center",
                          gap: 8,
                          fontSize: "var(--text-xs)",
                        }}
                      >
                        <div>
                          <strong className="mono">{comp.partId}</strong>
                          {comp.firstOrder && <div>{comp.reservedAhead} reserved · {comp.firstOrder} first</div>}
                        </div>
                        <div style={{ textAlign: "right" }}>
                          <div>{comp.remaining} {comp.unit} needed</div>
                          {comp.available != null && <div>
                            {comp.available} free at {kittingJob.plantId}
                            {comp.available < comp.remaining &&
                              <strong className="text-danger"> · Short {comp.remaining - comp.available}</strong>}
                          </div>}
                        </div>
                      </div>
                    ))}
                  </div>
                </div>
              ) : (
                <div style={{ fontSize: "var(--text-xs)", color: "var(--text-secondary)" }}>
                  Open BOM reservations will be issued to WIP from the selected warehouse.
                </div>
              )}
            </form>
          );
        })()}
      </DrawerModal>

      {/* Modal: Edit work order components and priority */}
      <DrawerModal
        open={Boolean(editingCompJob)}
        onClose={() => setEditingCompJob(null)}
        title={editingCompJob ? `Edit Components & Priority · ${editingCompJob.workOrderId}` : "Edit Components"}
        subtitle="Add, swap, or adjust component quantities on this open work order and toggle Rush priority."
        variant="drawer"
        width="lg"
        testId="wo-components-modal"
        footer={
          <>
            <button type="button" className="btn" onClick={() => setEditingCompJob(null)}>
              Cancel
            </button>
            <button
              type="submit"
              form="wo-components-form"
              className="btn btn-primary"
              data-testid="save-wo-components-btn"
              disabled={submittingComps}
            >
              <ListChecks size={13} />
              <span>{submittingComps ? "Saving…" : "Save Components"}</span>
            </button>
          </>
        }
      >
        {editingCompJob && (
          <form
            id="wo-components-form"
            onSubmit={(e) => void handleSaveComponents(e)}
            style={{ display: "flex", flexDirection: "column", gap: 14 }}
          >
            <div className="form-grid">
              <div className="field">
                <label htmlFor="comp-priority-select">Order Priority</label>
                <select
                  id="comp-priority-select"
                  className="select"
                  value={compPriority}
                  onChange={(e) => {
                    const next = e.target.value as WoPriority;
                    setCompPriority(next);
                    setCompIsRush(next === "rush");
                  }}
                >
                  <option value="normal">Normal</option>
                  <option value="high">High</option>
                  <option value="rush">Rush</option>
                </select>
              </div>
              <div className="field" style={{ justifyContent: "flex-end" }}>
                <label
                  htmlFor="comp-rush-toggle"
                  style={{ display: "inline-flex", alignItems: "center", gap: 8, cursor: "pointer", paddingBottom: 6 }}
                >
                  <input
                    id="comp-rush-toggle"
                    type="checkbox"
                    checked={compIsRush}
                    onChange={(e) => {
                      setCompIsRush(e.target.checked);
                      setCompPriority(e.target.checked ? "rush" : "normal");
                    }}
                  />
                  <span>Rush Order</span>
                </label>
              </div>
            </div>

            <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", flexWrap: "wrap", gap: 8 }}>
              <div style={{ display: "inline-flex", alignItems: "center", gap: 8, flexWrap: "wrap" }}>
                <strong style={{ fontSize: "var(--text-sm)" }}>Component List ({compDrafts.length})</strong>
                {isLiveServerConnected && editCompAvailabilityQuery.isLoading && (
                  <span className="badge badge-neutral">Checking stock…</span>
                )}
                {isLiveServerConnected && editCompAvailabilityQuery.data && (
                  <span
                    className={`badge ${editCompAvailabilityQuery.data.missing_count > 0 ? "badge-red" : "badge-green"}`}
                    data-testid="wo-comp-modal-avail-summary"
                  >
                    {editCompAvailabilityQuery.data.missing_count > 0
                      ? `${editCompAvailabilityQuery.data.missing_count} short of stock`
                      : "All components available"}
                  </span>
                )}
              </div>
              <button
                type="button"
                className="btn"
                data-testid="wo-add-component-btn"
                onClick={() =>
                  setCompDrafts((prev) => [
                    ...prev,
                    { part_id: "", description: "", qty_required: "1", qty_issued: "0", unit: "ea" },
                  ])
                }
              >
                <Plus size={12} />
                <span>Add Component</span>
              </button>
            </div>

            {compDrafts.length === 0 ? (
              <div style={{ fontSize: "var(--text-sm)", color: "var(--text-secondary)" }}>
                No components attached yet. Click Add Component to specify required parts or raw stock.
              </div>
            ) : (
              <div style={{ display: "flex", flexDirection: "column", gap: 8 }}>
                {compDrafts.map((row, idx) => {
                  const availEntry = editCompAvailByPart.get(row.part_id.trim());
                  const fallbackStock = stockFallbackByPart.get(stockKey(editingCompJob.plantId, row.part_id.trim()));
                  const onHandNum = availEntry
                    ? parseDecimal(availEntry.on_hand)
                    : fallbackStock
                      ? fallbackStock.onHand
                      : null;
                  const availableNum = availEntry
                    ? parseDecimal(availEntry.available)
                    : fallbackStock
                      ? fallbackStock.available
                      : null;
                  const reqRemaining = Math.max(0, parseDecimal(row.qty_required) - parseDecimal(row.qty_issued));
                  const isShort = availableNum !== null && reqRemaining > availableNum;

                  return (
                    <div
                      key={idx}
                      style={{
                        display: "flex",
                        flexDirection: "column",
                        gap: 6,
                        padding: 8,
                        borderRadius: "var(--radius-sm)",
                        border: `1px solid ${isShort ? "var(--status-red)" : "var(--border-hairline)"}`,
                        background: "var(--bg-panel)",
                      }}
                    >
                      <div
                        style={{
                          display: "grid",
                          gridTemplateColumns: "1.3fr 1.4fr 0.65fr 0.65fr 0.65fr auto",
                          gap: 8,
                          alignItems: "end",
                        }}
                      >
                        <div className="field">
                          <label>Part ID</label>
                          <input
                            className="input mono"
                            list="mes-part-options"
                            required
                            value={row.part_id}
                            onChange={(e) => {
                              const val = e.target.value;
                              const matched = itemsList.find((it) => it.id === val || it.sku === val);
                              setCompDrafts((prev) =>
                                prev.map((c, i) =>
                                  i === idx
                                    ? {
                                        ...c,
                                        part_id: val,
                                        ...(matched ? { description: matched.name, unit: matched.base_unit || c.unit } : {}),
                                      }
                                    : c,
                                ),
                              );
                            }}
                          />
                        </div>
                        <div className="field">
                          <label>Description</label>
                          <input
                            className="input"
                            value={row.description}
                            onChange={(e) =>
                              setCompDrafts((prev) =>
                                prev.map((c, i) => (i === idx ? { ...c, description: e.target.value } : c)),
                              )
                            }
                          />
                        </div>
                        <div className="field">
                          <label>Qty Req</label>
                          <input
                            className="input mono num"
                            required
                            value={row.qty_required}
                            onChange={(e) =>
                              setCompDrafts((prev) =>
                                prev.map((c, i) => (i === idx ? { ...c, qty_required: e.target.value } : c)),
                              )
                            }
                          />
                        </div>
                        <div
                          className="field"
                          title="Issued WIP is recorded through material kitting and stock issues and cannot be overwritten directly."
                        >
                          <label>Qty Issued</label>
                          <input
                            className="input mono num"
                            data-testid={`wo-comp-qty-issued-${idx}`}
                            value={row.qty_issued}
                            readOnly
                            disabled
                            aria-readonly="true"
                            title="Issued WIP is recorded through material kitting and stock issues and cannot be overwritten directly."
                            style={{
                              background: "var(--bg-subtle)",
                              color: "var(--text-muted)",
                              opacity: 0.78,
                              cursor: "not-allowed",
                            }}
                          />
                        </div>
                        <div className="field">
                          <label>Unit</label>
                          <select
                            className="select mono"
                            value={row.unit}
                            onChange={(e) =>
                              setCompDrafts((prev) =>
                                prev.map((c, i) => (i === idx ? { ...c, unit: e.target.value } : c)),
                              )
                            }
                          >
                            {unitOptions.map(u => <option key={u.value} value={u.value}>{u.label}</option>)}
                          </select>
                        </div>
                        <button
                          type="button"
                          className="btn btn-icon btn-ghost"
                          title="Remove component"
                          aria-label={`Remove component ${idx + 1}`}
                          onClick={() => setCompDrafts((prev) => prev.filter((_, i) => i !== idx))}
                        >
                          <Trash2 size={13} />
                        </button>
                      </div>

                      {/* Live On Hand / Available indicator */}
                      <div
                        data-testid={`wo-comp-avail-${idx}`}
                        style={{
                          display: "flex",
                          alignItems: "center",
                          justifyContent: "space-between",
                          gap: 8,
                          flexWrap: "wrap",
                          fontSize: "var(--text-xs)",
                          color: "var(--text-secondary)",
                          paddingTop: 4,
                          borderTop: "1px dashed var(--border-hairline)",
                        }}
                      >
                        <div style={{ display: "inline-flex", alignItems: "center", gap: 8, flexWrap: "wrap" }}>
                          <span className="mono">
                            On Hand: <strong>{onHandNum !== null ? onHandNum : "—"}</strong>
                          </span>
                          <span className="mono">
                            Available: <strong>{availableNum !== null ? availableNum : "—"}</strong> {row.unit}
                          </span>
                          {availableNum !== null && (
                            <span className={`badge ${isShort ? "badge-red" : "badge-green"}`} style={{ fontSize: 10 }}>
                              {isShort
                                ? `Short ${Math.max(0, reqRemaining - availableNum).toFixed(2).replace(/\.00$/, "")} ${row.unit}`
                                : "In Stock"}
                            </span>
                          )}
                        </div>
                        {availEntry?.next_po_date && (
                          <span className="mono" style={{ color: "var(--accent-ink)" }}>
                            Next PO: {availEntry.next_po_id ? `${availEntry.next_po_id} · ` : ""}
                            {availEntry.next_po_date} (+{availEntry.incoming_qty})
                          </span>
                        )}
                      </div>
                    </div>
                  );
                })}
              </div>
            )}
          </form>
        )}
      </DrawerModal>

      {/* ===================================================================== */}
      {/* MODAL: Confirm Work Order Operation (`POST /ops/work-orders/{id}/confirm`) */}
      {/* ===================================================================== */}
      <DrawerModal
        open={Boolean(confirmingWoJob)}
        onClose={() => setConfirmingWoJob(null)}
        title={confirmingWoJob ? `Confirm Operation · ${confirmingWoJob.workOrderId}` : "Confirm Operation"}
        subtitle="Record good quantity, scrap, and setup/run minutes for this work order step."
        variant="modal"
        width="sm"
        testId="wo-confirm-modal"
        footer={
          <>
            <button type="button" className="btn" onClick={() => setConfirmingWoJob(null)}>
              Cancel
            </button>
            <button
              type="submit"
              form="wo-confirm-form"
              className="btn btn-primary"
              disabled={submittingConfirm}
            >
              <ClipboardCheck size={13} />
              <span>{submittingConfirm ? "Confirming…" : "Post Confirmation"}</span>
            </button>
          </>
        }
      >
        <form id="wo-confirm-form" onSubmit={(e) => void handleConfirmWoSubmit(e)} className="form-grid">
          <div className="field">
            <label htmlFor="wo-conf-seq">Op Sequence</label>
            <input
              id="wo-conf-seq"
              type="number"
              min={1}
              className="input mono num"
              value={confirmSeq}
              onChange={(e) => setConfirmSeq(e.target.value)}
            />
          </div>
          <div className="field">
            <label htmlFor="wo-conf-good">Good Qty</label>
            <input
              id="wo-conf-good"
              className="input mono num"
              required
              value={confirmGoodQty}
              onChange={(e) => setConfirmGoodQty(e.target.value)}
            />
          </div>
          <div className="field">
            <label htmlFor="wo-conf-scrap">Scrap Qty</label>
            <input
              id="wo-conf-scrap"
              className="input mono num"
              value={confirmScrapQty}
              onChange={(e) => setConfirmScrapQty(e.target.value)}
            />
          </div>
          <div className="field">
            <label htmlFor="wo-conf-setup">Setup Minutes</label>
            <input
              id="wo-conf-setup"
              className="input mono num"
              value={confirmSetupMin}
              onChange={(e) => setConfirmSetupMin(e.target.value)}
            />
          </div>
          <div className="field" style={{ gridColumn: "1 / -1" }}>
            <label htmlFor="wo-conf-run">Run Minutes</label>
            <input
              id="wo-conf-run"
              className="input mono num"
              value={confirmRunMin}
              onChange={(e) => setConfirmRunMin(e.target.value)}
            />
          </div>
        </form>
      </DrawerModal>

      {/* ===================================================================== */}
      {/* MODAL: Complete Work Order FG Receipt (`POST /ops/work-orders/{id}/complete`) */}
      {/* ===================================================================== */}
      <DrawerModal
        open={Boolean(completingWoJob)}
        onClose={() => setCompletingWoJob(null)}
        title="Receive finished goods"
        subtitle={completingWoJob ? `${completingWoJob.workOrderId} · ${remainingOn(completingWoJob)} of ${completingWoJob.partId} remaining` : undefined}
        variant="modal"
        width="sm"
        testId="wo-complete-modal"
        footer={
          <>
            <button type="button" className="btn" onClick={() => setCompletingWoJob(null)}>
              Cancel
            </button>
            <button
              type="submit"
              form="wo-complete-form"
              className="btn btn-primary"
              data-testid="confirm-complete-wo-btn"
              disabled={submittingWoComplete}
            >
              <PackageCheck size={13} />
              <span>{submittingWoComplete ? "Completing…" : "Receive Finished Goods"}</span>
            </button>
          </>
        }
      >
        <form id="wo-complete-form" onSubmit={(e) => void handleCompleteWoSubmit(e)} className="form-grid">
          <div className="field">
            <label htmlFor="wo-fg-good">Good Quantity Completed</label>
            <input
              id="wo-fg-good"
              className="input mono num"
              required
              value={woCompleteGoodQty}
              onChange={(e) => setWoCompleteGoodQty(e.target.value)}
            />
          </div>
          <div className="field">
            <label htmlFor="wo-fg-scrap">Scrap Quantity</label>
            <input
              id="wo-fg-scrap"
              className="input mono num"
              value={woCompleteScrapQty}
              onChange={(e) => setWoCompleteScrapQty(e.target.value)}
            />
          </div>
          <div className="field" style={{ gridColumn: "1 / -1" }}>
            <label htmlFor="wo-fg-sloc">Finished Goods Location</label>
            <input
              id="wo-fg-sloc"
              className="input mono"
              value={woCompleteSloc}
              onChange={(e) => setWoCompleteSloc(e.target.value)}
            />
          </div>
          <div className="field" style={{ gridColumn: "1 / -1" }}>
            <label htmlFor="wo-fg-serials">Serial numbers (optional)</label>
            <textarea
              id="wo-fg-serials"
              className="textarea mono"
              rows={3}
              placeholder="One per line"
              value={woCompleteSerials}
              onChange={(e) => setWoCompleteSerials(e.target.value)}
            />
          </div>
          <div className="field" style={{ gridColumn: "1 / -1" }}>
            <label style={{ display: "inline-flex", alignItems: "center", gap: 8, cursor: "pointer" }}>
              <input
                type="checkbox"
                checked={woCompleteClose}
                onChange={(e) => setWoCompleteClose(e.target.checked)}
              />
              <span>Close work order once full quantity is completed</span>
            </label>
          </div>
        </form>
      </DrawerModal>

      {/* ===================================================================== */}
      {/* MODAL: Reschedule Work Order                                          */}
      {/* ===================================================================== */}
      <DrawerModal
        open={Boolean(reschedulingJob)}
        onClose={() => setReschedulingJob(null)}
        title={reschedulingJob ? `Reschedule ${reschedulingJob.workOrderId}` : "Reschedule Work Order"}
        variant="modal"
        width="sm"
        testId="wo-reschedule-modal"
        footer={
          <>
            <button type="button" className="btn" onClick={() => setReschedulingJob(null)}>
              Cancel
            </button>
            <button
              type="submit"
              form="wo-reschedule-form"
              className="btn btn-primary"
              disabled={submittingResched}
            >
              <CalendarClock size={13} />
              <span>{submittingResched ? "Saving…" : "Save Schedule"}</span>
            </button>
          </>
        }
      >
        <form id="wo-reschedule-form" onSubmit={(e) => void handleRescheduleSubmit(e)} className="form-grid">
          <div className="field">
            <label htmlFor="wo-resched-start">Start Date</label>
            <input
              id="wo-resched-start"
              type="date"
              className="input mono"
              value={reschedStartDate}
              onChange={(e) => setReschedStartDate(e.target.value)}
            />
          </div>
          <div className="field">
            <label htmlFor="wo-resched-due">Due Date</label>
            <input
              id="wo-resched-due"
              type="date"
              className="input mono"
              required
              value={reschedDueDate}
              onChange={(e) => setReschedDueDate(e.target.value)}
            />
          </div>
          <div className="field" style={{ gridColumn: "1 / -1" }}>
            <label htmlFor="wo-resched-reason">Reason</label>
            <input
              id="wo-resched-reason"
              className="input"
              value={reschedReason}
              onChange={(e) => setReschedReason(e.target.value)}
            />
          </div>
        </form>
      </DrawerModal>

      {/* ===================================================================== */}
      {/* MODAL: Split Work Order (`POST /ops/work-orders/{id}/split`)          */}
      {/* ===================================================================== */}
      <DrawerModal
        open={Boolean(splittingWoJob)}
        onClose={() => setSplittingWoJob(null)}
        title={splittingWoJob ? `Split Work Order · ${splittingWoJob.workOrderId}` : "Split Work Order"}
        subtitle={
          splittingWoJob
            ? `Split a partial lot out of ${splittingWoJob.workOrderId} (${Math.max(0, splittingWoJob.targetQty - splittingWoJob.goodQty)} EA remaining) into an independent child work order.`
            : undefined
        }
        variant="modal"
        width="sm"
        testId="wo-split-modal"
        footer={
          <>
            <button type="button" className="btn" onClick={() => setSplittingWoJob(null)}>
              Cancel
            </button>
            <button
              type="submit"
              form="wo-split-form"
              className="btn btn-primary"
              data-testid="wo-split-confirm-btn"
              disabled={submittingWoSplit}
            >
              <Split size={13} />
              <span>{submittingWoSplit ? "Splitting…" : "Split Work Order"}</span>
            </button>
          </>
        }
      >
        {splittingWoJob && (
          <form id="wo-split-form" onSubmit={(e) => void handleSplitWoSubmit(e)} className="form-grid">
            <div className="field">
              <label htmlFor="wo-split-qty">Split Quantity (Child WO)</label>
              <input
                id="wo-split-qty"
                className="input mono num"
                data-testid="wo-split-qty-input"
                required
                value={splitWoQty}
                onChange={(e) => setSplitWoQty(e.target.value)}
              />
            </div>
            <div className="field">
              <label htmlFor="wo-split-due">Child Due Date</label>
              <input
                id="wo-split-due"
                type="date"
                className="input mono"
                data-testid="wo-split-due-date"
                value={splitWoDueDate}
                onChange={(e) => setSplitWoDueDate(e.target.value)}
              />
            </div>
            <div className="field" style={{ gridColumn: "1 / -1" }}>
              <label
                htmlFor="wo-split-rush"
                style={{ display: "inline-flex", alignItems: "center", gap: 8, cursor: "pointer" }}
              >
                <input
                  id="wo-split-rush"
                  type="checkbox"
                  data-testid="wo-split-rush-checkbox"
                  checked={splitWoIsRush}
                  onChange={(e) => setSplitWoIsRush(e.target.checked)}
                />
                <span>
                  <strong>Mark split order as Rush</strong> — pin to the top of the dispatch queue
                </span>
              </label>
            </div>
            <div className="field" style={{ gridColumn: "1 / -1" }}>
              <label htmlFor="wo-split-reason">Reason</label>
              <input
                id="wo-split-reason"
                className="input"
                data-testid="wo-split-reason-input"
                value={splitWoReason}
                onChange={(e) => setSplitWoReason(e.target.value)}
              />
            </div>
          </form>
        )}
      </DrawerModal>

      {/* ===================================================================== */}
      {/* MODAL: Cancel Work Order                                              */}
      {/* ===================================================================== */}
      <DrawerModal
        open={Boolean(cancellingJob)}
        onClose={() => setCancellingJob(null)}
        title={cancellingJob ? `Cancel Work Order ${cancellingJob.workOrderId}` : "Cancel Work Order"}
        subtitle="Stops shop-floor execution and releases remaining open demand."
        variant="modal"
        width="sm"
        testId="wo-cancel-modal"
        footer={
          <>
            <button type="button" className="btn" onClick={() => setCancellingJob(null)}>
              Keep Open
            </button>
            <button
              type="submit"
              form="wo-cancel-form"
              className="btn btn-danger"
              disabled={submittingCancel}
            >
              <XCircle size={13} />
              <span>{submittingCancel ? "Cancelling…" : "Cancel Work Order"}</span>
            </button>
          </>
        }
      >
        <form id="wo-cancel-form" onSubmit={(e) => void handleCancelWoSubmit(e)} style={{ display: "flex", flexDirection: "column", gap: 12 }}>
          <div className="field">
            <label htmlFor="wo-cancel-reason">Cancellation Reason</label>
            <input
              id="wo-cancel-reason"
              className="input"
              value={cancelReason}
              onChange={(e) => setCancelReason(e.target.value)}
            />
          </div>
        </form>
      </DrawerModal>

      {/* Modal: Release work order and component availability check */}
      <WoReleaseModal
        job={releasingJob}
        activeTenant={activeTenant}
        activeCompany={activeCompany}
        isLiveServerConnected={isLiveServerConnected}
        liveAuthenticated={liveAuthenticated}
        onClose={() => setReleasingJob(null)}
        onReleased={async (woId) => {
          if (isLiveServerConnected) {
            await invalidateLiveMes(woId);
          } else {
            setPreviewJobs((prev) =>
              prev.map((j) => (j.workOrderId === woId ? { ...j, rawStatus: "released" } : j)),
            );
          }
        }}
        navigate={navigate}
        pushToast={pushToast}
        reportApiError={reportApiError}
      />

      {/* Bulk Reschedule Modal */}
      <DrawerModal
        open={bulkReschedOpen}
        onClose={() => setBulkReschedOpen(false)}
        title={`Bulk Reschedule (${selectedCohvIds.size})`}
        subtitle="Update the due date for all selected open work orders."
        variant="modal"
        width="sm"
        testId="wo-bulk-reschedule-modal"
        footer={
          <>
            <button type="button" className="btn" onClick={() => setBulkReschedOpen(false)}>
              Cancel
            </button>
            <button
              type="submit"
              form="wo-bulk-reschedule-form"
              className="btn btn-primary"
              data-testid="wo-bulk-reschedule-submit-btn"
              disabled={bulkBusy}
            >
              <CalendarClock size={13} />
              <span>{bulkBusy ? "Updating…" : "Apply Due Date"}</span>
            </button>
          </>
        }
      >
        <form
          id="wo-bulk-reschedule-form"
          onSubmit={(e) => void handleBulkRescheduleSubmit(e)}
          style={{ display: "flex", flexDirection: "column", gap: 12 }}
        >
          <div className="field">
            <label htmlFor="wo-bulk-resched-due">New Due Date</label>
            <input
              id="wo-bulk-resched-due"
              type="date"
              className="input mono"
              data-testid="wo-bulk-resched-due-input"
              required
              value={bulkReschedDueDate}
              onChange={(e) => setBulkReschedDueDate(e.target.value)}
            />
          </div>
          <div className="field">
            <label htmlFor="wo-bulk-resched-reason">Reason</label>
            <input
              id="wo-bulk-resched-reason"
              className="input"
              value={bulkReschedReason}
              onChange={(e) => setBulkReschedReason(e.target.value)}
              placeholder="Reason for schedule change"
            />
          </div>
        </form>
      </DrawerModal>

      {/* Complete Operation Drawer (MES Clocking) */}
      <DrawerModal
        open={Boolean(completingJob)}
        onClose={() => setCompletingJob(null)}
        title={completingJob ? `Complete Operation · ${completingJob.workOrderId}` : "Complete Operation"}
        subtitle="Finalizes labor and machine timers and posts direct labor and overhead into WIP."
        variant="modal"
        width="sm"
        footer={
          <>
            <button type="button" className="btn" onClick={() => setCompletingJob(null)}>
              Cancel
            </button>
            <button type="submit" form="mes-complete-op-form" className="btn btn-primary">
              Confirm Completion
            </button>
          </>
        }
      >
        {completingJob && (
          <form
            id="mes-complete-op-form"
            onSubmit={handleSubmitCompleteOperation}
            style={{ display: "flex", flexDirection: "column", gap: 12 }}
          >
            <div className="field">
              <label htmlFor="mes-comp-seq">Routing Step Seq</label>
              <input
                id="mes-comp-seq"
                type="number"
                className="input mono num"
                min={1}
                value={completeOpSeq}
                onChange={(e) => setCompleteOpSeq(e.target.value)}
                required
              />
            </div>
            <div className="field">
              <label htmlFor="mes-comp-good">Good Quantity Completed</label>
              <input
                id="mes-comp-good"
                className="input mono num"
                value={completeGoodQty}
                onChange={(e) => setCompleteGoodQty(e.target.value)}
                required
              />
            </div>
            <div className="field">
              <label htmlFor="mes-comp-scrap">Scrap Quantity</label>
              <input
                id="mes-comp-scrap"
                className="input mono num"
                value={completeScrapQty}
                onChange={(e) => setCompleteScrapQty(e.target.value)}
                required
              />
            </div>
          </form>
        )}
      </DrawerModal>
    </>
  );
}
