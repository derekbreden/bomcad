import type { QueryClient } from "@tanstack/react-query";
import type {
  MesExecutionRecord,
  MesExternalOutboxEntryDto,
  MesGateDto,
  MesGenealogyLinkDto,
  MesOeeReportDto,
  MesStationDto,
  WorkOrderOperationSnapshot,
} from "../../../api/mesClient";
import { parseDecimal, todayIsoDate } from "../../../lib/format";
import type { ShopClockPhase, ShopRoutingOpDraft, ShopWorkOrder } from "./shopTypes";

interface MasterListPayload {
  items: Array<{ id: string; version: number; archived: boolean; data: Record<string, unknown> }>;
  total?: number;
}

interface OpsWorkOrdersPayload {
  work_orders: Array<Record<string, unknown>>;
}

interface ExecutionsPayload {
  company: string;
  executions: MesExecutionRecord[];
}

interface OeePayload {
  company: string;
  report: MesOeeReportDto;
}

interface StationsPayload {
  company: string;
  stations: MesStationDto[];
}

interface GatesPayload {
  company: string;
  gates: MesGateDto[];
  quarantine_intents: Array<Record<string, unknown>>;
}

interface GenealogyPayload {
  company: string;
  links: MesGenealogyLinkDto[];
  frozen_as_built: Array<{ work_order_id: string; parent_serial: string; frozen_at?: string }>;
}

interface OutboxPayload {
  company: string;
  count?: number;
  events: MesExternalOutboxEntryDto[];
}

interface PersistedSampleSnapshot {
  masterWos?: MasterListPayload;
  masterRoutings?: MasterListPayload;
  opsWos?: OpsWorkOrdersPayload;
  executions?: ExecutionsPayload;
  oee?: OeePayload;
  stations?: StationsPayload;
  gates?: GatesPayload;
  genealogy?: GenealogyPayload;
  outbox?: OutboxPayload;
}

const STORAGE_PREFIX = "bomcad.shop.sample:";

function storageKey(tenant: string) {
  return `${STORAGE_PREFIX}${tenant}`;
}

function readCache<T>(client: QueryClient, key: string[]): T | undefined {
  return client.getQueryData<T>(key) ?? (client.getQueryDefaults(key).initialData as T | undefined);
}

function writeCache<T>(client: QueryClient, key: string[], value: T) {
  client.setQueryData(key, value);
}

function saveSnapshot(client: QueryClient, tenant: string) {
  if (typeof window === "undefined" || !window.localStorage) return;
  try {
    const snap: PersistedSampleSnapshot = {
      masterWos: readCache<MasterListPayload>(client, ["master", tenant, "work-orders"]),
      masterRoutings: readCache<MasterListPayload>(client, ["master", tenant, "routings"]),
      opsWos: readCache<OpsWorkOrdersPayload>(client, ["ops-work-orders", tenant]),
      executions: readCache<ExecutionsPayload>(client, ["mes-executions", tenant]),
      oee: readCache<OeePayload>(client, ["mes-oee", tenant]),
      stations: readCache<StationsPayload>(client, ["mes-stations", tenant]),
      gates: readCache<GatesPayload>(client, ["mes-gates", tenant]),
      genealogy: readCache<GenealogyPayload>(client, ["mes-genealogy", tenant]),
      outbox: readCache<OutboxPayload>(client, ["mes-external-outbox", tenant]),
    };
    window.localStorage.setItem(storageKey(tenant), JSON.stringify(snap));
  } catch {
    // Ignore storage quota or privacy-mode errors.
  }
}

export function hydrateShopSampleFromStorage(client: QueryClient, tenant: string) {
  if (typeof window === "undefined" || !window.localStorage) return;
  try {
    const raw = window.localStorage.getItem(storageKey(tenant));
    if (!raw) return;
    const snap = JSON.parse(raw) as PersistedSampleSnapshot;
    if (snap.masterWos) writeCache(client, ["master", tenant, "work-orders"], snap.masterWos);
    if (snap.masterRoutings) writeCache(client, ["master", tenant, "routings"], snap.masterRoutings);
    if (snap.opsWos) writeCache(client, ["ops-work-orders", tenant], snap.opsWos);
    if (snap.executions) writeCache(client, ["mes-executions", tenant], snap.executions);
    if (snap.oee) syncOeeCaches(client, tenant, snap.oee);
    if (snap.stations) writeCache(client, ["mes-stations", tenant], snap.stations);
    if (snap.gates) writeCache(client, ["mes-gates", tenant], snap.gates);
    if (snap.genealogy) writeCache(client, ["mes-genealogy", tenant], snap.genealogy);
    if (snap.outbox) writeCache(client, ["mes-external-outbox", tenant], snap.outbox);
  } catch {
    // Ignore corrupted storage entries.
  }
}

export function clearShopSampleStorage(tenant: string) {
  if (typeof window === "undefined" || !window.localStorage) return;
  try {
    window.localStorage.removeItem(storageKey(tenant));
  } catch {
    // Ignore storage errors.
  }
}

function fmt1(n: number): string {
  return Math.max(0, n).toFixed(1);
}

function fmtNum(n: number): string {
  const clean = Math.max(0, Math.round(n * 1000) / 1000);
  return String(clean);
}

function syncOeeCaches(client: QueryClient, tenant: string, payload: OeePayload) {
  writeCache(client, ["mes-oee", tenant], payload);
  writeCache(client, ["mes-oee", tenant, ""], payload);
  client.setQueriesData<OeePayload>({ queryKey: ["mes-oee", tenant] }, (prev) => {
    if (!prev) return payload;
    return payload;
  });
}

