import type {
  MesExecutionRecord,
  MesGateDto,
  MesReasonCatalog,
  WorkOrderOperationSnapshot,
} from "../../../api/mesClient";
import { parseDecimal } from "../../../lib/format";
import { escapeHtml, printDocument } from "../../../lib/printDocument";
import type { WorkOrderComponentRecord } from "../../../types/domain";

export type ShopTab = "bench" | "orders" | "stations" | "oee";
export type ShopClockPhase = "setup" | "run" | "unattended_spindle";
export type ShopPriority = "normal" | "high" | "rush";
export type ShopFilter = "all" | "rush" | "missing_parts" | "running" | "paused" | "released" | "planned" | "overdue";
export type ShopSort = "due_asc" | "due_desc" | "priority";

export type ShopOpStatus = "Running" | "Paused" | "BlockedByNcr" | "Ready" | "Waiting" | "Completed";

export interface ShopRoutingOpDraft {
  seq: number;
  description: string;
  workCenterId: string;
  setupMinutes: string;
  runMinutesPerUnit: string;
  minSendAhead: string;
}

export interface ShopComponentRow extends WorkOrderComponentRecord {
  onHand?: number;
  available?: number;
}

export interface ShopOperationRow {
  key: string;
  seq: number;
  description: string;
  workCenterId: string;
  stationId: string;
  operatorId: string;
  parentSerial: string | null;
  setupMinutes: number;
  runMinutesPerUnit: number;
  actualSetupMinutes: number;
  actualRunMinutes: number;
  unattendedMinutes: number;
  confirmedGood: number;
  confirmedScrap: number;
  releasedToNext: number;
  unreleasedGood: number;
  inputAvailable: number;
  minSendAhead: number | null;
  autoReleaseOnConfirm: boolean;
  inspectionPlanId: string | null;
  status: ShopOpStatus;
  phase: ShopClockPhase;
  blocked: boolean;
  blockingNcrId: string | null;
  allowsDownstream: boolean;
  nextSeq: number | null;
  lastPauseReason: string | null;
}

export interface ShopExternalOwnership {
  system: string;
  externalOrderId: string;
  suppressLocalGl: boolean;
}

export interface ShopWorkOrder {
  workOrderId: string;
  partId: string;
  partName: string;
  description: string;
  revision: string;
  envelopeMm: string;
  materialSpec: string;
  routingId: string;
  salesOrderId?: string;
  customerName?: string;
  plantId: string;
  startDate: string;
  dueDate: string;
  rawStatus: string;
  statusLabel: string;
  priority: ShopPriority;
  isRush: boolean;
  targetQty: number;
  completedQty: number;
  scrapQty: number;
  remakeQty: number;
  quotedTotal?: number;
  actualLabor: number;
  actualMaterial: number;
  actualOverhead: number;
  actualOutside: number;
  actualScrap: number;
  components: ShopComponentRow[];
  operations: ShopOperationRow[];
  external?: ShopExternalOwnership;
  heldByEco?: string;
}

/** Composite execution key preserving concurrent operations and serials on one work order. */
export function execKey(workOrderId: string, seq: number, parentSerial?: string | null): string {
  return `${workOrderId}:${seq}:${parentSerial ?? ""}`;
}

