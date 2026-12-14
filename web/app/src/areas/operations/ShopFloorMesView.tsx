import React, { useEffect, useMemo, useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import {
  ArrowUpDown,
  CalendarClock,
  CheckCircle2,
  ClipboardCheck,
  DollarSign,
  FileText,
  Flame,
  LayoutGrid,
  ListChecks,
  Moon,
  PackageCheck,
  PackageOpen,
  Play,
  Plus,
  Printer,
  QrCode,
  RefreshCw,
  RotateCcw,
  Split,
  Square,
  Table2,
  Trash2,
  Wrench,
  XCircle,
} from "lucide-react";
import { bomcadApi, BomcadApiError, formatApiError } from "../../api/client";
import { useQueryErrorToast } from "../../api/useQueryErrorToast";
import { DrawerModal } from "../../components/DrawerModal";
import { WoReleaseModal } from "./WoReleaseModal";
import {
  formatMoney,
  parseDecimal,
  todayIsoDate,
  triggerBlobDownload,
} from "../../lib/format";
import { consumeNavHint, useNavHintListener } from "../../lib/navHints";
import { hasNativeBarcodeScanner, scanBarcodeNative } from "../../lib/nativeBridge";
import { useAppState } from "../../state/AppStateContext";
import type {
  ClockAction,
  ItemRecord,
  MesExecutionDto,
  PlantRecord,
  WorkOrderComponentAvailability,
  WorkOrderComponentRecord,
} from "../../types/domain";

type ClockPhase = "setup" | "run" | "unattended_spindle";
type WoPriority = "normal" | "high" | "rush";
type WoViewMode = "cards" | "table";
type WoFilterPill = "all" | "rush" | "missing_parts" | "overdue" | "running" | "planned" | "on_hold";
type WoSortMode = "due_asc" | "due_desc" | "priority";

interface MesJob {
  workOrderId: string;
  partId: string;
  revision: string;
  plantId: string;
  startDate: string;
  dueDate: string;
  rawStatus: string;
  priority: WoPriority;
  isRush: boolean;
  components: WorkOrderComponentRecord[];
  opSeq: string;
  routingStepSeq: number;
  station: string;
  operator: string;
  status: "Running" | "Idle" | "QA Hold" | "Completed" | "Cancelled";
  phase: ClockPhase;
  hasActiveExecution: boolean;
  goodQty: number;
  scrapQty: number;
  targetQty: number;
  actualLabor: string;
  actualMaterial: string;
  actualOverhead: string;
  actualOutside: string;
  actualScrap: string;
  quotedTotal?: string;
}

interface ComponentDraftRow {
  part_id: string;
  description: string;
  qty_required: string;
  qty_issued: string;
  unit: string;
}

const UNIT_OPTIONS = ["ea", "in", "ft", "mm", "lb", "kg", "hr", "set", "pack", "gal", "l"] as const;

function addDaysIso(isoDate: string, days: number): string {
  const base = isoDate && /^\d{4}-\d{2}-\d{2}$/.test(isoDate) ? new Date(`${isoDate}T00:00:00Z`) : new Date();
  base.setUTCDate(base.getUTCDate() + days);
  return base.toISOString().slice(0, 10);
}

const INITIAL_JOBS: MesJob[] = [
  {
    workOrderId: "WO-8821",
    partId: "PRT-MNT-401",
    revision: "C",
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
    hasActiveExecution: true,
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
    hasActiveExecution: false,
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

function normalizeComponents(raw: unknown): WorkOrderComponentRecord[] {
  if (!Array.isArray(raw)) return [];
  return (raw as Array<Record<string, unknown>>)
    .filter((c) => c && typeof c === "object" && String(c.part_id ?? c.item_id ?? "").trim().length > 0)
    .map((c) => ({
      part_id: String(c.part_id ?? c.item_id ?? ""),
      description: String(c.description ?? c.part_id ?? c.item_id ?? ""),
      qty_required: String(c.qty_required ?? c.qty ?? "1"),
      qty_issued: String(c.qty_issued ?? "0"),
      unit: String(c.unit ?? "ea"),
    }));
}

function normalizeJobStatus(woStatus: unknown, execStatus?: unknown): MesJob["status"] {
  const s = String(woStatus ?? "").toLowerCase();
  if (s === "cancelled" || s === "canceled") return "Cancelled";
  if (s === "completed" || s === "closed") return "Completed";
  if (s === "on_hold" || s.includes("hold")) return "QA Hold";

  const execStr = String(execStatus ?? "").toLowerCase();
  if (execStr.includes("active") || execStr.includes("running") || execStr.includes("in_progress")) {
    return "Running";
  }
  if (execStr.includes("paused") || execStr.includes("idle")) {
    return "Idle";
  }
  if (execStr.includes("completed")) {
    return "Completed";
  }
  if (s === "in_progress") return "Running";
  return "Idle";
}

function mapLiveWorkOrdersToJobs(
  items: Array<{ id: string; version: number; archived: boolean; data: Record<string, unknown> }>,
  executions: MesExecutionDto[],
  operatorFallback: string,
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
      const station = String(exec?.station_id ?? `WC-${plantId}-SHOP`);
      const phase = normalizePhase(exec?.phase ?? (d.status === "in_progress" ? "run" : "setup"));
      const rawStatus = String(d.status ?? "released").toLowerCase();
      const status = normalizeJobStatus(rawStatus, exec?.status);
      const execStatusLower = String(exec?.status ?? "").toLowerCase();
      const hasActiveExecution = Boolean(
        exec &&
          !execStatusLower.includes("completed") &&
          !execStatusLower.includes("cancelled"),
      );
      const { priority, isRush } = normalizePriority(d.priority, d.is_rush);

      return {
        workOrderId: woId,
        partId: String(d.item_id ?? d.part_id ?? "PART"),
        revision: String(d.revision ?? "A"),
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
        hasActiveExecution,
        goodQty: parseDecimal(String(exec?.good_qty ?? d.qty_completed ?? d.completed_qty ?? "0")),
        scrapQty: parseDecimal(String(exec?.scrap_qty ?? d.qty_scrapped ?? d.scrapped_qty ?? "0")),
        targetQty: parseDecimal(
          String(
            d.qty_ordered ??
              (d.planned_qty && typeof d.planned_qty === "object"
                ? (d.planned_qty as { value?: string }).value
                : d.planned_qty) ??
              "1",
          ),
        ),
        actualLabor: String(d.actual_labor_cost ?? d.wip_labor_cost ?? "0.00"),
        actualMaterial: String(d.actual_material_cost ?? d.wip_material_cost ?? "0.00"),
        actualOverhead: String(d.actual_overhead_cost ?? d.wip_machine_cost ?? "0.00"),
        actualOutside: String(d.actual_outside_cost ?? "0.00"),
        actualScrap: String(d.actual_scrap_cost ?? d.wip_scrapped_cost ?? "0.00"),
        quotedTotal: d.quoted_total !== undefined && d.quoted_total !== null ? String(d.quoted_total) : undefined,
      };
    });
}

export function ShopFloorMesView() {
  const {
    activeTenant,
    tenants,
    authUser,
    isLiveServerConnected,
    liveAuthenticated,
    navigate,
    inspect,
    pushToast,
    reportApiError,
  } = useAppState();
  const queryClient = useQueryClient();

  const activeTenantObj = useMemo(
    () => tenants.find((t) => t.slug === activeTenant),
    [tenants, activeTenant],
  );
  const activeCompany = activeTenantObj?.companies?.[0] ?? "US01";
  const operatorLabel = authUser?.display_name ?? authUser?.email ?? "Shop Operator";

  const [previewJobs, setPreviewJobs] = useState<MesJob[]>(INITIAL_JOBS);
  const [liveOverrides, setLiveOverrides] = useState<Record<string, Partial<MesJob>>>({});
  const [selectedWo, setSelectedWo] = useState<string>(INITIAL_JOBS[0].workOrderId);

  // View mode & COHV Control Table controls
  const [viewMode, setViewMode] = useState<WoViewMode>("cards");
  const [cohvFilter, setCohvFilter] = useState<WoFilterPill>("all");
  const [cohvSort, setCohvSort] = useState<WoSortMode>("due_asc");
  const [selectedCohvIds, setSelectedCohvIds] = useState<Set<string>>(new Set());
  const [bulkBusy, setBulkBusy] = useState(false);

  // Release & Missing-Parts Check modal (`GET /availability` + `POST /release`)
  const [releasingJob, setReleasingJob] = useState<MesJob | null>(null);

  useNavHintListener(() => {
    const modeHint = consumeNavHint("bomcad.mes.viewMode");
    if (modeHint === "table" || modeHint === "cards") {
      setViewMode(modeHint);
    }
    const focusId =
      consumeNavHint("bomcad.mes.focusWorkOrderId") ?? consumeNavHint("bomcad.mes.focusWoId");
    if (focusId) {
      setSelectedWo(focusId);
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
  const [submittingNewWo, setSubmittingNewWo] = useState(false);

  // Modal: Edit Components & Rush (`PUT /ops/work-orders/{id}/components` - CO02)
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

  useQueryErrorToast("Work orders", workOrdersQuery.error, liveAuthenticated);
  useQueryErrorToast("Ops work orders", opsWorkOrdersQuery.error, liveAuthenticated, {
    ignoreStatuses: [404, 405],
  });
  useQueryErrorToast("MES executions", executionsQuery.error, liveAuthenticated, {
    ignoreStatuses: [404, 405],
  });

  const itemsList = useMemo<ItemRecord[]>(
    () => (itemsQuery.data?.items ?? []).filter((i) => !i.archived).map((i) => i.data),
    [itemsQuery.data],
  );
  const plantsList = useMemo<PlantRecord[]>(
    () => (plantsQuery.data?.items ?? []).filter((p) => !p.archived).map((p) => p.data),
    [plantsQuery.data],
  );
  const defaultPlantId = plantsList[0]?.plant_id ?? `${activeCompany}-01`;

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
    return mapLiveWorkOrdersToJobs(mergedItems, execs, operatorLabel).map((job) => ({
      ...job,
      ...(liveOverrides[job.workOrderId] ?? {}),
    }));
  }, [
    isLiveServerConnected,
    previewJobs,
    workOrdersQuery.data,
    opsWorkOrdersQuery.data,
    executionsQuery.data,
    operatorLabel,
    liveOverrides,
  ]);

  useEffect(() => {
    if (jobs.length === 0) {
      if (isLiveServerConnected) setSelectedWo("");
      return;
    }
    if (!jobs.some((j) => j.workOrderId === selectedWo)) {
      setSelectedWo(jobs[0].workOrderId);
    }
  }, [jobs, selectedWo, isLiveServerConnected]);

  const selectedJob = useMemo(
    () => jobs.find((j) => j.workOrderId === selectedWo) ?? jobs[0] ?? null,
    [jobs, selectedWo],
  );

  const costingQuery = useQuery({
    queryKey: ["wo-costing", activeTenant, selectedJob?.workOrderId ?? ""],
    queryFn: () =>
      bomcadApi.getWorkOrderCosting(activeTenant, selectedJob!.workOrderId, {
        company: activeCompany,
      }),
    enabled: liveAuthenticated && Boolean(selectedJob?.workOrderId),
    retry: false,
  });

  // Live availability inside Edit Components (CO02) modal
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

  const stockFallbackByPart = useMemo(() => {
    const map = new Map<string, { onHand: number; available: number }>();
    const raw = stockLedgerQuery.data;
    if (raw && Array.isArray(raw.positions)) {
      for (const pos of raw.positions as Array<Record<string, unknown>>) {
        const pid = String(pos.part_id ?? "").trim();
        if (!pid) continue;
        const bucketRaw = pos.bucket;
        const bucketStr =
          typeof bucketRaw === "string"
            ? bucketRaw.toLowerCase()
            : bucketRaw && typeof bucketRaw === "object"
              ? String((bucketRaw as Record<string, unknown>).kind ?? "unrestricted").toLowerCase()
              : "unrestricted";
        if (bucketStr !== "unrestricted") continue;
        const oh = parseDecimal(String(pos.on_hand ?? "0"));
        const res = parseDecimal(String(pos.reserved ?? "0"));
        const av = pos.available !== undefined ? parseDecimal(String(pos.available)) : Math.max(0, oh - res);
        const prev = map.get(pid) ?? { onHand: 0, available: 0 };
        map.set(pid, { onHand: prev.onHand + oh, available: prev.available + Math.max(0, av) });
      }
    }
    return map;
  }, [stockLedgerQuery.data]);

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
    if (!isLiveServerConnected || !stockLedgerQuery.data) return 0;
    let missing = 0;
    for (const c of job.components) {
      if (nonInventoryItemIds.has(c.part_id)) continue;
      const remaining = Math.max(0, parseDecimal(c.qty_required) - parseDecimal(c.qty_issued ?? "0"));
      if (remaining <= 0) continue;
      const avail = stockFallbackByPart.get(c.part_id)?.available ?? 0;
      if (avail < remaining) missing += 1;
    }
    return missing;
  };

  const cohvCounts = useMemo(() => {
    return {
      all: jobs.length,
      rush: jobs.filter((j) => j.isRush).length,
      missing_parts: jobs.filter((j) => getJobMissingComponentsCount(j) > 0).length,
      overdue: jobs.filter((j) => isJobOverdue(j)).length,
      running: jobs.filter((j) => j.status === "Running" || j.rawStatus === "in_progress").length,
      planned: jobs.filter((j) => isJobPlanned(j)).length,
      on_hold: jobs.filter((j) => j.status === "QA Hold" || j.rawStatus === "on_hold").length,
    };
  }, [jobs, todayIso, stockFallbackByPart, nonInventoryItemIds, isLiveServerConnected, stockLedgerQuery.data]);

  const filteredSortedCohvJobs = useMemo(() => {
    const filtered = jobs.filter((j) => {
      switch (cohvFilter) {
        case "rush":
          return j.isRush;
        case "missing_parts":
          return getJobMissingComponentsCount(j) > 0;
        case "overdue":
          return isJobOverdue(j);
        case "running":
          return j.status === "Running" || j.rawStatus === "in_progress";
        case "planned":
          return isJobPlanned(j);
        case "on_hold":
          return j.status === "QA Hold" || j.rawStatus === "on_hold";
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
  }, [jobs, cohvFilter, cohvSort, todayIso, stockFallbackByPart, nonInventoryItemIds, isLiveServerConnected, stockLedgerQuery.data]);

  const getDisplayWoStatus = (job: MesJob): { label: string; badgeClass: string } => {
    if (isJobPlanned(job)) return { label: "Planned", badgeClass: "badge-amber" };
    if (job.status === "Running") return { label: "Running", badgeClass: "badge-green" };
    if (job.status === "QA Hold") return { label: "On Hold", badgeClass: "badge-red" };
    if (job.status === "Cancelled") return { label: "Cancelled", badgeClass: "badge-red" };
    if (job.status === "Completed") return { label: "Completed", badgeClass: "badge-blue" };
    if (job.rawStatus === "released") return { label: "Released", badgeClass: "badge-teal" };
    return { label: job.status, badgeClass: "badge-neutral" };
  };

  const getComponentReadinessBadge = (job: MesJob): { label: string; badgeClass: string } => {
    if (job.components.length === 0) {
      return { label: "No BOM", badgeClass: "badge-neutral" };
    }
    if (isJobFullyKitted(job)) {
      return { label: "Kitted ✓", badgeClass: "badge-green" };
    }
    const missingCount = getJobMissingComponentsCount(job);
    if (missingCount > 0) {
      return { label: `Missing ${missingCount}`, badgeClass: "badge-red" };
    }
    if (isLiveServerConnected && stockLedgerQuery.data) {
      return { label: "Ready", badgeClass: "badge-green" };
    }
    const fullyIssued = job.components.filter(
      (c) => parseDecimal(c.qty_issued ?? "0") >= parseDecimal(c.qty_required),
    ).length;
    if (fullyIssued > 0) {
      return { label: `Partial ${fullyIssued}/${job.components.length}`, badgeClass: "badge-amber" };
    }
    return { label: `0/${job.components.length} kit`, badgeClass: isJobPlanned(job) ? "badge-amber" : "badge-neutral" };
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
          title: `Released ${releasedCount} work order(s)`,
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
        title: `Traveler PDF preview for ${selectedJobs.length} work order(s)`,
        detail: "Connect to your Bomcad workspace to download signed QR shop traveler PDFs.",
      });
      return;
    }
    setBulkBusy(true);
    let downloaded = 0;
    try {
      for (const job of selectedJobs) {
        try {
          const { blob, filename } = await bomcadApi.downloadTravelerPdf(activeTenant, {
            work_order_id: job.workOrderId,
            part_number: job.partId,
            revision: job.revision,
            quantity: String(job.targetQty),
            company: activeCompany,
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
          title: `Downloaded ${downloaded} QR Traveler PDF(s)`,
        });
      }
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
      queryClient.invalidateQueries({ queryKey: ["master", activeTenant, "work-orders"] }),
      queryClient.invalidateQueries({ queryKey: ["master-work-orders", activeTenant] }),
      queryClient.invalidateQueries({ queryKey: ["ops-work-orders", activeTenant] }),
      queryClient.invalidateQueries({ queryKey: ["mes-executions", activeTenant] }),
      queryClient.invalidateQueries({ queryKey: ["mrp-cm25", activeTenant] }),
      queryClient.invalidateQueries({ queryKey: ["mrp-md04", activeTenant] }),
      queryClient.invalidateQueries({ queryKey: ["mrp-md07", activeTenant] }),
      queryClient.invalidateQueries({ queryKey: ["ledger-stock", activeTenant] }),
      queryClient.invalidateQueries({ queryKey: ["overview", activeTenant] }),
      ...(woId
        ? [
            queryClient.invalidateQueries({ queryKey: ["wo-costing", activeTenant, woId] }),
            queryClient.invalidateQueries({ queryKey: ["wo-availability", activeTenant, woId] }),
          ]
        : [queryClient.invalidateQueries({ queryKey: ["wo-availability", activeTenant] })]),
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
        setLiveOverrides((prev) => {
          const next = { ...prev };
          delete next[job.workOrderId];
          return next;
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
          ? `Marked ${job.workOrderId} as RUSH`
          : `Cleared RUSH priority on ${job.workOrderId}`,
        detail: nextRush
          ? "Pinned to top of CM25 dispatch board and MRP queues."
          : "Returned work order to normal schedule priority.",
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
        title: `Pick List PDF (CO27) preview for ${job.workOrderId}`,
        detail: "Connect to your Bomcad workspace to download the shop-floor kitting pick sheet PDF.",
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

  // =========================================================================
  // Work Order Creation & Execution Handlers (CO01/CO02/MIGO/CO11N/CO15)
  // =========================================================================

  const openNewWoModal = () => {
    setNewWoPartId(itemsList[0]?.id ?? "");
    setNewWoRevision("A");
    setNewWoQty("10");
    setNewWoPlantId(defaultPlantId);
    const today = todayIsoDate();
    setNewWoStartDate(today);
    setNewWoDueDate(addDaysIso(today, 7));
    setNewWoPriority("normal");
    setNewWoIsRush(false);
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
    const effectiveRush = newWoIsRush || newWoPriority === "rush";
    const effectivePriority: WoPriority = effectiveRush ? "rush" : newWoPriority;

    setSubmittingNewWo(true);
    try {
      if (isLiveServerConnected) {
        const res = await bomcadApi.createWorkOrder(activeTenant, {
          company: activeCompany,
          plant_id: newWoPlantId.trim() || defaultPlantId,
          item_id: itemId,
          revision: newWoRevision.trim() || "A",
          qty_ordered: String(qtyNum),
          start_date: newWoStartDate || todayIsoDate(),
          due_date: newWoDueDate || addDaysIso(newWoStartDate || todayIsoDate(), 7),
          priority: effectivePriority,
          is_rush: effectiveRush,
        });
        const createdId = String(
          (res.record as Record<string, unknown> | undefined)?.id ??
            (res.work_order as Record<string, unknown> | undefined)?.id ??
            "",
        );
        await invalidateLiveMes(createdId);
        if (createdId) setSelectedWo(createdId);
        pushToast({
          tone: "ok",
          title: `Created Work Order${createdId ? ` ${createdId}` : ""}${effectiveRush ? " (RUSH)" : ""}`,
          detail: `${qtyNum} EA of ${itemId} · Due ${newWoDueDate}.`,
        });
      } else {
        const woId = `WO-${String(Date.now()).slice(-4)}`;
        const created: MesJob = {
          workOrderId: woId,
          partId: itemId,
          revision: newWoRevision.trim() || "A",
          plantId: newWoPlantId.trim() || defaultPlantId,
          startDate: newWoStartDate,
          dueDate: newWoDueDate,
          rawStatus: "released",
          priority: effectivePriority,
          isRush: effectiveRush,
          components: [],
          opSeq: `OP10 · Machining ${itemId}`,
          routingStepSeq: 10,
          station: "WC-HAAS-VF4",
          operator: operatorLabel,
          status: "Idle",
          phase: "setup",
          hasActiveExecution: false,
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
          title: `Created Work Order ${woId}${effectiveRush ? " (RUSH)" : ""}`,
          detail: `${qtyNum} EA of ${itemId} · Due ${newWoDueDate}.`,
        });
      }
      setNewWoOpen(false);
    } catch (err) {
      reportApiError("Create Work Order", err);
    } finally {
      setSubmittingNewWo(false);
    }
  };

  const handleKitWorkOrder = async (job: MesJob) => {
    setBusyActionWoId(job.workOrderId);
    try {
      const unissuedLines = job.components
        .map((c) => ({
          item_id: c.part_id,
          rem: Math.max(0, parseDecimal(c.qty_required) - parseDecimal(c.qty_issued ?? "0")),
        }))
        .filter((l) => l.rem > 0)
        .map((l) => ({ item_id: l.item_id, qty: String(l.rem) }));

      if (isLiveServerConnected) {
        await bomcadApi.kitWorkOrder(activeTenant, job.workOrderId, {
          company: activeCompany,
          posting_date: todayIsoDate(),
          storage_location: "MAIN",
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
      pushToast({
        tone: "ok",
        title: `Issued material kit to ${job.workOrderId}`,
        detail:
          unissuedLines.length > 0
            ? `${unissuedLines.length} component line(s) issued from stock to WIP.`
            : "BOM reservations issued from stock to WIP.",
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
        setLiveOverrides((prev) => {
          const next = { ...prev };
          delete next[editingCompJob.workOrderId];
          return next;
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
        detail: `${cleaned.length} component line(s)${effectiveRush ? " · Marked RUSH" : ""}.`,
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
    setCompletingWoJob(job);
    setWoCompleteGoodQty(String(Math.max(1, job.targetQty - job.goodQty)));
    setWoCompleteScrapQty("0");
    setWoCompleteSloc("MAIN");
    setWoCompleteClose(true);
  };

  const handleCompleteWoSubmit = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!completingWoJob) return;
    const goodNum = parseDecimal(woCompleteGoodQty);
    const scrapNum = Math.max(0, parseDecimal(woCompleteScrapQty));
    if (goodNum <= 0) {
      pushToast({ tone: "error", title: "Good quantity to complete must be positive" });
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
        });
        setLiveOverrides((prev) => {
          const next = { ...prev };
          delete next[completingWoJob.workOrderId];
          return next;
        });
        await invalidateLiveMes(completingWoJob.workOrderId);
      } else {
        setPreviewJobs((prev) =>
          prev.map((j) =>
            j.workOrderId === completingWoJob.workOrderId
              ? {
                  ...j,
                  rawStatus: "completed",
                  status: "Completed",
                  hasActiveExecution: false,
                  goodQty: j.goodQty + goodNum,
                  scrapQty: j.scrapQty + scrapNum,
                }
              : j,
          ),
        );
      }
      pushToast({
        tone: "ok",
        title: `Completed Work Order ${completingWoJob.workOrderId}`,
        detail: `Received ${goodNum} EA of ${completingWoJob.partId} into finished goods stock.`,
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
        setLiveOverrides((prev) => {
          const next = { ...prev };
          delete next[cancellingJob.workOrderId];
          return next;
        });
        await invalidateLiveMes(cancellingJob.workOrderId);
      } else {
        setPreviewJobs((prev) =>
          prev.map((j) =>
            j.workOrderId === cancellingJob.workOrderId
              ? { ...j, rawStatus: "cancelled", status: "Cancelled", hasActiveExecution: false }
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

  // =========================================================================
  // Existing MES Clocking & Scrap/Remake Handlers (Preserved 100%)
  // =========================================================================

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
        nextStatus = "Idle";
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
        setLiveOverrides((prev) => ({
          ...prev,
          [job.workOrderId]: {
            status: nextStatus,
            phase: nextPhase,
            hasActiveExecution: true,
          },
        }));
        await invalidateLiveMes(job.workOrderId);
      } catch (err) {
        reportApiError(`MES ${intent} on ${job.workOrderId}`, err);
        return;
      }
    } else {
      setPreviewJobs((prev) =>
        prev.map((j) =>
          j.workOrderId === job.workOrderId
            ? { ...j, status: nextStatus, phase: nextPhase, hasActiveExecution: true }
            : j,
        ),
      );
    }

    pushToast({
      tone: "ok",
      title: toastTitle,
      detail: `${job.station} · Op ${job.routingStepSeq} (${job.operator})`,
    });
  };

  const handleClockIn = async (job: MesJob) => {
    if (job.hasActiveExecution && job.status === "Idle") {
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
        setLiveOverrides((prev) => ({
          ...prev,
          [completingJob.workOrderId]: {
            status: "Completed",
            hasActiveExecution: false,
            goodQty: completingJob.goodQty + goodQtyNum,
            scrapQty: completingJob.scrapQty + scrapQtyNum,
          },
        }));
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
                hasActiveExecution: false,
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
      detail: `Good ${goodQtyNum} / Scrap ${scrapQtyNum} · Labor (5200) & Overhead (5210) absorbed to WIP (1310).`,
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
        detail: "Connect to the live Bomcad server to stream a signed QR shop traveler PDF.",
      });
      return;
    }
    try {
      const { blob, filename } = await bomcadApi.downloadTravelerPdf(activeTenant, {
        work_order_id: job.workOrderId,
        part_number: job.partId,
        revision: job.revision,
        quantity: String(job.targetQty),
        company: activeCompany,
      });
      triggerBlobDownload(blob, filename || `traveler-${job.workOrderId}.pdf`);
      pushToast({ tone: "ok", title: `Downloaded QR Traveler PDF for ${job.workOrderId}` });
    } catch (err) {
      reportApiError(`Traveler PDF (${job.workOrderId})`, err);
    }
  };

  const handleNativeBarcodeScan = async () => {
    try {
      const scanned = await scanBarcodeNative({
        prompt: "Scan Work Order QR / Barcode Traveler",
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

  const costingData = costingQuery.data as Record<string, unknown> | undefined;
  const woErr = workOrdersQuery.isError ? formatApiError(workOrdersQuery.error) : null;

  return (
    <>
      <div className="view-header">
        <div>
          <h1 className="view-title">Shop Floor Execution (MES)</h1>
          <p className="view-subtitle">
            Create and run work orders, kit materials, manage rush priorities &amp; components, clock station time, and complete finished goods.
          </p>
        </div>
        <div className="view-actions" style={{ flexWrap: "wrap" }}>
          <div className="segmented" role="group" aria-label="Work order view mode">
            <button
              type="button"
              className={viewMode === "cards" ? "active" : ""}
              data-testid="wo-view-cards-btn"
              onClick={() => setViewMode("cards")}
            >
              <LayoutGrid size={12} />
              <span>Shop Cards</span>
            </button>
            <button
              type="button"
              className={viewMode === "table" ? "active" : ""}
              data-testid="wo-view-table-btn"
              onClick={() => setViewMode("table")}
            >
              <Table2 size={12} />
              <span>Control Table (COHV)</span>
            </button>
          </div>
          <button
            type="button"
            className="btn btn-primary"
            data-testid="new-work-order-btn"
            onClick={openNewWoModal}
          >
            <Plus size={13} />
            <span>New Work Order</span>
          </button>
          {hasNativeBarcodeScanner() && (
            <button type="button" className="btn" onClick={() => void handleNativeBarcodeScan()}>
              <QrCode size={13} />
              <span>Scan Traveler</span>
            </button>
          )}
        </div>
      </div>

      {isLiveServerConnected && workOrdersQuery.isLoading ? (
        <div className="banner banner-info">Loading live work orders and MES executions…</div>
      ) : isLiveServerConnected && woErr ? (
        <div
          className="banner banner-error"
          style={{ justifyContent: "space-between", alignItems: "center" }}
        >
          <div>
            <strong>Failed to load live work orders ({woErr.title})</strong>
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
              <strong>No active Work Orders in {activeTenant}</strong>
              <div style={{ fontSize: "var(--text-xs)", color: "var(--text-secondary)", marginTop: 4 }}>
                Create a Work Order right here or convert a Planned Order from Planning to start shop floor execution.
              </div>
            </div>
            <div style={{ display: "flex", gap: 8 }}>
              <button type="button" className="btn btn-primary" onClick={openNewWoModal}>
                <Plus size={13} />
                <span>New Work Order</span>
              </button>
              <button type="button" className="btn" onClick={() => navigate("ops.planning")}>
                <span>Open Planning</span>
              </button>
            </div>
          </div>
        </div>
      ) : viewMode === "table" ? (
        /* =================================================================== */
        /* CONTROL TABLE VIEW (COHV / COOIS Multi-Order Cockpit)               */
        /* =================================================================== */
        <div className="card" data-testid="wo-cohv-table">
          <div className="frontline-table-toolbar" style={{ flexWrap: "wrap", gap: 8 }}>
            <div className="segmented" role="group" aria-label="Filter work orders" style={{ flexWrap: "wrap" }}>
              {(
                [
                  ["all", `All (${cohvCounts.all})`],
                  ["rush", `Rush (${cohvCounts.rush})`],
                  ["missing_parts", `Missing Parts (${cohvCounts.missing_parts})`],
                  ["overdue", `Overdue (${cohvCounts.overdue})`],
                  ["running", `Running (${cohvCounts.running})`],
                  ["planned", `Planned (${cohvCounts.planned})`],
                  ["on_hold", `On Hold (${cohvCounts.on_hold})`],
                ] as Array<[WoFilterPill, string]>
              ).map(([key, label]) => (
                <button
                  key={key}
                  type="button"
                  data-testid={`wo-filter-${key}`}
                  className={cohvFilter === key ? "active" : ""}
                  onClick={() => setCohvFilter(key)}
                >
                  {label}
                </button>
              ))}
            </div>
            <div style={{ display: "inline-flex", alignItems: "center", gap: 6, flexWrap: "wrap" }}>
              <button
                type="button"
                className="btn"
                data-testid="wo-cohv-sort-btn"
                onClick={() =>
                  setCohvSort((prev) =>
                    prev === "due_asc" ? "due_desc" : prev === "due_desc" ? "priority" : "due_asc",
                  )
                }
              >
                <ArrowUpDown size={12} />
                <span>
                  Sort:{" "}
                  {cohvSort === "due_asc"
                    ? "Due Date ↑"
                    : cohvSort === "due_desc"
                      ? "Due Date ↓"
                      : "Priority First"}
                </span>
              </button>
              {selectedCohvIds.size > 0 && (
                <>
                  <button
                    type="button"
                    className="btn btn-primary"
                    data-testid="wo-bulk-release-btn"
                    disabled={bulkBusy}
                    onClick={() => void handleBulkReleaseSelected()}
                  >
                    <Play size={12} />
                    <span>Bulk Release ({selectedCohvIds.size})</span>
                  </button>
                  <button
                    type="button"
                    className="btn"
                    data-testid="wo-bulk-travelers-btn"
                    disabled={bulkBusy}
                    onClick={() => void handleBulkPrintTravelers()}
                  >
                    <Printer size={12} />
                    <span>Print Travelers ({selectedCohvIds.size})</span>
                  </button>
                </>
              )}
            </div>
          </div>

          {filteredSortedCohvJobs.length === 0 ? (
            <div className="card-body" style={{ fontSize: "var(--text-sm)", color: "var(--text-secondary)" }}>
              No work orders match the selected filter.
            </div>
          ) : (
            <div className="table-wrap">
              <table className="data-table" style={{ tableLayout: "fixed", width: "100%" }}>
                <colgroup>
                  <col style={{ width: "3%" }} />
                  <col style={{ width: "11%" }} />
                  <col style={{ width: "13%" }} />
                  <col style={{ width: "6%" }} />
                  <col style={{ width: "11%" }} />
                  <col style={{ width: "10.5%" }} />
                  <col style={{ width: "11%" }} />
                  <col style={{ width: "9%" }} />
                  <col style={{ width: "25.5%" }} />
                </colgroup>
                <thead>
                  <tr>
                    <th style={{ padding: "5px 4px" }}>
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
                    <th style={{ padding: "5px 4px", fontSize: "10.5px", overflow: "hidden", textOverflow: "ellipsis" }}>WO #</th>
                    <th style={{ padding: "5px 4px", fontSize: "10.5px", overflow: "hidden", textOverflow: "ellipsis" }}>Part</th>
                    <th className="align-right" style={{ padding: "5px 4px", fontSize: "10.5px", overflow: "hidden", textOverflow: "ellipsis" }}>Qty</th>
                    <th style={{ padding: "5px 4px", fontSize: "10.5px", overflow: "hidden", textOverflow: "ellipsis" }}>Due</th>
                    <th style={{ padding: "5px 4px", fontSize: "10.5px", overflow: "hidden", textOverflow: "ellipsis" }}>Status</th>
                    <th style={{ padding: "5px 4px", fontSize: "10.5px", overflow: "hidden", textOverflow: "ellipsis" }}>Readiness</th>
                    <th style={{ padding: "5px 4px", fontSize: "10.5px", overflow: "hidden", textOverflow: "ellipsis" }}>Work Ctr</th>
                    <th className="align-right" style={{ padding: "5px 5px", fontSize: "10.5px", overflow: "hidden", textOverflow: "ellipsis" }}>Actions</th>
                  </tr>
                </thead>
                <tbody>
                  {filteredSortedCohvJobs.map((job) => {
                    const closed = isJobClosedOrCancelled(job);
                    const planned = isJobPlanned(job);
                    const overdue = isJobOverdue(job);
                    const fullyKitted = isJobFullyKitted(job);
                    const remainingQty = Math.max(0, job.targetQty - job.goodQty);
                    const statusBadge = getDisplayWoStatus(job);
                    const readiness = getComponentReadinessBadge(job);
                    const isBusy = busyActionWoId === job.workOrderId;
                    const isTogglingRush = togglingRushWoId === job.workOrderId;
                    const isDownloadingPick = downloadingPickListWoId === job.workOrderId;
                    const checked = selectedCohvIds.has(job.workOrderId);
                    return (
                      <tr
                        key={job.workOrderId}
                        className={selectedWo === job.workOrderId ? "selected" : undefined}
                        data-testid={`wo-table-row-${job.workOrderId}`}
                        onClick={() => setSelectedWo(job.workOrderId)}
                      >
                        <td style={{ padding: "5px 4px" }} onClick={(e) => e.stopPropagation()}>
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
                        <td
                          className="mono"
                          title={job.workOrderId}
                          style={{
                            padding: "5px 5px",
                            fontSize: "11.5px",
                            fontWeight: 700,
                            overflow: "hidden",
                            textOverflow: "ellipsis",
                            whiteSpace: "nowrap",
                          }}
                        >
                          {job.workOrderId}
                        </td>
                        <td
                          title={`${job.partId} Rev ${job.revision}`}
                          style={{ padding: "5px 5px", overflow: "hidden" }}
                        >
                          <div
                            className="mono"
                            style={{
                              fontSize: "11.5px",
                              fontWeight: 600,
                              overflow: "hidden",
                              textOverflow: "ellipsis",
                              whiteSpace: "nowrap",
                            }}
                          >
                            {job.partId}
                          </div>
                          <div className="mono" style={{ fontSize: "10px", color: "var(--text-muted)" }}>
                            Rev {job.revision}
                          </div>
                        </td>
                        <td
                          className="align-right mono num"
                          style={{
                            padding: "5px 4px",
                            fontSize: "11.5px",
                            whiteSpace: "nowrap",
                            overflow: "hidden",
                            textOverflow: "ellipsis",
                          }}
                        >
                          {job.goodQty}/{job.targetQty}
                        </td>
                        <td
                          className="date-cell"
                          style={{ padding: "5px 4px", fontSize: "11px", overflow: "hidden" }}
                        >
                          <div
                            className="mono date-cell"
                            style={{ color: overdue ? "var(--status-red)" : undefined, fontWeight: overdue ? 700 : 500 }}
                          >
                            {job.dueDate || "—"}
                          </div>
                          {overdue && (
                            <span className="badge badge-red" style={{ fontSize: 9.5, padding: "0 4px", marginTop: 2 }}>
                              Overdue
                            </span>
                          )}
                        </td>
                        <td style={{ padding: "5px 4px", overflow: "hidden" }}>
                          <div style={{ display: "flex", flexDirection: "column", alignItems: "flex-start", gap: 3 }}>
                            <span
                              className={`badge ${statusBadge.badgeClass}`}
                              style={{ fontSize: "10px", padding: "1px 5px" }}
                            >
                              {statusBadge.label}
                            </span>
                            {job.isRush ? (
                              <span
                                className="rush-pill"
                                data-testid={`wo-rush-pill-${job.workOrderId}`}
                                style={{ fontSize: "9.5px", padding: "1px 5px" }}
                              >
                                <Flame size={9} />
                                <span>RUSH</span>
                              </span>
                            ) : job.priority === "high" ? (
                              <span className="badge badge-amber" style={{ fontSize: "9.5px", padding: "1px 5px" }}>
                                HIGH
                              </span>
                            ) : null}
                          </div>
                        </td>
                        <td style={{ padding: "5px 4px", overflow: "hidden" }}>
                          <span
                            className={`badge ${readiness.badgeClass} mono`}
                            style={{ fontSize: "10px", padding: "1px 5px", whiteSpace: "nowrap" }}
                          >
                            {readiness.label}
                          </span>
                        </td>
                        <td
                          className="mono"
                          title={job.station}
                          style={{
                            padding: "5px 5px",
                            fontSize: "10.5px",
                            overflow: "hidden",
                            textOverflow: "ellipsis",
                            whiteSpace: "nowrap",
                          }}
                        >
                          {job.station}
                        </td>
                        <td
                          className="align-right"
                          onClick={(e) => e.stopPropagation()}
                          style={{ padding: "5px 5px", whiteSpace: "normal" }}
                        >
                          {!closed ? (
                            <div style={{ display: "flex", gap: 3, justifyContent: "flex-end", flexWrap: "wrap" }}>
                              {planned && (
                                <button
                                  type="button"
                                  className="btn btn-primary"
                                  data-testid={`wo-release-btn-${job.workOrderId}`}
                                  style={{ padding: "2px 5px", fontSize: "10.5px", height: 22 }}
                                  onClick={() => setReleasingJob(job)}
                                >
                                  <Play size={10} />
                                  <span>Release</span>
                                </button>
                              )}
                              <button
                                type="button"
                                className="btn"
                                data-testid={`wo-kit-btn-${job.workOrderId}`}
                                disabled={isBusy || fullyKitted}
                                style={{ padding: "2px 5px", fontSize: "10.5px", height: 22 }}
                                title={fullyKitted ? "All components already issued" : "Issue component kit to WIP"}
                                onClick={() => void handleKitWorkOrder(job)}
                              >
                                <PackageOpen size={10} />
                                <span>{fullyKitted ? "Kitted ✓" : isBusy ? "…" : "Kit"}</span>
                              </button>
                              <button
                                type="button"
                                className={`btn ${job.isRush ? "btn-danger" : ""}`}
                                data-testid={`wo-rush-toggle-${job.workOrderId}`}
                                disabled={isTogglingRush}
                                style={{ padding: "2px 5px", fontSize: "10.5px", height: 22 }}
                                title={job.isRush ? "Clear Rush priority" : "Mark as Rush (P0)"}
                                onClick={() => void handleToggleWoRush(job)}
                              >
                                <Flame size={10} />
                                <span>{job.isRush ? "Unrush" : "Rush"}</span>
                              </button>
                              {remainingQty > 1 && (
                                <button
                                  type="button"
                                  className="btn"
                                  data-testid={`wo-split-btn-${job.workOrderId}`}
                                  style={{ padding: "2px 5px", fontSize: "10.5px", height: 22 }}
                                  title="Split remaining quantity into a child work order"
                                  onClick={() => openSplitWoModal(job)}
                                >
                                  <Split size={10} />
                                  <span>Split</span>
                                </button>
                              )}
                              <button
                                type="button"
                                className="btn"
                                data-testid={`wo-pick-list-pdf-${job.workOrderId}`}
                                disabled={isDownloadingPick}
                                style={{ padding: "2px 5px", fontSize: "10.5px", height: 22 }}
                                title="Download Pick List / Kitting Sheet PDF (CO27)"
                                onClick={() => void handleDownloadPickListPdf(job)}
                              >
                                <FileText size={10} />
                                <span>{isDownloadingPick ? "…" : "Pick PDF"}</span>
                              </button>
                              <button
                                type="button"
                                className="btn"
                                data-testid={`wo-edit-components-btn-${job.workOrderId}`}
                                style={{ padding: "2px 5px", fontSize: "10.5px", height: 22 }}
                                title="Edit Work Order components (CO02)"
                                onClick={() => openEditComponentsModal(job)}
                              >
                                <ListChecks size={10} />
                                <span>Comp</span>
                              </button>
                              <button
                                type="button"
                                className="btn btn-primary"
                                data-testid={`wo-complete-btn-${job.workOrderId}`}
                                style={{ padding: "2px 5px", fontSize: "10.5px", height: 22 }}
                                title="Complete finished goods receipt"
                                onClick={() => openCompleteWoModal(job)}
                              >
                                <PackageCheck size={10} />
                                <span>Done</span>
                              </button>
                              <button
                                type="button"
                                className="btn"
                                data-testid={`wo-reschedule-btn-${job.workOrderId}`}
                                style={{ padding: "2px 5px", fontSize: "10.5px", height: 22 }}
                                title="Reschedule start/due dates"
                                onClick={() => openRescheduleModal(job)}
                              >
                                <CalendarClock size={10} />
                                <span>Sched</span>
                              </button>
                            </div>
                          ) : (
                            <div style={{ display: "flex", gap: 3, justifyContent: "flex-end", flexWrap: "wrap" }}>
                              <button
                                type="button"
                                className="btn btn-ghost"
                                data-testid={`wo-pick-list-pdf-${job.workOrderId}`}
                                style={{ padding: "2px 5px", fontSize: "10.5px", height: 22 }}
                                onClick={() => void handleDownloadPickListPdf(job)}
                                title="Download Pick List PDF (CO27)"
                              >
                                <FileText size={11} />
                                <span>Pick PDF</span>
                              </button>
                              <button
                                type="button"
                                className="btn btn-ghost"
                                style={{ padding: "2px 5px", fontSize: "10.5px", height: 22 }}
                                onClick={() => void handleDownloadTraveler(job)}
                                title="Download QR Shop Traveler PDF"
                              >
                                <Printer size={11} />
                              </button>
                            </div>
                          )}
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
            const totalCost =
              parseDecimal(job.actualLabor) +
              parseDecimal(job.actualMaterial) +
              parseDecimal(job.actualOverhead) +
              parseDecimal(job.actualOutside);
            const isClosedOrCancelled = isJobClosedOrCancelled(job);
            const isPlanned = isJobPlanned(job);
            const fullyKitted = isJobFullyKitted(job);
            const remainingQty = Math.max(0, job.targetQty - job.goodQty);
            const statusBadge = getDisplayWoStatus(job);
            const isBusy = busyActionWoId === job.workOrderId;
            const isTogglingRush = togglingRushWoId === job.workOrderId;
            const isDownloadingPick = downloadingPickListWoId === job.workOrderId;

            return (
              <div
                key={job.workOrderId}
                className="card"
                data-testid={`wo-card-${job.workOrderId}`}
                onClick={() => {
                  setSelectedWo(job.workOrderId);
                  inspect({
                    id: job.workOrderId,
                    kind: "MES Work Order",
                    area: "operations",
                    title: `${job.partId} · ${job.opSeq}`,
                    status: {
                      label: job.isRush ? `${job.status} · RUSH` : job.status,
                      tone:
                        job.isRush
                          ? "red"
                          : job.status === "Running"
                            ? "green"
                            : job.status === "QA Hold" || job.status === "Cancelled"
                              ? "red"
                              : job.status === "Completed"
                                ? "blue"
                                : "neutral",
                    },
                    deepLink: `bomcad://${activeTenant}/operations/mes/${job.workOrderId}`,
                    sections: [
                      {
                        title: "Schedule & Priority",
                        items: [
                          { label: "Priority", value: job.isRush ? "RUSH" : job.priority.toUpperCase(), tone: job.isRush ? "red" : undefined },
                          { label: "Due Date", value: job.dueDate || "—", mono: true },
                          { label: "Start Date", value: job.startDate || "—", mono: true },
                          { label: "Components", value: `${job.components.length} line(s)`, mono: true },
                        ],
                      },
                      {
                        title: "Live Job Costing",
                        items: [
                          { label: "Station", value: job.station, mono: true },
                          { label: "Clock Phase", value: formatPhaseLabel(job.phase), mono: true },
                          { label: "Operator", value: job.operator },
                          {
                            label: "Good / Scrap / Target",
                            value: `${job.goodQty} / ${job.scrapQty} / ${job.targetQty}`,
                            mono: true,
                          },
                          { label: "Direct Material", value: formatMoney(job.actualMaterial), mono: true },
                          { label: "Direct Labor", value: formatMoney(job.actualLabor), mono: true },
                          { label: "Machine Overhead", value: formatMoney(job.actualOverhead), mono: true },
                          { label: "Total Actual WIP", value: formatMoney(totalCost), mono: true },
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
                }}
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
                    <Wrench size={14} style={{ color: "var(--accent)" }} />
                    <span className="mono" style={{ fontWeight: 700 }}>{job.workOrderId}</span>
                    <span>· {job.partId}</span>
                    {job.isRush && (
                      <span className="rush-pill" data-testid={`wo-rush-pill-${job.workOrderId}`}>
                        <Flame size={10} />
                        <span>RUSH</span>
                      </span>
                    )}
                    {!job.isRush && job.priority === "high" && (
                      <span className="badge badge-amber">HIGH PRIORITY</span>
                    )}
                    <span className={`badge ${statusBadge.badgeClass}`}>{statusBadge.label}</span>
                    <span className="badge badge-teal mono">{formatPhaseLabel(job.phase)}</span>
                    {job.dueDate && (
                      <span className="mono" style={{ fontSize: "var(--text-xs)", color: "var(--text-secondary)" }}>
                        Due {job.dueDate}
                      </span>
                    )}
                  </div>
                  <div
                    style={{ display: "flex", gap: 6, alignItems: "center", flexWrap: "wrap" }}
                    onClick={(e) => e.stopPropagation()}
                  >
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
                      title="Lights-out unattended machine spindle run (machine time only, 0 direct labor)"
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
                    <button
                      type="button"
                      className="btn btn-ghost"
                      onClick={() => void handleDownloadTraveler(job)}
                      title="Download QR Shop Traveler PDF"
                    >
                      <FileText size={12} />
                    </button>
                  </div>
                </div>

                {/* Work Order Execution Bar (Kit, Edit Components / Rush, Confirm, Complete, Reschedule, Cancel) */}
                {!isClosedOrCancelled && (
                  <div
                    className="frontline-table-toolbar"
                    style={{ padding: "7px var(--card-pad)", justifyContent: "space-between" }}
                  >
                    <span style={{ fontSize: "var(--text-xs)", color: "var(--text-secondary)" }}>
                      Work Order Controls ·{" "}
                      <span className="mono">{job.components.length} component(s)</span>
                      {job.dueDate ? (
                        <>
                          {" "}
                          · Due <strong className="mono">{job.dueDate}</strong>
                        </>
                      ) : null}
                    </span>
                    <div
                      style={{ display: "flex", gap: 6, flexWrap: "wrap", alignItems: "center" }}
                      onClick={(e) => e.stopPropagation()}
                    >
                      {isPlanned && (
                        <button
                          type="button"
                          className="btn btn-primary"
                          data-testid={`wo-release-btn-${job.workOrderId}`}
                          onClick={() => setReleasingJob(job)}
                        >
                          <Play size={12} />
                          <span>Release</span>
                        </button>
                      )}
                      <button
                        type="button"
                        className="btn"
                        data-testid={`wo-kit-btn-${job.workOrderId}`}
                        disabled={isBusy || fullyKitted}
                        onClick={() => void handleKitWorkOrder(job)}
                      >
                        <PackageOpen size={12} />
                        <span>{fullyKitted ? "Kitted ✓" : isBusy ? "Kitting…" : "Kit"}</span>
                      </button>
                      <button
                        type="button"
                        className={`btn ${job.isRush ? "btn-danger" : ""}`}
                        data-testid={`wo-rush-toggle-${job.workOrderId}`}
                        disabled={isTogglingRush}
                        onClick={() => void handleToggleWoRush(job)}
                      >
                        <Flame size={12} />
                        <span>{isTogglingRush ? "Updating…" : job.isRush ? "Clear Rush" : "Rush"}</span>
                      </button>
                      {remainingQty > 1 && (
                        <button
                          type="button"
                          className="btn"
                          data-testid={`wo-split-btn-${job.workOrderId}`}
                          onClick={() => openSplitWoModal(job)}
                        >
                          <Split size={12} />
                          <span>Split WO</span>
                        </button>
                      )}
                      <button
                        type="button"
                        className="btn"
                        data-testid={`wo-pick-list-pdf-${job.workOrderId}`}
                        disabled={isDownloadingPick}
                        onClick={() => void handleDownloadPickListPdf(job)}
                      >
                        <FileText size={12} />
                        <span>{isDownloadingPick ? "Exporting…" : "Pick List PDF (CO27)"}</span>
                      </button>
                      <button
                        type="button"
                        className="btn"
                        data-testid={`wo-edit-components-btn-${job.workOrderId}`}
                        onClick={() => openEditComponentsModal(job)}
                      >
                        <ListChecks size={12} />
                        <span>Edit Components</span>
                      </button>
                      <button
                        type="button"
                        className="btn"
                        data-testid={`wo-confirm-btn-${job.workOrderId}`}
                        onClick={() => openConfirmWoModal(job)}
                      >
                        <ClipboardCheck size={12} />
                        <span>Confirm</span>
                      </button>
                      <button
                        type="button"
                        className="btn btn-primary"
                        data-testid={`wo-complete-btn-${job.workOrderId}`}
                        onClick={() => openCompleteWoModal(job)}
                      >
                        <PackageCheck size={12} />
                        <span>Complete</span>
                      </button>
                      <button
                        type="button"
                        className="btn"
                        data-testid={`wo-reschedule-btn-${job.workOrderId}`}
                        onClick={() => openRescheduleModal(job)}
                      >
                        <CalendarClock size={12} />
                        <span>Reschedule</span>
                      </button>
                      <button
                        type="button"
                        className="btn"
                        data-testid={`wo-cancel-btn-${job.workOrderId}`}
                        onClick={() => {
                          setCancellingJob(job);
                          setCancelReason("Order cancelled on shop floor");
                        }}
                      >
                        <XCircle size={12} />
                        <span>Cancel</span>
                      </button>
                    </div>
                  </div>
                )}

                <div className="card-body">
                  <div className="kpi-grid">
                    <div>
                      <div className="kpi-label">Station / Op</div>
                      <div className="mono" style={{ fontWeight: 600 }}>{job.station}</div>
                      <div style={{ fontSize: "var(--text-xs)", color: "var(--text-secondary)" }}>
                        {job.opSeq}
                      </div>
                    </div>
                    <div>
                      <div className="kpi-label">Due Date &amp; Components</div>
                      <div className="mono" style={{ fontWeight: 650 }}>
                        {job.dueDate || "Not scheduled"}
                      </div>
                      <div style={{ fontSize: "var(--text-xs)", color: "var(--text-secondary)" }}>
                        {job.components.length} component(s) · {job.isRush ? "Rush Priority" : `${job.priority.toUpperCase()} priority`}
                      </div>
                    </div>
                    <div>
                      <div className="kpi-label">Yield (Good / Scrap / Target)</div>
                      <div className="mono num" style={{ fontWeight: 700 }}>
                        {job.goodQty} / <span className="money-neg">{job.scrapQty}</span> / {job.targetQty} EA
                      </div>
                    </div>
                    <div>
                      <div className="kpi-label">Live Actual WIP Cost</div>
                      <div className="money" style={{ fontWeight: 700 }}>{formatMoney(totalCost)}</div>
                      <div className="mono" style={{ fontSize: "var(--text-xs)", color: "var(--text-muted)" }}>
                        Mat {formatMoney(job.actualMaterial)} · Lab {formatMoney(job.actualLabor)}
                      </div>
                    </div>
                  </div>
                </div>
              </div>
            );
          })}
        </div>
      )}

      {/* Live Job Costing Sheet Panel (`GET /ops/work-orders/{id}/costing`) */}
      {selectedJob && (
        <section
          data-testid="mes-job-costing-card"
          style={{
            marginTop: "var(--gap-md)",
            background: "var(--bg-surface)",
            border: "1px solid var(--border)",
            borderRadius: "var(--radius-md)",
            overflow: "hidden",
          }}
        >
          <div className="card-header">
            <h2 className="card-title">
              <DollarSign size={14} />
              <span>
                Quoted-vs-Actual Job Costing Sheet · <span className="mono">{selectedJob.workOrderId}</span>
              </span>
            </h2>
            <span className="badge badge-neutral">
              {isLiveServerConnected ? "Live Job Costing" : "Preview Breakdown"}
            </span>
          </div>
          <div className="card-body">
            {isLiveServerConnected && costingQuery.isLoading ? (
              <div style={{ fontSize: "var(--text-sm)", color: "var(--text-secondary)" }}>
                Loading live Job Costing Sheet for {selectedJob.workOrderId}…
              </div>
            ) : (
              <div className="kpi-grid">
                <div>
                  <div className="kpi-label">Quoted Revenue</div>
                  <div className="money" style={{ fontWeight: 700 }}>
                    {formatMoney(String(costingData?.quoted_revenue ?? selectedJob.quotedTotal ?? "0.00"))}
                  </div>
                  <div className="mono" style={{ fontSize: "var(--text-xs)", color: "var(--text-muted)" }}>
                    Gross Margin:{" "}
                    {costingData?.actual_gross_margin_pct !== undefined &&
                    costingData?.actual_gross_margin_pct !== null
                      ? `${String(costingData.actual_gross_margin_pct)}%`
                      : "—"}
                  </div>
                </div>
                <div>
                  <div className="kpi-label">Net Direct Material</div>
                  <div className="money" style={{ fontWeight: 700 }}>
                    {formatMoney(String(costingData?.actual_material_cost ?? selectedJob.actualMaterial))}
                  </div>
                  <div className="mono" style={{ fontSize: "var(--text-xs)", color: "var(--text-muted)" }}>
                    Remnant Credit: {formatMoney(String(costingData?.remnant_credit_cost ?? "0.00"))}
                  </div>
                </div>
                <div>
                  <div className="kpi-label">Setup + Run Labor</div>
                  <div className="money" style={{ fontWeight: 700 }}>
                    {formatMoney(String(costingData?.actual_total_labor_cost ?? selectedJob.actualLabor))}
                  </div>
                  <div className="mono" style={{ fontSize: "var(--text-xs)", color: "var(--text-muted)" }}>
                    Setup {String(costingData?.actual_setup_minutes ?? "0")}m · Run{" "}
                    {String(costingData?.actual_run_minutes ?? "0")}m
                  </div>
                </div>
                <div>
                  <div className="kpi-label">Overhead · Subcontract · Scrap</div>
                  <div className="money" style={{ fontWeight: 700 }}>
                    {formatMoney(
                      parseDecimal(String(costingData?.actual_machine_overhead_cost ?? selectedJob.actualOverhead)) +
                        parseDecimal(String(costingData?.outside_processing_cost ?? selectedJob.actualOutside)) +
                        parseDecimal(String(costingData?.scrap_cost ?? selectedJob.actualScrap)),
                    )}
                  </div>
                  <div className="mono" style={{ fontSize: "var(--text-xs)", color: "var(--text-muted)" }}>
                    Unit Cost:{" "}
                    {formatMoney(
                      String(
                        costingData?.actual_unit_cost ??
                          (selectedJob.targetQty > 0
                            ? (
                                (parseDecimal(selectedJob.actualMaterial) +
                                  parseDecimal(selectedJob.actualLabor) +
                                  parseDecimal(selectedJob.actualOverhead)) /
                                selectedJob.targetQty
                              ).toFixed(2)
                            : "0.00"),
                      ),
                    )}
                    {costingData?.effective_shop_rate_per_hr
                      ? ` · ${formatMoney(String(costingData.effective_shop_rate_per_hr))}/hr`
                      : ""}
                  </div>
                </div>
              </div>
            )}
          </div>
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
        subtitle="Release a new shop-floor build order with optional Rush priority for CM25 dispatch."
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
              <span>{submittingNewWo ? "Creating…" : "Create Work Order"}</span>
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
              required
              placeholder="Choose or enter part ID"
              value={newWoPartId}
              onChange={(e) => setNewWoPartId(e.target.value)}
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
              value={newWoRevision}
              onChange={(e) => setNewWoRevision(e.target.value)}
            />
          </div>
          <div className="field">
            <label htmlFor="new-wo-plant">Plant</label>
            {plantsList.length > 0 ? (
              <select
                id="new-wo-plant"
                className="select mono"
                value={newWoPlantId}
                onChange={(e) => setNewWoPlantId(e.target.value)}
              >
                {plantsList.map((p) => (
                  <option key={p.plant_id} value={p.plant_id}>
                    {p.name} ({p.plant_id})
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
                <strong>Rush Order</strong> — pin to top of CM25 dispatch queue
              </span>
            </label>
          </div>
        </form>
      </DrawerModal>

      {/* ===================================================================== */}
      {/* MODAL: Edit Work Order Components & Rush (CO02)                       */}
      {/* ===================================================================== */}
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
                  const fallbackStock = stockFallbackByPart.get(row.part_id.trim());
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
                        <div className="field">
                          <label>Qty Issued</label>
                          <input
                            className="input mono num"
                            value={row.qty_issued}
                            onChange={(e) =>
                              setCompDrafts((prev) =>
                                prev.map((c, i) => (i === idx ? { ...c, qty_issued: e.target.value } : c)),
                              )
                            }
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
                            {UNIT_OPTIONS.map((u) => (
                              <option key={u} value={u}>
                                {u}
                              </option>
                            ))}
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
                          <span className="mono" style={{ color: "var(--accent)" }}>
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
        title={completingWoJob ? `Complete Work Order · ${completingWoJob.workOrderId}` : "Complete Work Order"}
        subtitle="Receives finished goods onto the shelf and settles Work in Process (WIP) automatically."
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
                  <strong>Mark split child order as RUSH (P0)</strong> for immediate CM25 priority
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

      {/* ===================================================================== */}
      {/* MODAL: Release Work Order & Live ATP Missing-Parts Gate               */}
      {/* ===================================================================== */}
      <WoReleaseModal
        job={releasingJob}
        activeTenant={activeTenant}
        activeCompany={activeCompany}
        isLiveServerConnected={isLiveServerConnected}
        liveAuthenticated={liveAuthenticated}
        onClose={() => setReleasingJob(null)}
        onReleased={async (woId) => {
          if (isLiveServerConnected) {
            setLiveOverrides((prev) => {
              const next = { ...prev };
              delete next[woId];
              return next;
            });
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

      {/* Complete Operation Drawer (MES Clocking) */}
      <DrawerModal
        open={Boolean(completingJob)}
        onClose={() => setCompletingJob(null)}
        title={completingJob ? `Complete Operation · ${completingJob.workOrderId}` : "Complete Operation"}
        subtitle="Finalizes labor & spindle timers and posts absorbed Direct Labor (5200) and Overhead (5210) into WIP (1310)."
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