function sixBigLossForCategory(category: string): { loss: string; label: string } {
  switch (category) {
    case "equipment_breakdown":
    case "tooling_change":
      return { loss: "equipment_failure", label: "Equipment failure" };
    case "changeover_setup":
      return { loss: "setup_and_adjustment", label: "Setup and adjustment" };
    default:
      return { loss: "idling_and_minor_stops", label: "Idling and minor stops" };
  }
}

function recalculateOeeReport(report: MesOeeReportDto): MesOeeReportDto {
  const plannedProd = Math.max(0, parseDecimal(report.planned_production_minutes));
  const unplanned = Math.max(0, parseDecimal(report.unplanned_downtime_minutes));
  const run = Math.max(0, plannedProd - unplanned);
  const ideal = Math.max(0, parseDecimal(report.ideal_run_minutes));
  const good = Math.max(0, parseDecimal(report.good_qty));
  const scrap = Math.max(0, parseDecimal(report.scrap_qty));
  const totalParts = good + scrap;

  const avail = plannedProd > 0 ? Math.min(100, (run / plannedProd) * 100) : 0;
  const perf = run > 0 ? Math.min(100, (ideal / run) * 100) : 0;
  const qual = totalParts > 0 ? Math.min(100, (good / totalParts) * 100) : 100;
  const oee = (avail * perf * qual) / 10000;

  const totalLoss = report.six_big_losses.reduce((sum, item) => sum + parseDecimal(item.lost_minutes), 0);
  const losses = report.six_big_losses
    .map(item => {
      const mins = parseDecimal(item.lost_minutes);
      return {
        ...item,
        lost_minutes: fmt1(mins),
        share_pct: totalLoss > 0 ? fmt1((mins / totalLoss) * 100) : "0.0",
      };
    })
    .sort((a, b) => parseDecimal(b.lost_minutes) - parseDecimal(a.lost_minutes));

  const downtimePareto = report.downtime_pareto
    .slice()
    .sort((a, b) => parseDecimal(b.value) - parseDecimal(a.value));
  const scrapPareto = report.scrap_pareto
    .slice()
    .sort((a, b) => parseDecimal(b.value) - parseDecimal(a.value));

  return {
    ...report,
    planned_production_minutes: fmt1(plannedProd),
    run_minutes: fmt1(run),
    ideal_run_minutes: fmt1(ideal),
    unplanned_downtime_minutes: fmt1(unplanned),
    good_qty: fmtNum(good),
    scrap_qty: fmtNum(scrap),
    availability_pct: fmt1(avail),
    performance_pct: fmt1(perf),
    quality_pct: fmt1(qual),
    oee_pct: fmt1(oee),
    six_big_losses: losses,
    downtime_pareto: downtimePareto,
    scrap_pareto: scrapPareto,
  };
}

function applyOeeDowntimeDelta(
  client: QueryClient,
  tenant: string,
  company: string,
  opts: {
    workCenterId: string;
    minutes: number;
    planned: boolean;
    category: string;
    code: string;
    label: string;
  },
) {
  const existing = readCache<OeePayload>(client, ["mes-oee", tenant]);
  if (!existing) return;
  const report = structuredClone(existing.report);
  const mins = Math.max(0.5, opts.minutes);

  if (opts.planned) {
    const nextPlannedStop = parseDecimal(report.planned_downtime_minutes) + mins;
    const nextPlannedProd = Math.max(0, parseDecimal(report.planned_production_minutes) - mins);
    report.planned_downtime_minutes = fmt1(nextPlannedStop);
    report.planned_production_minutes = fmt1(nextPlannedProd);
  } else {
    report.unplanned_downtime_minutes = fmt1(parseDecimal(report.unplanned_downtime_minutes) + mins);
    report.planned_production_minutes = fmt1(parseDecimal(report.planned_production_minutes) + mins);
    const bucket = sixBigLossForCategory(opts.category);
    const lossRow = report.six_big_losses.find(item => item.loss === bucket.loss);
    if (lossRow) {
      lossRow.lost_minutes = fmt1(parseDecimal(lossRow.lost_minutes) + mins);
      lossRow.occurrences += 1;
    } else {
      report.six_big_losses.push({
        loss: bucket.loss,
        label: bucket.label,
        lost_minutes: fmt1(mins),
        share_pct: "0.0",
        occurrences: 1,
      });
    }

    const cause = report.downtime_pareto.find(item => item.code === opts.code);
    if (cause) {
      cause.value = fmt1(parseDecimal(cause.value) + mins);
      cause.occurrences += 1;
    } else {
      report.downtime_pareto.push({
        code: opts.code,
        label: opts.label,
        value: fmt1(mins),
        occurrences: 1,
      });
    }
  }

  let wcRow = report.by_work_center.find(row => row.work_center_id === opts.workCenterId);
  if (!wcRow) {
    wcRow = {
      work_center_id: opts.workCenterId,
      planned_production_minutes: "120.0",
      run_minutes: "120.0",
      planned_downtime_minutes: "0.0",
      unplanned_downtime_minutes: "0.0",
      good_qty: "0",
      scrap_qty: "0",
      availability_pct: "100.0",
      performance_pct: "90.0",
      quality_pct: "100.0",
      oee_pct: "90.0",
    };
    report.by_work_center.push(wcRow);
  }
  if (opts.planned) {
    wcRow.planned_downtime_minutes = fmt1(parseDecimal(wcRow.planned_downtime_minutes) + mins);
    wcRow.planned_production_minutes = fmt1(Math.max(0, parseDecimal(wcRow.planned_production_minutes) - mins));
  } else {
    wcRow.unplanned_downtime_minutes = fmt1(parseDecimal(wcRow.unplanned_downtime_minutes) + mins);
    wcRow.planned_production_minutes = fmt1(parseDecimal(wcRow.planned_production_minutes) + mins);
  }
  const wcPlanned = parseDecimal(wcRow.planned_production_minutes);
  const wcUnplanned = parseDecimal(wcRow.unplanned_downtime_minutes);
  const wcRun = Math.max(0, wcPlanned - wcUnplanned);
  wcRow.run_minutes = fmt1(wcRun);
  const wcAvail = wcPlanned > 0 ? Math.min(100, (wcRun / wcPlanned) * 100) : 0;
  const wcPerf = parseDecimal(wcRow.performance_pct);
  const wcQual = parseDecimal(wcRow.quality_pct);
  wcRow.availability_pct = fmt1(wcAvail);
  wcRow.oee_pct = fmt1((wcAvail * wcPerf * wcQual) / 10000);

  syncOeeCaches(client, tenant, { company, report: recalculateOeeReport(report) });
}

