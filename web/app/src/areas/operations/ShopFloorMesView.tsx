import React, { useEffect, useMemo, useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import {
  CheckCircle2,
  DollarSign,
  FileText,
  Moon,
  Play,
  QrCode,
  RefreshCw,
  RotateCcw,
  Square,
  Wrench,
} from "lucide-react";
import { bomcadApi, formatApiError } from "../../api/client";
import { useQueryErrorToast } from "../../api/useQueryErrorToast";
import { DrawerModal } from "../../components/DrawerModal";
import {
  formatMoney,
  parseDecimal,
  todayIsoDate,
  triggerBlobDownload,
} from "../../lib/format";
import { hasNativeBarcodeScanner, scanBarcodeNative } from "../../lib/nativeBridge";
import { useAppState } from "../../state/AppStateContext";
import type { ClockAction, MesExecutionDto } from "../../types/domain";

type ClockPhase = "setup" | "run" | "unattended_spindle";

interface MesJob {
  workOrderId: string;
  partId: string;
  revision: string;
  plantId: string;
  opSeq: string;
  routingStepSeq: number;
  station: string;
  operator: string;
  status: "Running" | "Idle" | "QA Hold" | "Completed";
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

const INITIAL_JOBS: MesJob[] = [
  {
    workOrderId: "WO-8821",
    partId: "PRT-MNT-401",
    revision: "C",
    plantId: "US01-01",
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

function normalizeJobStatus(
  woStatus: unknown,
  execStatus?: unknown,
): MesJob["status"] {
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
  const s = String(woStatus ?? "").toLowerCase();
  if (s === "on_hold" || s.includes("hold")) return "QA Hold";
  if (s === "in_progress") return "Running";
  if (s === "completed" || s === "closed") return "Completed";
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
      const plantId = String(d.plant_id ?? "US01-01");
      const routingStepSeq = Number(exec?.routing_step_seq ?? 10) || 10;
      const station = String(exec?.station_id ?? `WC-${plantId}-SHOP`);
      const phase = normalizePhase(exec?.phase ?? (d.status === "in_progress" ? "run" : "setup"));
      const status = normalizeJobStatus(d.status, exec?.status);
      const execStatusLower = String(exec?.status ?? "").toLowerCase();
      const hasActiveExecution = Boolean(
        exec &&
          !execStatusLower.includes("completed") &&
          !execStatusLower.includes("cancelled"),
      );

      return {
        workOrderId: woId,
        partId: String(d.item_id ?? d.part_id ?? "PART"),
        revision: String(d.revision ?? "A"),
        plantId,
        opSeq: `OP${routingStepSeq} · ${String(d.routing_id ?? `RT-${String(d.item_id ?? woId)}`)}`,
        routingStepSeq,
        station,
        operator: String(exec?.operator_id ?? operatorFallback),
        status,
        phase,
        hasActiveExecution,
        goodQty: parseDecimal(String(exec?.good_qty ?? d.qty_completed ?? "0")),
        scrapQty: parseDecimal(String(exec?.scrap_qty ?? d.qty_scrapped ?? "0")),
        targetQty: parseDecimal(String(d.qty_ordered ?? "1")),
        actualLabor: String(d.actual_labor_cost ?? "0.00"),
        actualMaterial: String(d.actual_material_cost ?? "0.00"),
        actualOverhead: String(d.actual_overhead_cost ?? "0.00"),
        actualOutside: String(d.actual_outside_cost ?? "0.00"),
        actualScrap: String(d.actual_scrap_cost ?? "0.00"),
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
  const [completingJob, setCompletingJob] = useState<MesJob | null>(null);
  const [completeGoodQty, setCompleteGoodQty] = useState("1");
  const [completeScrapQty, setCompleteScrapQty] = useState("0");
  const [completeOpSeq, setCompleteOpSeq] = useState("10");

  const workOrdersQuery = useQuery({
    queryKey: ["master", activeTenant, "work-orders"],
    queryFn: () => bomcadApi.listMaster(activeTenant, "work-orders", { include_archived: false }),
    enabled: isLiveServerConnected,
    retry: false,
  });

  const opsWorkOrdersQuery = useQuery({
    queryKey: ["ops-work-orders", activeTenant],
    queryFn: () => bomcadApi.listWorkOrders(activeTenant, { company: activeCompany }),
    enabled: isLiveServerConnected,
    retry: false,
  });

  const executionsQuery = useQuery({
    queryKey: ["mes-executions", activeTenant],
    queryFn: () => bomcadApi.listMesExecutions(activeTenant, { company: activeCompany }),
    enabled: isLiveServerConnected,
    retry: false,
  });

  useQueryErrorToast("Work orders", workOrdersQuery.error, isLiveServerConnected);
  useQueryErrorToast("Ops work orders", opsWorkOrdersQuery.error, isLiveServerConnected, {
    ignoreStatuses: [404, 405],
  });
  useQueryErrorToast("MES executions", executionsQuery.error, isLiveServerConnected, {
    ignoreStatuses: [404, 405],
  });

  const jobs = useMemo<MesJob[]>(() => {
    if (!isLiveServerConnected) return previewJobs;
    const masterItems = workOrdersQuery.data?.items ?? [];
    const seenIds = new Set(masterItems.map((it) => String(it.data?.id ?? it.id)));
    const extraOpsItems = (
      Array.isArray(opsWorkOrdersQuery.data?.work_orders)
        ? opsWorkOrdersQuery.data.work_orders
        : []
    )
      .filter((wo) => {
        const id = String(wo.id ?? "");
        return id.length > 0 && !seenIds.has(id);
      })
      .map((wo) => ({
        id: String(wo.id),
        version: 1,
        archived: false,
        data: {
          ...wo,
          item_id: wo.item_id ?? wo.part_id,
          plant_id: wo.plant_id ?? wo.plant,
          qty_ordered:
            wo.qty_ordered ??
            (wo.planned_qty && typeof wo.planned_qty === "object"
              ? (wo.planned_qty as { value?: string }).value
              : wo.planned_qty) ??
            "1",
          qty_completed: wo.qty_completed ?? wo.completed_qty ?? "0",
          qty_scrapped: wo.qty_scrapped ?? wo.scrapped_qty ?? "0",
          actual_material_cost: wo.actual_material_cost ?? wo.wip_material_cost ?? "0.00",
          actual_labor_cost: wo.actual_labor_cost ?? wo.wip_labor_cost ?? "0.00",
          actual_overhead_cost: wo.actual_overhead_cost ?? wo.wip_machine_cost ?? "0.00",
          actual_scrap_cost: wo.actual_scrap_cost ?? wo.wip_scrapped_cost ?? "0.00",
        },
      }));
    const rawItems = [...masterItems, ...extraOpsItems];
    const execs = Array.isArray(executionsQuery.data?.executions)
      ? executionsQuery.data.executions
      : [];
    return mapLiveWorkOrdersToJobs(rawItems, execs, operatorLabel).map((job) => ({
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
    enabled: isLiveServerConnected && Boolean(selectedJob?.workOrderId),
    retry: false,
  });

  useQueryErrorToast(
    `Job costing (${selectedJob?.workOrderId ?? ""})`,
    costingQuery.error,
    isLiveServerConnected && Boolean(selectedJob?.workOrderId),
    { ignoreStatuses: [404] },
  );

  const invalidateLiveMes = async (woId: string) => {
    await Promise.all([
      queryClient.invalidateQueries({ queryKey: ["master", activeTenant, "work-orders"] }),
      queryClient.invalidateQueries({ queryKey: ["ops-work-orders", activeTenant] }),
      queryClient.invalidateQueries({ queryKey: ["mes-executions", activeTenant] }),
      queryClient.invalidateQueries({ queryKey: ["wo-costing", activeTenant, woId] }),
    ]);
  };

  /**
   * C8: Sends exact internally-tagged Rust `ClockAction` variants matching
   * `crates/mes/src/execution.rs:403-520`.
   */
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
        // C8: StartUnattendedSpindleInput takes NO `station_id`!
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
        // C8: PauseOperationInput requires `paused_at` + `reason`!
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
        // C8: ResumeOperationInput requires `resumed_at`!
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

  /**
   * Matches `ScrapRemakeBody` + `ScrapAndRemakeInput` (`crates/ops/src/work_order.rs:380-399`,
   * `crates/server/src/v2/ops_routes.rs:1418-1458`).
   */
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
            Station timers (Setup / Run / Unattended Spindle), real-time work-order costing, and scrap/remake disposition.
          </p>
        </div>
        {hasNativeBarcodeScanner() && (
          <div className="view-actions">
            <button type="button" className="btn" onClick={() => void handleNativeBarcodeScan()}>
              <QrCode size={13} />
              <span>Scan Traveler</span>
            </button>
          </div>
        )}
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
                Create a Work Order in Master Data or convert a Planned Order from MD04 Planning to start MES clocking.
              </div>
            </div>
            <div style={{ display: "flex", gap: 8 }}>
              <button type="button" className="btn btn-primary" onClick={() => navigate("ops.master")}>
                <span>Open Master Data</span>
              </button>
              <button type="button" className="btn" onClick={() => navigate("ops.planning")}>
                <span>Open MD04 Planning</span>
              </button>
            </div>
          </div>
        </div>
      ) : (
        <div style={{ display: "grid", gap: "var(--gap-md)" }}>
          {jobs.map((job) => {
            const totalCost =
              parseDecimal(job.actualLabor) +
              parseDecimal(job.actualMaterial) +
              parseDecimal(job.actualOverhead) +
              parseDecimal(job.actualOutside);
            return (
              <div
                key={job.workOrderId}
                className="card"
                onClick={() => {
                  setSelectedWo(job.workOrderId);
                  inspect({
                    id: job.workOrderId,
                    kind: "MES Work Order",
                    area: "operations",
                    title: `${job.partId} · ${job.opSeq}`,
                    status: {
                      label: job.status,
                      tone:
                        job.status === "Running"
                          ? "green"
                          : job.status === "QA Hold"
                            ? "red"
                            : job.status === "Completed"
                              ? "blue"
                              : "neutral",
                    },
                    deepLink: `bomcad://${activeTenant}/operations/mes/${job.workOrderId}`,
                    sections: [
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
                    ],
                  });
                }}
                style={{
                  cursor: "pointer",
                  borderColor: selectedWo === job.workOrderId ? "var(--selection-amber)" : undefined,
                }}
              >
                <div className="card-header" style={{ flexWrap: "wrap", gap: 8 }}>
                  <div style={{ display: "flex", alignItems: "center", gap: 8, flexWrap: "wrap" }}>
                    <Wrench size={14} style={{ color: "var(--accent)" }} />
                    <span className="mono" style={{ fontWeight: 700 }}>{job.workOrderId}</span>
                    <span>· {job.partId}</span>
                    <span
                      className={`badge ${
                        job.status === "Running"
                          ? "badge-green"
                          : job.status === "QA Hold"
                            ? "badge-red"
                            : job.status === "Completed"
                              ? "badge-blue"
                              : "badge-neutral"
                      }`}
                    >
                      {job.status}
                    </span>
                    <span className="badge badge-teal mono">{formatPhaseLabel(job.phase)}</span>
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
            <span className="badge badge-neutral mono">
              {isLiveServerConnected ? "Live /ops/work-orders/costing" : "Preview Breakdown"}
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

      {/* Complete Operation Drawer */}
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