export const STANDARD_REASON_CATALOG: MesReasonCatalog = {
  planned_downtime: [
    { code: "DT-SHIFT", category: "shift_change", label: "Shift change", planned: true },
    { code: "DT-BREAK", category: "break_meal", label: "Break or meal", planned: true },
    { code: "DT-PM", category: "planned_pm", label: "Planned PM", planned: true },
    { code: "DT-IDLE-DEMAND", category: "no_demand", label: "No scheduled demand", planned: true },
  ],
  unplanned_downtime: [
    { code: "DT-SETUP", category: "changeover_setup", label: "Changeover / setup", planned: false },
    { code: "DT-BREAKDOWN", category: "equipment_breakdown", label: "Equipment breakdown", planned: false },
    { code: "DT-TOOL", category: "tooling_change", label: "Tooling change or wear", planned: false },
    { code: "DT-MAT", category: "material_shortage", label: "Material shortage", planned: false },
    { code: "DT-QA-HOLD", category: "quality_hold", label: "Quality hold", planned: false },
    { code: "DT-OP-WAIT", category: "operator_wait", label: "Waiting for operator", planned: false },
    { code: "DT-ENG-HOLD", category: "engineering_hold", label: "Engineering hold", planned: false },
  ],
  scrap_reasons: [
    { code: "SCR-DIM", category: "dimensional_oot", label: "Dimensional out-of-tolerance", planned: false },
    { code: "SCR-SURF", category: "surface_finish", label: "Surface finish defect", planned: false },
    { code: "SCR-TOOL", category: "tool_breakage_chatter", label: "Tool breakage or chatter", planned: false },
    { code: "SCR-MAT", category: "material_defect", label: "Raw material defect", planned: false },
    { code: "SCR-SETUP", category: "setup_piece", label: "Setup / first-off piece", planned: false },
    { code: "SCR-ASM", category: "assembly_error", label: "Assembly error", planned: false },
    { code: "SCR-HAND", category: "handling_damage", label: "Handling damage", planned: false },
    { code: "SCR-OSP", category: "outside_process_defect", label: "Outside process defect", planned: false },
    { code: "SCR-OTHER", category: "other", label: "Other scrap", planned: false },
  ],
};

function parsePhase(raw?: string): ShopClockPhase {
  const lower = String(raw ?? "").toLowerCase();
  if (lower.includes("setup")) return "setup";
  if (lower.includes("unattended") || lower.includes("spindle")) return "unattended_spindle";
  return "run";
}

function parseOpStatus(
  exec: MesExecutionRecord | undefined,
  gate: MesGateDto | undefined,
  inputAvailable: number,
  confirmedGood: number,
  targetQty: number,
): ShopOpStatus {
  if (gate?.blocked) return "BlockedByNcr";
  const raw = String(exec?.status ?? "").toLowerCase();
  if (raw === "blocked_by_ncr") return "BlockedByNcr";
  if (raw === "running") return "Running";
  if (raw === "paused") return "Paused";
  if (raw === "completed" || (targetQty > 0 && confirmedGood >= targetQty)) return "Completed";
  if (inputAvailable > 0) return "Ready";
  return "Waiting";
}

function extractOwnership(raw: unknown): ShopExternalOwnership | undefined {
  if (!raw || typeof raw !== "object") return undefined;
  const obj = raw as Record<string, unknown>;
  const ext = (obj.ExternalErp ?? obj.external_erp ?? obj) as Record<string, unknown>;
  const system = typeof ext.system === "string" ? ext.system : "";
  const externalOrderId = typeof ext.external_order_id === "string" ? ext.external_order_id : "";
  if (!system || !externalOrderId) return undefined;
  return {
    system,
    externalOrderId,
    suppressLocalGl: ext.suppress_local_gl !== false,
  };
}

function summarizeWoStatus(rawStatus: string, ops: ShopOperationRow[]): string {
  const lower = rawStatus.toLowerCase();
  if (lower === "cancelled") return "Cancelled";
  if (lower === "completed" || lower === "closed") return "Completed";
  if (ops.some(op => op.status === "BlockedByNcr")) return "QA Hold";
  if (ops.some(op => op.status === "Running")) return "Running";
  if (ops.some(op => op.status === "Paused")) return "Paused";
  if (lower === "planned" || lower === "draft") return "Planned";
  if (lower === "released" || lower === "in_progress") return "Released";
  return rawStatus || "Released";
}

export interface BuildShopOrdersInput {
  masterWos: Array<{ id: string; data: Record<string, unknown> }>;
  opsWos: Array<Record<string, unknown>>;
  executions: MesExecutionRecord[];
  gates: MesGateDto[];
  items: Array<{ id: string; data: Record<string, unknown> }>;
  routings: Array<{ id: string; data: Record<string, unknown> }>;
  ecos: Array<Record<string, unknown>>;
  stockByPart?: Map<string, { onHand: number; available: number }>;
}