function applyOeeOutputDelta(
  client: QueryClient,
  tenant: string,
  company: string,
  opts: {
    workCenterId: string;
    goodDelta: number;
    scrapDelta: number;
    runMinutesPerUnit: number;
    scrapCode?: string;
    scrapLabel?: string;
  },
) {
  const existing = readCache<OeePayload>(client, ["mes-oee", tenant]);
  if (!existing) return;
  const report = structuredClone(existing.report);
  const goodDelta = Math.max(0, opts.goodDelta);
  const scrapDelta = Math.max(0, opts.scrapDelta);
  if (goodDelta === 0 && scrapDelta === 0) return;

  report.good_qty = fmtNum(parseDecimal(report.good_qty) + goodDelta);
  report.scrap_qty = fmtNum(parseDecimal(report.scrap_qty) + scrapDelta);
  const idealDelta = (goodDelta + scrapDelta) * Math.max(1, opts.runMinutesPerUnit || 8);
  report.ideal_run_minutes = fmt1(Math.min(parseDecimal(report.run_minutes), parseDecimal(report.ideal_run_minutes) + idealDelta));

  if (scrapDelta > 0) {
    const scrapLossMin = scrapDelta * Math.max(1, opts.runMinutesPerUnit || 8);
    const defectRow = report.six_big_losses.find(item => item.loss === "process_defects");
    if (defectRow) {
      defectRow.lost_minutes = fmt1(parseDecimal(defectRow.lost_minutes) + scrapLossMin);
      defectRow.occurrences += 1;
    } else {
      report.six_big_losses.push({
        loss: "process_defects",
        label: "Process defects",
        lost_minutes: fmt1(scrapLossMin),
        share_pct: "0.0",
        occurrences: 1,
      });
    }
    const code = opts.scrapCode || "SCR-OTHER";
    const label = opts.scrapLabel || "Scrap";
    const paretoRow = report.scrap_pareto.find(item => item.code === code);
    if (paretoRow) {
      paretoRow.value = fmtNum(parseDecimal(paretoRow.value) + scrapDelta);
      paretoRow.occurrences += 1;
    } else {
      report.scrap_pareto.push({ code, label, value: fmtNum(scrapDelta), occurrences: 1 });
    }
  }

  const wcRow = report.by_work_center.find(row => row.work_center_id === opts.workCenterId);
  if (wcRow) {
    const nextGood = parseDecimal(wcRow.good_qty) + goodDelta;
    const nextScrap = parseDecimal(wcRow.scrap_qty) + scrapDelta;
    wcRow.good_qty = fmtNum(nextGood);
    wcRow.scrap_qty = fmtNum(nextScrap);
    const total = nextGood + nextScrap;
    const wcQual = total > 0 ? (nextGood / total) * 100 : 100;
    wcRow.quality_pct = fmt1(wcQual);
    wcRow.oee_pct = fmt1((parseDecimal(wcRow.availability_pct) * parseDecimal(wcRow.performance_pct) * wcQual) / 10000);
  }

  syncOeeCaches(client, tenant, { company, report: recalculateOeeReport(report) });
}

function updateOpsWo(
  client: QueryClient,
  tenant: string,
  woId: string,
  mutator: (wo: Record<string, unknown>, ops: WorkOrderOperationSnapshot[]) => void,
) {
  const existing = readCache<OpsWorkOrdersPayload>(client, ["ops-work-orders", tenant]);
  if (!existing) return;
  const next = structuredClone(existing);
  const wo = next.work_orders.find(row => String(row.id ?? row.work_order_id ?? "") === woId);
  if (!wo) return;
  const ops = Array.isArray(wo.operations) ? (wo.operations as WorkOrderOperationSnapshot[]) : [];
  mutator(wo, ops);
  wo.operations = ops;
  writeCache(client, ["ops-work-orders", tenant], next);
}

function updateExecution(
  client: QueryClient,
  tenant: string,
  company: string,
  wo: ShopWorkOrder,
  seq: number,
  mutator: (rec: MesExecutionRecord) => void,
) {
  const existing = readCache<ExecutionsPayload>(client, ["mes-executions", tenant]) ?? { company, executions: [] };
  const next = structuredClone(existing);
  const op = wo.operations.find(item => item.seq === seq);
  let rec = next.executions.find(e => e.work_order_id === wo.workOrderId && Number(e.routing_step_seq) === seq);
  if (!rec) {
    rec = {
      execution_id: `${wo.workOrderId}:${seq}`,
      work_order_id: wo.workOrderId,
      routing_step_seq: seq,
      parent_serial: null,
      company,
      plant: wo.plantId,
      station_id: op?.stationId || op?.workCenterId || "WC-SHOP",
      work_center_id: op?.workCenterId || "WC-SHOP",
      operator_id: "Sample Operator",
      phase: "run",
      status: "running",
      gate: "open",
      pauses: [],
      good_qty: String(op?.confirmedGood ?? 0),
      scrap_qty: String(op?.confirmedScrap ?? 0),
      released_to_next_qty: String(op?.releasedToNext ?? 0),
      setup_minutes: String(op?.actualSetupMinutes ?? 0),
      run_minutes: String(op?.actualRunMinutes ?? 0),
      unattended_spindle_minutes: String(op?.unattendedMinutes ?? 0),
    };
    next.executions.push(rec);
  }
  mutator(rec);
  writeCache(client, ["mes-executions", tenant], next);
}

export function sampleClockPhase(
  client: QueryClient,
  tenant: string,
  company: string,
  wo: ShopWorkOrder,
  seq: number,
  action: "start_setup" | "start_run" | "start_unattended_spindle",
) {
  const phase: ShopClockPhase = action === "start_setup"
    ? "setup"
    : action === "start_unattended_spindle"
      ? "unattended_spindle"
      : "run";
  updateExecution(client, tenant, company, wo, seq, rec => {
    rec.status = "running";
    rec.phase = phase;
  });
  updateOpsWo(client, tenant, wo.workOrderId, row => {
    if (String(row.status ?? "") === "released" || String(row.status ?? "") === "planned") {
      row.status = "in_progress";
    }
  });
  saveSnapshot(client, tenant);
}

export function sampleResumeOperation(
  client: QueryClient,
  tenant: string,
  company: string,
  wo: ShopWorkOrder,
  seq: number,
) {
  updateExecution(client, tenant, company, wo, seq, rec => {
    rec.status = "running";
    const last = rec.pauses?.[rec.pauses.length - 1];
    if (last && !last.resumed_at) last.resumed_at = new Date().toISOString();
  });
  saveSnapshot(client, tenant);
}

export function samplePauseOperation(
  client: QueryClient,
  tenant: string,
  company: string,
  payload: {
    wo: ShopWorkOrder;
    seq: number;
    workCenterId: string;
    reason: string;
    category: string;
    reasonCode: string;
    planned: boolean;
    label: string;
  },
) {
  updateExecution(client, tenant, company, payload.wo, payload.seq, rec => {
    rec.status = "paused";
    rec.pauses = [
      ...(rec.pauses ?? []),
      {
        paused_at: new Date().toISOString(),
        resumed_at: null,
        reason: payload.reason,
        category: payload.category,
        reason_code: payload.reasonCode,
      },
    ];
  });
  applyOeeDowntimeDelta(client, tenant, company, {
    workCenterId: payload.workCenterId,
    minutes: 5,
    planned: payload.planned,
    category: payload.category,
    code: payload.reasonCode,
    label: payload.label,
  });
  saveSnapshot(client, tenant);
}

export function sampleTransferOperation(
  client: QueryClient,
  tenant: string,
  company: string,
  wo: ShopWorkOrder,
  fromSeq: number,
  toSeq: number,
  qty: number,
): string | null {
  if (qty <= 0) return "Enter a positive release quantity.";
  let err: string | null = null;
  updateOpsWo(client, tenant, wo.workOrderId, (_row, ops) => {
    const src = ops.find(o => Number(o.seq) === fromSeq);
    const dst = ops.find(o => Number(o.seq) === toSeq);
    if (!src || !dst) {
      err = "Routing step not found on this work order.";
      return;
    }
    const unreleased = parseDecimal(src.unreleased_good_qty);
    if (qty > unreleased) {
      err = `Only ${unreleased} unreleased good pieces are available at OP${fromSeq}.`;
      return;
    }
    const nextReleased = parseDecimal(src.released_to_next_qty) + qty;
    src.released_to_next_qty = fmtNum(nextReleased);
    src.unreleased_good_qty = fmtNum(Math.max(0, parseDecimal(src.confirmed_good_qty) - nextReleased));
    dst.input_available_qty = fmtNum(parseDecimal(dst.input_available_qty) + qty);
  });
  if (err) return err;
  updateExecution(client, tenant, company, wo, fromSeq, rec => {
    rec.released_to_next_qty = fmtNum(parseDecimal(String(rec.released_to_next_qty ?? "0")) + qty);
  });
  saveSnapshot(client, tenant);
  return null;
}