/** Merges master WOs, live per-op snapshots, multi-op MES executions, and QA gates. */
export function buildShopWorkOrders({
  masterWos,
  opsWos,
  executions,
  gates,
  items,
  routings,
  ecos,
  stockByPart,
}: BuildShopOrdersInput): ShopWorkOrder[] {
  const itemById = new Map<string, Record<string, unknown>>();
  for (const item of items) itemById.set(item.id, item.data);

  const routingById = new Map<string, Record<string, unknown>>();
  for (const rt of routings) routingById.set(rt.id, rt.data);

  const opsByWoId = new Map<string, Record<string, unknown>>();
  for (const opsWo of opsWos) {
    const id = String(opsWo.id ?? opsWo.work_order_id ?? "");
    if (id) opsByWoId.set(id, opsWo);
  }

  // Multi-op execution index keyed by `${woId}:${seq}:${serial}` — never flattens 1-op-per-WO.
  const execsByKey = new Map<string, MesExecutionRecord>();
  const execsByWo = new Map<string, MesExecutionRecord[]>();
  for (const ex of executions) {
    const key = execKey(ex.work_order_id, Number(ex.routing_step_seq), ex.parent_serial);
    execsByKey.set(key, ex);
    const list = execsByWo.get(ex.work_order_id) ?? [];
    list.push(ex);
    execsByWo.set(ex.work_order_id, list);
  }

  const gateByKey = new Map<string, MesGateDto>();
  for (const gate of gates) {
    gateByKey.set(execKey(gate.work_order_id, Number(gate.routing_step_seq), gate.parent_serial), gate);
  }

  const heldEcoByWo = new Map<string, string>();
  for (const eco of ecos) {
    const held = Array.isArray(eco.held_work_orders) ? eco.held_work_orders : [];
    const ecoId = String(eco.id ?? eco.eco_id ?? "");
    for (const woId of held) {
      if (typeof woId === "string" && ecoId) heldEcoByWo.set(woId, ecoId);
    }
  }

  const seen = new Set<string>();
  const combined: Array<{ id: string; master?: Record<string, unknown>; ops?: Record<string, unknown> }> = [];
  for (const row of masterWos) {
    seen.add(row.id);
    combined.push({ id: row.id, master: row.data, ops: opsByWoId.get(row.id) });
  }
  for (const [id, ops] of opsByWoId) {
    if (!seen.has(id)) combined.push({ id, ops });
  }

  return combined.map(({ id, master, ops }) => {
    const data = { ...(ops ?? {}), ...(master ?? {}) };
    const partId = String(data.item_id ?? data.part_id ?? "UNKNOWN");
    const itemData = itemById.get(partId);
    const routingId = String(data.routing_id ?? ops?.routing_id ?? "");
    const routingData = routingById.get(routingId);
    const targetQty = Math.max(0, parseDecimal(String(data.qty_ordered ?? data.planned_qty ?? "1")));
    const completedQty = parseDecimal(String(ops?.qty_completed ?? data.qty_completed ?? "0"));
    const scrapQty = parseDecimal(String(ops?.qty_scrapped ?? data.qty_scrapped ?? "0"));
    const remakeQty = parseDecimal(String(ops?.qty_remake ?? data.qty_remake ?? "0"));
    const rawStatus = String(ops?.status ?? data.status ?? "released");
    const rawPriority = String(data.priority ?? (data.is_rush ? "rush" : "normal")).toLowerCase();
    const isRush = Boolean(data.is_rush) || rawPriority === "rush";
    const priority: ShopPriority = isRush ? "rush" : rawPriority === "high" ? "high" : "normal";

    const woExecs = (execsByWo.get(id) ?? []).slice().sort((a, b) => a.routing_step_seq - b.routing_step_seq);
    const snapshots = Array.isArray(ops?.operations) ? (ops.operations as WorkOrderOperationSnapshot[]) : [];
    const masterOps = Array.isArray(routingData?.ops) ? (routingData.ops as Array<Record<string, unknown>>) : [];

    let rawOpDefs: Array<{
      seq: number;
      description: string;
      workCenterId: string;
      setupMinutes: number;
      runMinutesPerUnit: number;
      confirmedGood: number;
      confirmedScrap: number;
      releasedToNext: number;
      unreleasedGood: number;
      inputAvailable: number;
      minSendAhead: number | null;
      autoReleaseOnConfirm: boolean;
      inspectionPlanId: string | null;
    }>;

    if (snapshots.length > 0) {
      rawOpDefs = snapshots.map(snap => ({
        seq: Number(snap.seq),
        description: snap.description || `Op ${snap.seq}`,
        workCenterId: snap.work_center_id || "WC-SHOP",
        setupMinutes: parseDecimal(snap.setup_minutes),
        runMinutesPerUnit: parseDecimal(snap.run_minutes_per_unit),
        confirmedGood: parseDecimal(snap.confirmed_good_qty),
        confirmedScrap: parseDecimal(snap.confirmed_scrap_qty),
        releasedToNext: parseDecimal(snap.released_to_next_qty),
        unreleasedGood: parseDecimal(snap.unreleased_good_qty),
        inputAvailable: parseDecimal(snap.input_available_qty),
        minSendAhead: snap.min_send_ahead ? parseDecimal(snap.min_send_ahead) : null,
        autoReleaseOnConfirm: Boolean(snap.auto_release_on_confirm),
        inspectionPlanId: snap.inspection_plan_id ?? null,
      }));
    } else if (masterOps.length > 0) {
      rawOpDefs = masterOps.map((op, index) => ({
        seq: Number(op.op_seq ?? op.seq ?? (index + 1) * 10),
        description: String(op.name ?? op.description ?? `Op ${(index + 1) * 10}`),
        workCenterId: String(op.work_center_id ?? "WC-SHOP"),
        setupMinutes: parseDecimal(String(op.setup_minutes ?? "0")),
        runMinutesPerUnit: parseDecimal(String(op.run_minutes_per_unit ?? "0")),
        confirmedGood: 0,
        confirmedScrap: 0,
        releasedToNext: 0,
        unreleasedGood: 0,
        inputAvailable: index === 0 ? targetQty + remakeQty : 0,
        minSendAhead: op.min_send_ahead ? parseDecimal(String(op.min_send_ahead)) : null,
        autoReleaseOnConfirm: Boolean(op.auto_release_on_confirm),
        inspectionPlanId: typeof op.inspection_plan_id === "string" ? op.inspection_plan_id : null,
      }));
    } else if (woExecs.length > 0) {
      rawOpDefs = woExecs.map((ex, index) => ({
        seq: Number(ex.routing_step_seq),
        description: `Operation ${ex.routing_step_seq}`,
        workCenterId: String(ex.work_center_id ?? ex.station_id ?? "WC-SHOP"),
        setupMinutes: 0,
        runMinutesPerUnit: 0,
        confirmedGood: parseDecimal(String(ex.good_qty ?? "0")),
        confirmedScrap: parseDecimal(String(ex.scrap_qty ?? "0")),
        releasedToNext: parseDecimal(String(ex.released_to_next_qty ?? "0")),
        unreleasedGood: Math.max(0, parseDecimal(String(ex.good_qty ?? "0")) - parseDecimal(String(ex.released_to_next_qty ?? "0"))),
        inputAvailable: index === 0 ? targetQty + remakeQty : targetQty,
        minSendAhead: null,
        autoReleaseOnConfirm: false,
        inspectionPlanId: null,
      }));
    } else {
      rawOpDefs = [{
        seq: 10,
        description: "Shop Operation",
        workCenterId: "WC-SHOP",
        setupMinutes: 0,
        runMinutesPerUnit: 0,
        confirmedGood: completedQty,
        confirmedScrap: scrapQty,
        releasedToNext: 0,
        unreleasedGood: 0,
        inputAvailable: targetQty + remakeQty,
        minSendAhead: null,
        autoReleaseOnConfirm: false,
        inspectionPlanId: null,
      }];
    }

    const operations: ShopOperationRow[] = rawOpDefs.map((def, idx) => {
      const ex = execsByKey.get(execKey(id, def.seq, null))
        ?? woExecs.find(candidate => Number(candidate.routing_step_seq) === def.seq);
      const gate = gateByKey.get(execKey(id, def.seq, ex?.parent_serial ?? null));
      const confirmedGood = Math.max(def.confirmedGood, parseDecimal(String(ex?.good_qty ?? "0")));
      const confirmedScrap = Math.max(def.confirmedScrap, parseDecimal(String(ex?.scrap_qty ?? "0")));
      const releasedToNext = Math.max(def.releasedToNext, parseDecimal(String(ex?.released_to_next_qty ?? "0")));
      const unreleasedGood = Math.max(0, confirmedGood - releasedToNext);
      const status = parseOpStatus(ex, gate, def.inputAvailable, confirmedGood, targetQty);
      const lastPause = ex?.pauses && ex.pauses.length > 0 ? ex.pauses[ex.pauses.length - 1] : undefined;

      return {
        key: execKey(id, def.seq, ex?.parent_serial ?? null),
        seq: def.seq,
        description: def.description,
        workCenterId: String(ex?.work_center_id ?? def.workCenterId),
        stationId: String(ex?.station_id ?? def.workCenterId),
        operatorId: String(ex?.operator_id ?? ""),
        parentSerial: ex?.parent_serial ?? null,
        setupMinutes: def.setupMinutes,
        runMinutesPerUnit: def.runMinutesPerUnit,
        actualSetupMinutes: parseDecimal(String(ex?.setup_minutes ?? "0")),
        actualRunMinutes: parseDecimal(String(ex?.run_minutes ?? "0")),
        unattendedMinutes: parseDecimal(String(ex?.unattended_spindle_minutes ?? "0")),
        confirmedGood,
        confirmedScrap,
        releasedToNext,
        unreleasedGood,
        inputAvailable: def.inputAvailable,
        minSendAhead: def.minSendAhead,
        autoReleaseOnConfirm: def.autoReleaseOnConfirm,
        inspectionPlanId: def.inspectionPlanId,
        status,
        phase: parsePhase(ex?.phase),
        blocked: Boolean(gate?.blocked || status === "BlockedByNcr"),
        blockingNcrId: gate?.blocking_ncr_id ?? null,
        allowsDownstream: gate ? gate.allows_downstream : true,
        nextSeq: idx + 1 < rawOpDefs.length ? rawOpDefs[idx + 1].seq : null,
        lastPauseReason: lastPause?.reason ?? null,
      };
    });

    const rawComps = Array.isArray(data.components) ? (data.components as WorkOrderComponentRecord[]) : [];
    const components: ShopComponentRow[] = rawComps.map(comp => {
      const stock = stockByPart?.get(comp.part_id);
      return {
        ...comp,
        onHand: stock?.onHand,
        available: stock?.available,
      };
    });

    const quotedRaw = data.quoted_total ?? ops?.quoted_total;
    const quotedTotal = quotedRaw !== undefined && quotedRaw !== null && String(quotedRaw).trim() !== ""
      ? parseDecimal(String(quotedRaw))
      : undefined;

    return {
      workOrderId: id,
      partId,
      partName: String(itemData?.name ?? data.description ?? partId),
      description: String(data.description ?? itemData?.name ?? partId),
      revision: String(data.revision ?? itemData?.current_revision ?? itemData?.revision ?? "A"),
      envelopeMm: String(itemData?.envelope_mm ?? "—"),
      materialSpec: String(itemData?.material_spec ?? ""),
      routingId,
      salesOrderId: typeof data.sales_order_id === "string" && data.sales_order_id ? data.sales_order_id : undefined,
      customerName: typeof data.customer_name === "string" ? data.customer_name : undefined,
      plantId: String(data.plant_id ?? data.plant ?? "US01-01"),
      startDate: String(data.start_date ?? ""),
      dueDate: String(data.due_date ?? ""),
      rawStatus,
      statusLabel: summarizeWoStatus(rawStatus, operations),
      priority,
      isRush,
      targetQty,
      completedQty,
      scrapQty,
      remakeQty,
      quotedTotal,
      actualLabor: parseDecimal(String(data.actual_labor_cost ?? "0")),
      actualMaterial: parseDecimal(String(data.actual_material_cost ?? "0")),
      actualOverhead: parseDecimal(String(data.actual_overhead_cost ?? "0")),
      actualOutside: parseDecimal(String(data.outside_processing_cost ?? "0")),
      actualScrap: parseDecimal(String(data.scrap_cost ?? "0")),
      components,
      operations,
      external: extractOwnership(data.ownership ?? ops?.ownership),
      heldByEco: heldEcoByWo.get(id),
    };
  });
}