export function sampleCompleteOperation(
  client: QueryClient,
  tenant: string,
  company: string,
  payload: {
    wo: ShopWorkOrder;
    seq: number;
    nextSeq: number | null;
    workCenterId: string;
    runMinutesPerUnit: number;
    goodQty: string;
    scrapQty: string;
    scrapReasonCode?: string;
    scrapReason?: string;
    releaseToNext: boolean;
  },
) {
  const goodDelta = Math.max(0, parseDecimal(payload.goodQty));
  const scrapDelta = Math.max(0, parseDecimal(payload.scrapQty));
  let finalGood = 0;

  updateOpsWo(client, tenant, payload.wo.workOrderId, (row, ops) => {
    const target = ops.find(o => Number(o.seq) === payload.seq);
    if (!target) return;
    finalGood = parseDecimal(target.confirmed_good_qty) + goodDelta;
    const nextScrap = parseDecimal(target.confirmed_scrap_qty) + scrapDelta;
    const released = parseDecimal(target.released_to_next_qty);
    target.confirmed_good_qty = fmtNum(finalGood);
    target.confirmed_scrap_qty = fmtNum(nextScrap);
    target.unreleased_good_qty = fmtNum(Math.max(0, finalGood - released));
    if (!payload.nextSeq) {
      row.qty_completed = fmtNum(parseDecimal(String(row.qty_completed ?? "0")) + goodDelta);
    }
    row.qty_scrapped = fmtNum(parseDecimal(String(row.qty_scrapped ?? "0")) + scrapDelta);
    row.status = "in_progress";
  });

  updateExecution(client, tenant, company, payload.wo, payload.seq, rec => {
    rec.good_qty = fmtNum(finalGood);
    rec.scrap_qty = fmtNum(parseDecimal(String(rec.scrap_qty ?? "0")) + scrapDelta);
    rec.run_minutes = fmt1(parseDecimal(String(rec.run_minutes ?? "0")) + (goodDelta + scrapDelta) * Math.max(1, payload.runMinutesPerUnit || 5));
    rec.status = finalGood >= payload.wo.targetQty ? "completed" : "running";
  });

  applyOeeOutputDelta(client, tenant, company, {
    workCenterId: payload.workCenterId,
    goodDelta,
    scrapDelta,
    runMinutesPerUnit: payload.runMinutesPerUnit,
    scrapCode: payload.scrapReasonCode,
    scrapLabel: payload.scrapReason,
  });

  if (payload.releaseToNext && payload.nextSeq && goodDelta > 0) {
    sampleTransferOperation(client, tenant, company, payload.wo, payload.seq, payload.nextSeq, goodDelta);
  } else {
    saveSnapshot(client, tenant);
  }
}

export function sampleScrapRemake(
  client: QueryClient,
  tenant: string,
  company: string,
  wo: ShopWorkOrder,
  seq: number,
  workCenterId: string,
  runMinutesPerUnit: number,
  scrapQtyRaw: string,
  reason: string,
) {
  const scrapDelta = Math.max(0, parseDecimal(scrapQtyRaw));
  if (scrapDelta <= 0) return;
  updateOpsWo(client, tenant, wo.workOrderId, (row, ops) => {
    row.qty_scrapped = fmtNum(parseDecimal(String(row.qty_scrapped ?? "0")) + scrapDelta);
    row.qty_remake = fmtNum(parseDecimal(String(row.qty_remake ?? "0")) + scrapDelta);
    const target = ops.find(o => Number(o.seq) === seq);
    if (target) target.confirmed_scrap_qty = fmtNum(parseDecimal(target.confirmed_scrap_qty) + scrapDelta);
    if (ops[0]) ops[0].input_available_qty = fmtNum(parseDecimal(ops[0].input_available_qty) + scrapDelta);
  });
  applyOeeOutputDelta(client, tenant, company, {
    workCenterId,
    goodDelta: 0,
    scrapDelta,
    runMinutesPerUnit,
    scrapCode: "SCR-REMAKE",
    scrapLabel: reason,
  });
  saveSnapshot(client, tenant);
}

export function sampleRecordMachineEvent(
  client: QueryClient,
  tenant: string,
  company: string,
  payload: {
    work_center_id: string;
    state: "alarm" | "idle" | "setup" | "running";
    duration_seconds: number;
    alarm_code?: string;
    alarm_message?: string;
  },
) {
  const mins = Math.max(1, payload.duration_seconds / 60);
  if (payload.state === "running") {
    const existing = readCache<OeePayload>(client, ["mes-oee", tenant]);
    if (!existing) return;
    const report = structuredClone(existing.report);
    report.planned_production_minutes = fmt1(parseDecimal(report.planned_production_minutes) + mins);
    syncOeeCaches(client, tenant, { company, report: recalculateOeeReport(report) });
    saveSnapshot(client, tenant);
    return;
  }
  const category = payload.state === "alarm"
    ? "equipment_breakdown"
    : payload.state === "setup"
      ? "changeover_setup"
      : "operator_wait";
  const code = payload.alarm_code || (payload.state === "alarm" ? "DT-BREAKDOWN" : payload.state === "setup" ? "DT-SETUP" : "DT-OP-WAIT");
  const label = payload.alarm_message || (payload.state === "alarm" ? "Machine alarm" : payload.state === "setup" ? "Setup / changeover" : "Machine idle");
  applyOeeDowntimeDelta(client, tenant, company, {
    workCenterId: payload.work_center_id,
    minutes: mins,
    planned: false,
    category,
    code,
    label,
  });
  saveSnapshot(client, tenant);
}

export function sampleCreateWorkOrder(
  client: QueryClient,
  tenant: string,
  company: string,
  payload: {
    item_id: string;
    revision: string;
    plant_id: string;
    qty_ordered: string;
    start_date: string;
    due_date: string;
    auto_release: boolean;
    operations: ShopRoutingOpDraft[];
  },
) {
  const masterWos = structuredClone(readCache<MasterListPayload>(client, ["master", tenant, "work-orders"]) ?? { items: [], total: 0 });
  const opsWos = structuredClone(readCache<OpsWorkOrdersPayload>(client, ["ops-work-orders", tenant]) ?? { work_orders: [] });
  const masterRoutings = structuredClone(readCache<MasterListPayload>(client, ["master", tenant, "routings"]) ?? { items: [], total: 0 });

  const nextNum = masterWos.items.length + 106;
  const woId = `WO-RP-${nextNum}`;
  const routingId = `RTG-${woId}`;
  const qtyNum = Math.max(1, parseDecimal(payload.qty_ordered));
  const status = payload.auto_release ? "released" : "planned";
  const opsList: ShopRoutingOpDraft[] = payload.operations.length > 0
    ? payload.operations
    : [{ seq: 10, description: "Shop Operation", workCenterId: "WC-SHOP", setupMinutes: "15", runMinutesPerUnit: "10", minSendAhead: "" }];

  const routingOps = opsList.map(op => ({
    op_seq: op.seq,
    name: op.description.trim() || `Operation ${op.seq}`,
    work_center_id: op.workCenterId.trim() || "WC-SHOP",
    setup_minutes: fmtNum(parseDecimal(op.setupMinutes)),
    run_minutes_per_unit: fmtNum(parseDecimal(op.runMinutesPerUnit)),
    ...(parseDecimal(op.minSendAhead) > 0 ? { min_send_ahead: fmtNum(parseDecimal(op.minSendAhead)) } : {}),
    auto_release_on_confirm: false,
  }));

  masterRoutings.items.push({
    id: routingId,
    version: 1,
    archived: false,
    data: {
      id: routingId,
      company,
      plant_id: payload.plant_id,
      item_id: payload.item_id,
      revision: payload.revision,
      ops: routingOps,
    },
  });
  masterRoutings.total = masterRoutings.items.length;

  masterWos.items.unshift({
    id: woId,
    version: 1,
    archived: false,
    data: {
      id: woId,
      company,
      item_id: payload.item_id,
      description: `${qtyNum} × ${payload.item_id}`,
      revision: payload.revision,
      routing_id: routingId,
      plant_id: payload.plant_id,
      status,
      priority: "normal",
      is_rush: false,
      qty_ordered: fmtNum(qtyNum),
      qty_completed: "0",
      start_date: payload.start_date || todayIsoDate(),
      due_date: payload.due_date,
      components: [],
    },
  });
  masterWos.total = masterWos.items.length;

  const opSnapshots: WorkOrderOperationSnapshot[] = opsList.map((op, idx) => ({
    seq: op.seq,
    description: op.description.trim() || `Operation ${op.seq}`,
    work_center_id: op.workCenterId.trim() || "WC-SHOP",
    setup_minutes: fmtNum(parseDecimal(op.setupMinutes)),
    run_minutes_per_unit: fmtNum(parseDecimal(op.runMinutesPerUnit)),
    confirmed_good_qty: "0",
    confirmed_scrap_qty: "0",
    released_to_next_qty: "0",
    unreleased_good_qty: "0",
    input_available_qty: idx === 0 ? fmtNum(qtyNum) : "0",
    min_send_ahead: parseDecimal(op.minSendAhead) > 0 ? fmtNum(parseDecimal(op.minSendAhead)) : null,
    auto_release_on_confirm: false,
    inspection_plan_id: null,
  }));

  opsWos.work_orders.unshift({
    id: woId,
    item_id: payload.item_id,
    revision: payload.revision,
    plant_id: payload.plant_id,
    status,
    qty_ordered: fmtNum(qtyNum),
    qty_completed: "0",
    routing_id: routingId,
    start_date: payload.start_date || todayIsoDate(),
    due_date: payload.due_date,
    operations: opSnapshots,
  });

  writeCache(client, ["master", tenant, "routings"], masterRoutings);
  writeCache(client, ["master", tenant, "work-orders"], masterWos);
  writeCache(client, ["ops-work-orders", tenant], opsWos);
  saveSnapshot(client, tenant);
  return woId;
}

export function sampleSaveWorkOrderRouting(
  client: QueryClient,
  tenant: string,
  company: string,
  wo: ShopWorkOrder,
  drafts: ShopRoutingOpDraft[],
) {
  const routingId = wo.routingId || `RTG-${wo.workOrderId}`;
  const masterRoutings = structuredClone(readCache<MasterListPayload>(client, ["master", tenant, "routings"]) ?? { items: [], total: 0 });
  const routingOps = drafts.map(op => ({
    op_seq: op.seq,
    name: op.description.trim() || `Operation ${op.seq}`,
    work_center_id: op.workCenterId.trim() || "WC-SHOP",
    setup_minutes: fmtNum(parseDecimal(op.setupMinutes)),
    run_minutes_per_unit: fmtNum(parseDecimal(op.runMinutesPerUnit)),
    ...(parseDecimal(op.minSendAhead) > 0 ? { min_send_ahead: fmtNum(parseDecimal(op.minSendAhead)) } : {}),
    auto_release_on_confirm: false,
  }));

  const existingIdx = masterRoutings.items.findIndex(r => r.id === routingId);
  const recordData = {
    id: routingId,
    company,
    plant_id: wo.plantId,
    item_id: wo.partId,
    revision: wo.revision || "A",
    ops: routingOps,
  };
  if (existingIdx >= 0) {
    masterRoutings.items[existingIdx] = {
      ...masterRoutings.items[existingIdx],
      version: masterRoutings.items[existingIdx].version + 1,
      data: recordData,
    };
  } else {
    masterRoutings.items.push({ id: routingId, version: 1, archived: false, data: recordData });
  }
  masterRoutings.total = masterRoutings.items.length;
  writeCache(client, ["master", tenant, "routings"], masterRoutings);

  updateOpsWo(client, tenant, wo.workOrderId, (row, existingOps) => {
    row.routing_id = routingId;
    const bySeq = new Map(existingOps.map(item => [Number(item.seq), item]));
    const lotSupply = wo.targetQty + wo.remakeQty;
    let prevReleased = lotSupply;
    const nextOps: WorkOrderOperationSnapshot[] = drafts.map((draft, idx) => {
      const prev = bySeq.get(draft.seq);
      const confirmedGood = prev ? parseDecimal(prev.confirmed_good_qty) : 0;
      const confirmedScrap = prev ? parseDecimal(prev.confirmed_scrap_qty) : 0;
      const released = prev ? parseDecimal(prev.released_to_next_qty) : 0;
      const inputAvail = idx === 0 ? lotSupply : prevReleased;
      prevReleased = released;
      return {
        seq: draft.seq,
        description: draft.description.trim() || `Operation ${draft.seq}`,
        work_center_id: draft.workCenterId.trim() || "WC-SHOP",
        setup_minutes: fmtNum(parseDecimal(draft.setupMinutes)),
        run_minutes_per_unit: fmtNum(parseDecimal(draft.runMinutesPerUnit)),
        confirmed_good_qty: fmtNum(confirmedGood),
        confirmed_scrap_qty: fmtNum(confirmedScrap),
        released_to_next_qty: fmtNum(released),
        unreleased_good_qty: fmtNum(Math.max(0, confirmedGood - released)),
        input_available_qty: fmtNum(inputAvail),
        min_send_ahead: parseDecimal(draft.minSendAhead) > 0 ? fmtNum(parseDecimal(draft.minSendAhead)) : null,
        auto_release_on_confirm: false,
        inspection_plan_id: prev?.inspection_plan_id ?? null,
      };
    });
    existingOps.splice(0, existingOps.length, ...nextOps);
  });

  saveSnapshot(client, tenant);
}