export function computeJobCosts(wo: ShopWorkOrder, sheet?: Record<string, unknown>) {
  const material = parseDecimal(String(sheet?.actual_material_cost ?? wo.actualMaterial));
  const labor = parseDecimal(String(sheet?.actual_total_labor_cost ?? wo.actualLabor));
  const overhead = parseDecimal(String(sheet?.actual_machine_overhead_cost ?? wo.actualOverhead));
  const outside = parseDecimal(String(sheet?.outside_processing_cost ?? wo.actualOutside));
  const scrap = parseDecimal(String(sheet?.scrap_cost ?? wo.actualScrap));
  const direct = material + labor + overhead + outside;
  const total = sheet?.actual_total_cost !== undefined ? parseDecimal(String(sheet.actual_total_cost)) : (direct || scrap);
  const completed = parseDecimal(String(sheet?.qty_completed ?? wo.completedQty));
  const quoted = sheet?.quoted_revenue !== undefined
    ? parseDecimal(String(sheet.quoted_revenue))
    : (wo.quotedTotal ?? 0);
  const started = completed > 0 || total > 0;
  const marginPct = started && quoted > 0 ? ((quoted - total) / quoted) * 100 : null;
  return { material, labor, overhead, outside, scrap, total, quoted, marginPct, completed, started };
}