export function sampleUpdateWorkOrderMeta(
  client: QueryClient,
  tenant: string,
  woIds: string[],
  patch: { is_rush?: boolean; priority?: string; status?: string; due_date?: string },
) {
  const idSet = new Set(woIds);
  const masterWos = structuredClone(readCache<MasterListPayload>(client, ["master", tenant, "work-orders"]));
  if (masterWos) {
    for (const row of masterWos.items) {
      if (!idSet.has(row.id)) continue;
      Object.assign(row.data, patch);
    }
    writeCache(client, ["master", tenant, "work-orders"], masterWos);
  }
  const opsWos = structuredClone(readCache<OpsWorkOrdersPayload>(client, ["ops-work-orders", tenant]));
  if (opsWos) {
    for (const row of opsWos.work_orders) {
      if (!idSet.has(String(row.id ?? ""))) continue;
      Object.assign(row, patch);
    }
    writeCache(client, ["ops-work-orders", tenant], opsWos);
  }
  saveSnapshot(client, tenant);
}

export function sampleKitWorkOrder(client: QueryClient, tenant: string, woId: string) {
  const masterWos = structuredClone(readCache<MasterListPayload>(client, ["master", tenant, "work-orders"]));
  if (masterWos) {
    const row = masterWos.items.find(item => item.id === woId);
    if (row && Array.isArray(row.data.components)) {
      row.data.components = (row.data.components as Array<Record<string, unknown>>).map(comp => ({
        ...comp,
        qty_issued: comp.qty_required,
      }));
      writeCache(client, ["master", tenant, "work-orders"], masterWos);
    }
  }
  saveSnapshot(client, tenant);
}

export function sampleCompleteFinishedGoods(client: QueryClient, tenant: string, woId: string, goodQty: string) {
  const delta = Math.max(0, parseDecimal(goodQty));
  const masterWos = structuredClone(readCache<MasterListPayload>(client, ["master", tenant, "work-orders"]));
  if (masterWos) {
    const row = masterWos.items.find(item => item.id === woId);
    if (row) {
      const nextCompleted = parseDecimal(String(row.data.qty_completed ?? "0")) + delta;
      const ordered = parseDecimal(String(row.data.qty_ordered ?? "0"));
      row.data.qty_completed = fmtNum(nextCompleted);
      if (nextCompleted >= ordered && ordered > 0) row.data.status = "completed";
      writeCache(client, ["master", tenant, "work-orders"], masterWos);
    }
  }
  updateOpsWo(client, tenant, woId, row => {
    const nextCompleted = parseDecimal(String(row.qty_completed ?? "0")) + delta;
    const ordered = parseDecimal(String(row.qty_ordered ?? "0"));
    row.qty_completed = fmtNum(nextCompleted);
    if (nextCompleted >= ordered && ordered > 0) row.status = "completed";
  });
  saveSnapshot(client, tenant);
}

export function sampleSplitWorkOrder(
  client: QueryClient,
  tenant: string,
  company: string,
  wo: ShopWorkOrder,
  splitQtyRaw: string,
  dueDate: string,
  isRush: boolean,
) {
  const splitQty = Math.min(Math.max(1, parseDecimal(splitQtyRaw)), Math.max(1, wo.targetQty - 1));
  const remainQty = Math.max(1, wo.targetQty - splitQty);
  const masterWos = structuredClone(readCache<MasterListPayload>(client, ["master", tenant, "work-orders"]));
  if (masterWos) {
    const parent = masterWos.items.find(item => item.id === wo.workOrderId);
    if (parent) parent.data.qty_ordered = fmtNum(remainQty);
    writeCache(client, ["master", tenant, "work-orders"], masterWos);
  }
  updateOpsWo(client, tenant, wo.workOrderId, (row, ops) => {
    row.qty_ordered = fmtNum(remainQty);
    if (ops[0]) ops[0].input_available_qty = fmtNum(remainQty);
  });
  const childId = sampleCreateWorkOrder(client, tenant, company, {
    item_id: wo.partId,
    revision: wo.revision,
    plant_id: wo.plantId,
    qty_ordered: fmtNum(splitQty),
    start_date: wo.startDate || todayIsoDate(),
    due_date: dueDate || wo.dueDate,
    auto_release: true,
    operations: wo.operations.map(op => ({
      seq: op.seq,
      description: op.description,
      workCenterId: op.workCenterId,
      setupMinutes: String(op.setupMinutes),
      runMinutesPerUnit: String(op.runMinutesPerUnit),
      minSendAhead: op.minSendAhead ? String(op.minSendAhead) : "",
    })),
  });
  if (isRush) sampleUpdateWorkOrderMeta(client, tenant, [childId], { is_rush: true, priority: "rush" });
  return childId;
}