export function printWorkOrderTraveler(wo: ShopWorkOrder) {
  const opRows = wo.operations.map(op => `<tr>
    <td>OP${op.seq}</td>
    <td>${escapeHtml(op.description)}</td>
    <td>${escapeHtml(op.workCenterId)}</td>
    <td style="text-align:right">${op.setupMinutes}m / ${op.runMinutesPerUnit}m</td>
    <td style="text-align:right">${op.minSendAhead ? `${op.minSendAhead} pcs` : "Full batch"}</td>
    <td style="text-align:right">${op.confirmedGood} / ${wo.targetQty}</td>
  </tr>`).join("");

  const compRows = wo.components.map(comp => `<tr>
    <td>${escapeHtml(comp.part_id)}</td>
    <td>${escapeHtml(comp.description ?? "")}</td>
    <td style="text-align:right">${escapeHtml(comp.qty_required)} ${escapeHtml(comp.unit ?? "ea")}</td>
    <td style="text-align:right">${escapeHtml(comp.qty_issued ?? "0")}</td>
  </tr>`).join("");

  const html = `<!doctype html><html lang="en"><head><meta charset="utf-8"><title>Traveler ${escapeHtml(wo.workOrderId)}</title>
  <style>body{font-family:system-ui,sans-serif;max-width:780px;margin:24px auto;color:#0a2540;font-size:13px}
  h1{margin:0 0 4px;font-size:20px}p{margin:0 0 12px;color:#3c4d5e}
  table{width:100%;border-collapse:collapse;margin:12px 0 20px}
  th,td{border-bottom:1px solid #d0d9e4;padding:7px 8px;text-align:left}th{font-size:11px;text-transform:uppercase;color:#596779}</style></head>
  <body><h1>${escapeHtml(wo.workOrderId)} · ${escapeHtml(wo.partId)} Rev ${escapeHtml(wo.revision)}</h1>
  <p>${escapeHtml(wo.partName)} · Qty ${wo.targetQty}${wo.dueDate ? ` · Due ${escapeHtml(wo.dueDate)}` : ""}${wo.salesOrderId ? ` · ${escapeHtml(wo.salesOrderId)}` : ""}</p>
  <h2>Routing Operations</h2>
  <table><thead><tr><th>Seq</th><th>Operation</th><th>Work Center</th><th style="text-align:right">Setup / Run</th><th style="text-align:right">Send-ahead</th><th style="text-align:right">Good / Qty</th></tr></thead>
  <tbody>${opRows}</tbody></table>
  ${compRows ? `<h2>Materials & Kit List</h2><table><thead><tr><th>Part</th><th>Description</th><th style="text-align:right">Required</th><th style="text-align:right">Issued</th></tr></thead><tbody>${compRows}</tbody></table>` : ""}
  </body></html>`;
  printDocument(html, `Traveler ${wo.workOrderId}`);
}