export function sampleStationAction(
  client: QueryClient,
  tenant: string,
  company: string,
  action:
    | { kind: "create"; station_id: string; work_center_id: string; display_name: string; plant?: string }
    | { kind: "session"; station_id: string; session: "login" | "logout" }
    | { kind: "dispatch"; station_id: string; work_order_id: string; seq: number; priority: string },
) {
  const existing = structuredClone(readCache<StationsPayload>(client, ["mes-stations", tenant]) ?? { company, stations: [] });
  if (action.kind === "create") {
    existing.stations.push({
      station_id: action.station_id,
      company,
      plant: action.plant ?? "RP01-01",
      work_center_id: action.work_center_id,
      display_name: action.display_name,
      active_operator: null,
      active_work_order: null,
      active_operation_seq: null,
      touch_kiosk_mode: true,
      queue: [],
      next_ready: null,
    });
  } else {
    const st = existing.stations.find(item => item.station_id === action.station_id);
    if (st) {
      if (action.kind === "session") {
        st.active_operator = action.session === "login" ? "Sample Operator" : null;
      } else if (action.kind === "dispatch") {
        const entry = { work_order_id: action.work_order_id, routing_step_seq: action.seq, priority: action.priority };
        st.queue = [...st.queue.filter(q => !(q.work_order_id === action.work_order_id && q.routing_step_seq === action.seq)), entry];
        if (!st.next_ready) st.next_ready = entry;
      }
    }
  }
  writeCache(client, ["mes-stations", tenant], existing);
  saveSnapshot(client, tenant);
}

export function sampleQaAction(
  client: QueryClient,
  tenant: string,
  company: string,
  action:
    | { kind: "measure"; work_order_id: string; routing_step_seq: number; pass: boolean }
    | { kind: "unlock"; work_order_id: string; routing_step_seq: number },
) {
  const existing = structuredClone(
    readCache<GatesPayload>(client, ["mes-gates", tenant]) ?? { company, gates: [], quarantine_intents: [] },
  );
  const idx = existing.gates.findIndex(
    g => g.work_order_id === action.work_order_id && Number(g.routing_step_seq) === action.routing_step_seq,
  );
  if (action.kind === "measure") {
    const nextGate: MesGateDto = {
      work_order_id: action.work_order_id,
      routing_step_seq: action.routing_step_seq,
      parent_serial: null,
      blocked: !action.pass,
      blocking_ncr_id: action.pass ? null : `NCR-SAMPLE-${Date.now().toString().slice(-3)}`,
      allows_downstream: action.pass,
      gate: action.pass ? "open" : "blocked_by_ncr",
    };
    if (idx >= 0) existing.gates[idx] = nextGate;
    else existing.gates.push(nextGate);
  } else if (idx >= 0) {
    existing.gates[idx] = { ...existing.gates[idx], blocked: false, blocking_ncr_id: null, allows_downstream: true, gate: "open" };
  }
  writeCache(client, ["mes-gates", tenant], existing);
  saveSnapshot(client, tenant);
}

export function sampleGenealogyAction(
  client: QueryClient,
  tenant: string,
  company: string,
  action:
    | { kind: "bind"; work_order_id: string; parent_serial: string; component_part: string; lot_or_serial: string; qty: string; solid_name?: string }
    | { kind: "freeze"; work_order_id: string; parent_serial: string },
) {
  const existing = structuredClone(
    readCache<GenealogyPayload>(client, ["mes-genealogy", tenant]) ?? { company, links: [], frozen_as_built: [] },
  );
  if (action.kind === "bind") {
    existing.links.push({
      company,
      plant: "RP01-01",
      work_order_id: action.work_order_id,
      parent_serial: action.parent_serial,
      component_part: action.component_part,
      child_lot_or_serial: { lot: action.lot_or_serial },
      qty: { value: action.qty, unit: "ea" },
      solid_name: action.solid_name ?? "",
    });
  } else {
    existing.frozen_as_built.push({
      work_order_id: action.work_order_id,
      parent_serial: action.parent_serial,
      frozen_at: new Date().toISOString(),
    });
  }
  writeCache(client, ["mes-genealogy", tenant], existing);
  saveSnapshot(client, tenant);
}

export function sampleAckOutbox(client: QueryClient, tenant: string, eventId: string, ack: boolean) {
  const existing = structuredClone(readCache<OutboxPayload>(client, ["mes-external-outbox", tenant]));
  if (!existing) return;
  const ev = existing.events.find(item => item.event_id === eventId);
  if (ev) {
    ev.status = ack ? "acked" : "nacked";
    ev.attempts += 1;
  }
  writeCache(client, ["mes-external-outbox", tenant], existing);
  saveSnapshot(client, tenant);
}
