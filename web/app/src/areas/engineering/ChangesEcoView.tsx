import { useEffect, useMemo, useRef, useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import {
  AlertTriangle,
  Clock,
  Database,
  FolderKanban,
  GitCompare,
  Layers,
  Link2,
  Lock,
  Play,
  Plus,
  Settings2,
  ShieldAlert,
  Trash2,
  Users,
  Wrench,
} from "lucide-react";
import { BomcadApiError, bomcadApi } from "../../api/client";
import { useQueryErrorToast } from "../../api/useQueryErrorToast";
import {
  isLocalDirectCadFormat,
  requiresServerCadConversion,
} from "../../components/BomcadViewer3D";
import { DrawerModal } from "../../components/DrawerModal";
import { OpenEscalationsChip } from "../../components/OpenEscalationsChip";
import { RowActionMenu } from "../../components/RowActionMenu";
import { BKQ_ECM_5000000412, isHanaSandboxTenant } from "../../data/hanaSandboxData";
import { formatEnumLabel, formatStatusLabel } from "../../lib/enumLabels";
import { formatMoney, parseDecimal, todayIsoDate, triggerBlobDownload } from "../../lib/format";
import { consumeNavHint, emitNavHints, useNavHintListener } from "../../lib/navHints";
import { useShowSapCodes } from "../../lib/preferences";
import { useAppState, useCapabilities } from "../../state/AppStateContext";
import type {
  BomRecord,
  EcoBomChangeDto,
  EcoRecordDto,
  EcoRoutingChangeDto,
  EcoWorkflowDto,
  ImplementEcoResponse,
  ItemRecord,
  SalesOrderRecord,
  TenantFileMeta,
  TenantMemberDto,
  WorkOrderRecord,
} from "../../types/domain";
import { EcoDetailDrawer } from "./EcoDetailDrawer";
import { EcoEtoProjectsTab } from "./EcoEtoProjectsTab";
import { EcoWorkflowBuilderModal } from "./EcoWorkflowBuilderModal";
import { TeamMembersModal } from "./TeamMembersModal";

type BomRedlineAction = "add" | "remove" | "change_qty" | "replace_part";

interface BomRedlineDraft {
  action: BomRedlineAction;
  part_id: string;
  replacement_part_id: string;
  qty_per: string;
  unit: string;
  note: string;
}

const BOM_REDLINE_UNITS = ["ea", "in", "ft", "mm", "lb", "kg", "set", "pack"] as const;

function nextRevisionLabel(fromRev: string): string {
  const trimmed = fromRev.trim().toUpperCase();
  if (/^[A-Y]$/.test(trimmed)) {
    return String.fromCharCode(trimmed.charCodeAt(0) + 1);
  }
  const num = Number(trimmed);
  if (/^\d+$/.test(trimmed) && Number.isFinite(num)) {
    return String(num + 1);
  }
  return trimmed === "Z" ? "AA" : "B";
}

function formatVaultFileOptionLabel(file: TenantFileMeta): string {
  const rev = (file.revision ?? "").trim();
  const revPart = rev ? `Rev ${rev}` : "Unrevised";
  const stateRaw = (file.pdm_state ?? "").trim();
  const statePart = stateRaw ? ` · ${formatStatusLabel(stateRaw)}` : "";
  return `${file.filename} · ${revPart}${statePart}`;
}

function isPdfVaultFile(file: TenantFileMeta): boolean {
  const name = (file.filename ?? "").trim().toLowerCase();
  const mime = (file.mime_type ?? "").trim().toLowerCase();
  return name.endsWith(".pdf") || mime === "application/pdf" || mime.includes("pdf");
}

function isEligibleAfterFile(
  file: TenantFileMeta,
  beforeFileId: string,
  fromRev: string,
): boolean {
  if (beforeFileId && file.file_id === beforeFileId) return false;
  if (isPdfVaultFile(file)) return false;
  const state = (file.pdm_state ?? "").trim().toLowerCase();
  if (state === "obsolete") return false;
  if (state === "released") {
    const fromNorm = fromRev.trim().toLowerCase();
    const fileRev = (file.revision ?? "").trim().toLowerCase();
    if (fromNorm && fileRev === fromNorm) return false;
  }
  return true;
}

function emptyBomRedlineDraft(): BomRedlineDraft {
  return {
    action: "add",
    part_id: "",
    replacement_part_id: "",
    qty_per: "1",
    unit: "ea",
    note: "",
  };
}

function isDirectBuildWorkOrder(
  woItemId: string | undefined | null,
  ecoPartId: string | undefined | null,
): boolean {
  const woPart = (woItemId ?? "").trim().toLowerCase();
  const targetPart = (ecoPartId ?? "").trim().toLowerCase();
  return Boolean(woPart && targetPart && woPart === targetPart);
}

function draftsToEcoBomChanges(drafts: BomRedlineDraft[]): {
  changes: EcoBomChangeDto[];
  error?: string;
} {
  const changes: EcoBomChangeDto[] = [];
  for (let i = 0; i < drafts.length; i += 1) {
    const d = drafts[i];
    const partId = d.part_id.trim();
    if (!partId) continue;
    if (d.action === "replace_part" && !d.replacement_part_id.trim()) {
      return {
        changes: [],
        error: `BOM redline #${i + 1} (Replace Part) requires a replacement part ID`,
      };
    }
    if (d.action === "change_qty" && parseDecimal(d.qty_per) <= 0) {
      return {
        changes: [],
        error: `BOM redline #${i + 1} (Change Qty) requires a positive quantity`,
      };
    }
    changes.push({
      action: d.action,
      part_id: partId,
      ...(d.action === "replace_part" ? { replacement_part_id: d.replacement_part_id.trim() } : {}),
      ...(d.action !== "remove" && d.qty_per.trim() ? { qty_per: d.qty_per.trim() } : {}),
      ...(d.action !== "remove" && d.unit.trim() ? { unit: d.unit.trim().toLowerCase() } : {}),
      ...(d.note.trim() ? { note: d.note.trim() } : {}),
    });
  }
  return { changes };
}

function formatBomChangeBadge(ch: EcoBomChangeDto): { label: string; badgeClass: string } {
  const act = String(ch.action ?? "add").toLowerCase();
  const qtySuffix = ch.qty_per !== undefined && ch.qty_per !== null ? ` (${ch.qty_per} ${ch.unit ?? "ea"})` : "";
  if (act === "remove") {
    return { label: `Remove ${ch.part_id}`, badgeClass: "badge-red" };
  }
  if (act === "change_qty" || act === "update_qty") {
    return { label: `Qty ${ch.part_id} → ${ch.qty_per ?? "1"} ${ch.unit ?? "ea"}`, badgeClass: "badge-amber" };
  }
  if (act === "replace_part" || act === "replace") {
    return {
      label: `Replace ${ch.part_id} → ${ch.replacement_part_id ?? "?"}${qtySuffix}`,
      badgeClass: "badge-blue",
    };
  }
  return { label: `+ Add ${ch.part_id}${qtySuffix}`, badgeClass: "badge-green" };
}

interface NormalizedHanaEcmOrder {
  aufnr: string;
  plant: string;
  material: string;
  revlv: string;
  qty: number;
  dates: string;
  scrapWipQty: number;
  scrapCost: string;
  cutoverQty: number;
  cutoverCost: string;
  replacementCastingsQty: number;
  reworkInPlaceQty: number;
  alertCode: string | null;
  disposition: string;
}

interface NormalizedHanaEcm {
  aennr: string;
  datuv: string;
  aenst: string;
  rlkey: string;
  material: string;
  plant: string;
  fromRev: string;
  toRev: string;
  addedMm3: number;
  removedMm3: number;
  isAdditive: boolean;
  reworkImpossible: boolean;
  totalScrapQty: number;
  totalScrapCost: string;
  totalCutoverQty: number;
  totalReplacementQty: number;
  totalReplacementCost: string;
  aeoiLinks: string[];
  findings: Array<{ code: string; objectId: string; message: string }>;
  affectedOrders: NormalizedHanaEcmOrder[];
}

interface LiveCompareEcoResult {
  ecoId: string;
  partId: string;
  fromRev: string;
  toRev: string;
  processKind: string;
  currency: string;
  addedMm3: number;
  removedMm3: number;
  movedMm: number;
  compareSummaryWords: string;
  compareMs: number;
  scrapWriteoff: string;
  reworkCost: string;
  poExposure: string;
  totalTransitionCost: string;
  totalFinancialExposure: string;
  affectedWorkOrders: Array<{
    workOrderId: string;
    plant: string;
    status: string;
    disposition: string;
    scrapWriteoff: string;
    reworkCost: string;
    rationale: string;
    affectedOpSeq?: number;
    qtyPastOp?: string;
    qtyUnstarted?: string;
    replacementQty?: string;
  }>;
  affectedPoCount: number;
  affectedStockCount: number;
  changeOrderDelta?: {
    scrappedWipQty: string;
    replacementQty: string;
    reprogrammingFee: string;
    cutoverQty: string;
    totalQuoteDelta: string;
    summary: string;
  };
}

interface LiveQmelRow {
  qmnum: string;
  qmart: string;
  matnr: string;
  werks: string;
  description: string;
  status: string;
  createdDate: string;
}

interface RoutingRedlineDraft {
  action: "add" | "update" | "remove";
  seq: string;
  op_name: string;
  work_center: string;
  setup_min: string;
  run_min_per_unit: string;
  instructions: string;
}

function emptyRoutingRedlineDraft(nextSeq = 10): RoutingRedlineDraft {
  return {
    action: "update",
    seq: String(nextSeq),
    op_name: "",
    work_center: "",
    setup_min: "15",
    run_min_per_unit: "5",
    instructions: "",
  };
}

function draftsToEcoRoutingChanges(drafts: RoutingRedlineDraft[]): EcoRoutingChangeDto[] {
  const out: EcoRoutingChangeDto[] = [];
  for (const d of drafts) {
    const seq = Math.max(1, Math.round(Number(d.seq) || 0));
    if (!seq) continue;
    if (d.action !== "remove" && !d.op_name.trim() && !d.work_center.trim() && !d.instructions.trim()) {
      continue;
    }
    out.push({
      action: d.action,
      seq,
      ...(d.op_name.trim() ? { op_name: d.op_name.trim() } : {}),
      ...(d.work_center.trim() ? { work_center: d.work_center.trim() } : {}),
      ...(d.setup_min.trim() ? { setup_min: d.setup_min.trim() } : {}),
      ...(d.run_min_per_unit.trim() ? { run_min_per_unit: d.run_min_per_unit.trim() } : {}),
      ...(d.instructions.trim() ? { instructions: d.instructions.trim() } : {}),
    });
  }
  return out;
}

function formatRoutingChangeBadge(rc: EcoRoutingChangeDto): { label: string; badgeClass: string } {
  const act = String(rc.action ?? "update").toLowerCase();
  const base = `Op ${rc.seq}${rc.op_name ? ` ${rc.op_name}` : ""}${rc.work_center ? ` @ ${rc.work_center}` : ""}`;
  if (act === "remove") return { label: `Remove ${base}`, badgeClass: "badge-red" };
  if (act === "add") return { label: `+ Add ${base}`, badgeClass: "badge-green" };
  return { label: `Update ${base}`, badgeClass: "badge-blue" };
}

function normalizeLaneKey(raw?: string | null): "standard_ccb" | "special_order_fast_track" | "quality_capa_fix" {
  const k = (raw ?? "").trim().toLowerCase();
  if (k.includes("fast")) return "special_order_fast_track";
  if (k.includes("capa") || k.includes("quality")) return "quality_capa_fix";
  return "standard_ccb";
}

function formatLaneLabel(raw?: string | null): string {
  const key = normalizeLaneKey(raw);
  if (key === "special_order_fast_track") return "Special-Order Fast-Track";
  if (key === "quality_capa_fix") return "Quality / CAPA";
  return "Standard CCB";
}

function humanizeEnumFallback(raw: string): string {
  return raw
    .trim()
    .replace(/[_-]+/g, " ")
    .replace(/\b\w/g, (ch) => ch.toUpperCase());
}

function formatProcessKind(raw?: string): string {
  const key = (raw ?? "").trim().toLowerCase();
  if (key === "subtractive_cnc" || key === "subtractive") return "CNC Machining";
  if (key === "additive_fff" || key === "additive_print" || key === "additive") return "3D Printing";
  return key ? humanizeEnumFallback(key) : "CNC Machining";
}

function formatDisposition(raw?: string): string {
  const key = (raw ?? "").trim().toLowerCase();
  switch (key) {
    case "continue_old_rev":
      return "Continue Current Rev";
    case "rework_in_place":
      return "Rework in Place";
    case "scrap_wip":
      return "Scrap WIP";
    case "scrap_and_remake":
      return "Scrap & Remake";
    case "cutover_unstarted":
    case "zero_cost_cutover":
      return "Zero-Cost Cutover";
    case "hold_for_review":
      return "Hold for Review";
    default:
      return key ? humanizeEnumFallback(key) : "Continue Current Rev";
  }
}

function formatEcoStatus(raw?: string): string {
  const key = (raw ?? "draft").trim().toLowerCase();
  if (key === "in_review") return "In Review";
  if (key === "changes_requested") return "Changes Requested";
  return formatStatusLabel(key);
}

function ecoStatusSignalClass(raw?: string): string {
  const key = (raw ?? "draft").trim().toLowerCase();
  if (key === "implemented" || key === "approved") return "ok";
  if (key === "rejected") return "err";
  if (key === "in_review" || key === "changes_requested") return "warn";
  return "neutral";
}

function formatWipCutoverWarning(w: Record<string, unknown>): string {
  if (typeof w.message === "string" && w.message.trim()) return w.message.trim();
  if (typeof w.reason === "string" && w.reason.trim()) {
    const wo = w.work_order_id ? `${String(w.work_order_id)}: ` : "";
    return `${wo}${w.reason.trim()}`;
  }
  const bits: string[] = [];
  if (w.work_order_id) bits.push(`WO ${String(w.work_order_id)}`);
  if (w.status) bits.push(formatStatusLabel(String(w.status)));
  if (w.warning || w.code) bits.push(String(w.warning ?? w.code));
  return bits.join(" · ") || "Active WIP cutover review required";
}

type ExtendedImplementEcoResponse = ImplementEcoResponse & {
  wip_cutover_warnings?: Array<Record<string, unknown>>;
  obsolete_po_alerts?: Array<Record<string, unknown>>;
  staged_prs?: Array<Record<string, unknown>>;
  released_file_ids?: string[];
  obsoleted_file_ids?: string[];
};

function defaultLiveEcoId(): string {
  return `ECO-${new Date().getFullYear()}-01`;
}

function formatMoneyObj(raw: unknown, fallbackCcy = "USD"): string {
  if (raw && typeof raw === "object") {
    const m = raw as Record<string, unknown>;
    const ccy = typeof m.currency === "string" && m.currency.trim() ? m.currency.trim() : fallbackCcy;
    return formatMoney(String(m.amount ?? "0"), ccy);
  }
  if (typeof raw === "string" || typeof raw === "number") {
    return formatMoney(raw, fallbackCcy);
  }
  return formatMoney("0", fallbackCcy);
}

function parseLiveHanaEcms(raw: Record<string, unknown> | undefined): NormalizedHanaEcm[] {
  if (!raw || typeof raw !== "object") return [];
  const reportsRaw: Array<Record<string, unknown>> = [];
  if (Array.isArray(raw.blast_radius_reports)) {
    for (const item of raw.blast_radius_reports) {
      if (item && typeof item === "object") reportsRaw.push(item as Record<string, unknown>);
    }
  } else if (raw.primary_blast_radius && typeof raw.primary_blast_radius === "object") {
    reportsRaw.push(raw.primary_blast_radius as Record<string, unknown>);
  }

  return reportsRaw.map((rep) => {
    const aennr = String(rep.aennr ?? "ECM-LIVE");
    const datuv = String(rep.datuv ?? "—");
    const material = String(rep.primary_part_id ?? rep.material ?? "—");
    const plant = String(rep.plant ?? "—");
    const fromRev = String(rep.from_rev ?? "01");
    const toRev = String(rep.to_rev ?? "02");
    const addedMm3 = Number(rep.added_mm3 ?? 0);
    const removedMm3 = Number(rep.removed_mm3 ?? 0);
    const isAdditive = Boolean(rep.is_additive_geometry ?? addedMm3 > 0.1);
    const reworkImpossible = Boolean(rep.rework_physically_impossible);

    const totalScrapCostObj = rep.total_scrap_wip_cost as Record<string, unknown> | undefined;
    const ccy =
      totalScrapCostObj && typeof totalScrapCostObj.currency === "string"
        ? totalScrapCostObj.currency
        : "USD";

    const aeoiLinks: string[] = Array.isArray(rep.object_links)
      ? (rep.object_links as Array<Record<string, unknown>>).map((lnk) => {
          const objType = String(lnk.object_type ?? "OBJ");
          const objId = String(lnk.object_id ?? "");
          if (lnk.old_component && lnk.new_component) {
            return `${objType}: ${String(lnk.old_component)} → ${String(lnk.new_component)}`;
          }
          if (lnk.from_rev && lnk.to_rev) {
            return `${objType}: ${objId} (Rev ${String(lnk.from_rev)} → ${String(lnk.to_rev)})`;
          }
          return `${objType}: ${objId}`;
        })
      : [];

    const findings: Array<{ code: string; objectId: string; message: string }> = Array.isArray(
      rep.findings,
    )
      ? (rep.findings as Array<Record<string, unknown>>).map((f) => ({
          code: String(f.code ?? "ECM-FINDING"),
          objectId: String(f.object_id ?? ""),
          message: String(f.message ?? ""),
        }))
      : [];

    const affectedOrders: NormalizedHanaEcmOrder[] = Array.isArray(rep.work_order_impacts)
      ? (rep.work_order_impacts as Array<Record<string, unknown>>).map((wo) => {
          const errCodes = Array.isArray(wo.error_codes)
            ? (wo.error_codes as unknown[]).map(String)
            : [];
          const gstrp = String(wo.gstrp ?? "");
          const gltrp = String(wo.gltrp ?? "");
          return {
            aufnr: String(wo.aufnr ?? "WO"),
            plant: String(wo.plant ?? plant),
            material: String(wo.part_id ?? material),
            revlv: String(wo.revlv ?? fromRev),
            qty: parseDecimal(String(wo.planned_qty ?? "0")),
            dates: gstrp && gltrp ? `${gstrp} → ${gltrp}` : gstrp || "—",
            scrapWipQty: parseDecimal(String(wo.scrap_wip_qty ?? "0")),
            scrapCost: formatMoneyObj(wo.scrap_wip_cost, ccy),
            cutoverQty: parseDecimal(String(wo.zero_cost_cutover_qty ?? "0")),
            cutoverCost: formatMoney("0", ccy),
            replacementCastingsQty: parseDecimal(String(wo.replacement_casting_qty ?? "0")),
            reworkInPlaceQty: parseDecimal(String(wo.rework_in_place_qty ?? "0")),
            alertCode: errCodes[0] ?? (wo.stale_order_rev_flag ? "ECM-STALE-ORDER-REV" : null),
            disposition: String(wo.rationale ?? "Evaluated against active work order cutover."),
          };
        })
      : [];

    return {
      aennr,
      datuv,
      aenst: String(rep.aenst ?? "01"),
      rlkey: rep.rlkey === false ? "Draft" : "Released",
      material,
      plant,
      fromRev,
      toRev,
      addedMm3: Number.isFinite(addedMm3) ? addedMm3 : 0,
      removedMm3: Number.isFinite(removedMm3) ? removedMm3 : 0,
      isAdditive,
      reworkImpossible,
      totalScrapQty: parseDecimal(String(rep.total_scrap_wip_qty ?? "0")),
      totalScrapCost: formatMoneyObj(rep.total_scrap_wip_cost, ccy),
      totalCutoverQty: parseDecimal(String(rep.total_zero_cost_cutover_qty ?? "0")),
      totalReplacementQty: parseDecimal(String(rep.total_replacement_casting_qty ?? "0")),
      totalReplacementCost: formatMoneyObj(rep.total_replacement_casting_cost, ccy),
      aeoiLinks,
      findings,
      affectedOrders,
    };
  });
}

function parseLiveQmel(raw: Record<string, unknown> | undefined): LiveQmelRow[] {
  const arr = Array.isArray(raw?.qmel_notifications)
    ? (raw.qmel_notifications as Array<Record<string, unknown>>)
    : Array.isArray(raw?.quality_notifications)
      ? (raw.quality_notifications as Array<Record<string, unknown>>)
      : [];
  return arr.map((q, idx) => ({
    qmnum: String(q.qmnum ?? q.notification_id ?? q.id ?? `QMEL-${idx + 1}`),
    qmart: String(q.qmart ?? q.notification_type ?? "Q1"),
    matnr: String(q.matnr ?? q.material ?? "—"),
    werks: String(q.werks ?? q.plant ?? "—"),
    description: String(q.qmtxt ?? q.description ?? q.short_text ?? "Quality notification"),
    status: String(q.status ?? "Open"),
    createdDate: String(q.erdat ?? q.created_date ?? "—"),
  }));
}

function parseCompareEcoResponse(
  res: Record<string, unknown>,
  defaults: { ecoId: string; partId: string; fromRev: string; toRev: string; processKind: string },
): LiveCompareEcoResult {
  const summary = (res.compare_summary && typeof res.compare_summary === "object"
    ? res.compare_summary
    : {}) as Record<string, unknown>;
  const br = (res.blast_radius && typeof res.blast_radius === "object"
    ? res.blast_radius
    : {}) as Record<string, unknown>;
  const geom = (br.geometry && typeof br.geometry === "object"
    ? br.geometry
    : {}) as Record<string, unknown>;
  const fin = (br.financial_impact && typeof br.financial_impact === "object"
    ? br.financial_impact
    : {}) as Record<string, unknown>;
  const currency = typeof fin.currency === "string" && fin.currency.trim() ? fin.currency : "USD";

  const addedRaw = geom.added_mm3 ?? summary.added_mm3 ?? 0;
  const removedRaw = geom.removed_mm3 ?? summary.removed_mm3 ?? 0;
  const movedRaw = geom.moved_mm ?? summary.moved_mm ?? 0;

  const affectedWorkOrders = Array.isArray(br.affected_work_orders)
    ? (br.affected_work_orders as Array<Record<string, unknown>>).map((w) => {
        const split =
          w.wip_split && typeof w.wip_split === "object"
            ? (w.wip_split as Record<string, unknown>)
            : null;
        return {
          workOrderId: String(w.work_order_id ?? "WO"),
          plant: String(w.plant ?? "—"),
          status: String(w.status ?? "open"),
          disposition: String(w.recommended_disposition ?? "continue_old_rev"),
          scrapWriteoff: formatMoney(String(w.scrap_writeoff ?? "0"), currency),
          reworkCost: formatMoney(String(w.rework_cost ?? "0"), currency),
          rationale: String(w.rationale ?? ""),
          affectedOpSeq:
            split && split.affected_op_seq !== undefined ? Number(split.affected_op_seq) : undefined,
          qtyPastOp: split?.qty_past_affected_op !== undefined ? String(split.qty_past_affected_op) : undefined,
          qtyUnstarted: split?.qty_raw_unstarted !== undefined ? String(split.qty_raw_unstarted) : undefined,
          replacementQty:
            split?.replacement_bar_stock_qty !== undefined
              ? String(split.replacement_bar_stock_qty)
              : undefined,
        };
      })
    : [];

  const coRaw =
    br.customer_change_order_delta && typeof br.customer_change_order_delta === "object"
      ? (br.customer_change_order_delta as Record<string, unknown>)
      : null;

  return {
    ecoId: String(coRaw?.eco_id ?? defaults.ecoId),
    partId: String(br.part_id ?? defaults.partId),
    fromRev: String(br.from_rev ?? defaults.fromRev),
    toRev: String(br.to_rev ?? defaults.toRev),
    processKind: String(br.process_kind ?? defaults.processKind),
    currency,
    addedMm3: Number(addedRaw ?? 0),
    removedMm3: Number(removedRaw ?? 0),
    movedMm: Number(movedRaw ?? 0),
    compareSummaryWords: String(
      summary.words ?? geom.summary_text ?? "3D revision comparison complete.",
    ),
    compareMs: Number(res.compare_ms ?? geom.compare_ms ?? 0),
    scrapWriteoff: formatMoney(String(fin.scrap_writeoff ?? "0"), currency),
    reworkCost: formatMoney(String(fin.rework_cost ?? "0"), currency),
    poExposure: formatMoney(String(fin.po_exposure ?? "0"), currency),
    totalTransitionCost: formatMoney(String(fin.total_transition_cost ?? "0"), currency),
    totalFinancialExposure: formatMoney(String(fin.total_financial_exposure ?? "0"), currency),
    affectedWorkOrders,
    affectedPoCount: Array.isArray(br.affected_po_lines) ? br.affected_po_lines.length : 0,
    affectedStockCount: Array.isArray(br.affected_stock) ? br.affected_stock.length : 0,
    changeOrderDelta: coRaw
      ? {
          scrappedWipQty: String(coRaw.scrapped_wip_qty ?? "0"),
          replacementQty: String(coRaw.replacement_material_qty ?? "0"),
          reprogrammingFee: formatMoney(String(coRaw.reprogramming_and_setup_fee ?? "0"), currency),
          cutoverQty: String(coRaw.cutover_unstarted_qty ?? "0"),
          totalQuoteDelta: formatMoney(String(coRaw.total_quote_delta ?? "0"), currency),
          summary: String(coRaw.summary ?? ""),
        }
      : undefined,
  };
}

export function ChangesEcoView() {
  const queryClient = useQueryClient();
  const caps = useCapabilities();
  const {
    activeTenant,
    activeTenantObj,
    isLiveServerConnected,
    liveAuthenticated,
    selectedPartId: ctxSelectedPartId,
    selectedCadFileId: ctxSelectedCadFileId,
    hanaMeta,
    inspect,
    navigate,
    pushToast,
    reportApiError,
  } = useAppState();
  const canEditEng = !isLiveServerConnected || caps.can_edit_engineering_master;
  const canApproveEco = !isLiveServerConnected || caps.can_approve_eco;
  const canViewGovernance =
    !isLiveServerConnected ||
    caps.can_approve_eco ||
    caps.can_edit_engineering_master ||
    caps.is_admin;
  const canPushWo = !isLiveServerConnected || caps.can_approve_eco || caps.can_release_production;
  const canLinkSalesOrder =
    !isLiveServerConnected ||
    caps.can_edit_engineering_master ||
    caps.can_manage_quality ||
    caps.can_write_sales ||
    caps.is_admin;

  const activeCompany = activeTenantObj?.companies?.[0] ?? "US01";
  const isOfflineBkq = !isLiveServerConnected && isHanaSandboxTenant(activeTenant);
  const showHanaEcm = isLiveServerConnected ? hanaMeta.active : isOfflineBkq;
  const [showSapCodes] = useShowSapCodes();

  const [subtab, setSubtab] = useState<"cnc-eco" | "eto" | "hana-ecm">(
    showHanaEcm ? "hana-ecm" : "cnc-eco",
  );
  const [wipePct, setWipePct] = useState(52);
  const [hanaWipePct, setHanaWipePct] = useState(50);
  const [running, setRunning] = useState(false);

  // Engineering Review Queue filter state & modals
  const [laneFilter, setLaneFilter] = useState<string>("all");
  const [statusFilter, setStatusFilter] = useState<string>("all");
  const [assigneeFilter, setAssigneeFilter] = useState<string>("all");
  const [overdueOnlyFilter, setOverdueOnlyFilter] = useState(false);
  const [workflowModalOpen, setWorkflowModalOpen] = useState(false);
  const [teamModalOpen, setTeamModalOpen] = useState(false);
  const [detailEcoId, setDetailEcoId] = useState<string | null>(null);
  const [linkSoModalEco, setLinkSoModalEco] = useState<EcoRecordDto | null>(null);
  const [linkSoId, setLinkSoId] = useState("");
  const [linkSoReason, setLinkSoReason] = useState("");
  const [linkSoNotified, setLinkSoNotified] = useState(false);
  const [linkingSo, setLinkingSo] = useState(false);

  // New ECO and blast-radius parameters
  const [ecoId, setEcoId] = useState(() => (isLiveServerConnected ? defaultLiveEcoId() : "ECO-2026-09"));
  const [partId, setPartId] = useState(() => (isLiveServerConnected ? (ctxSelectedPartId || "") : "PRT-SHF-405"));
  const [fromRev, setFromRev] = useState(() => (isLiveServerConnected ? "A" : "D"));
  const [toRev, setToRev] = useState(() => (isLiveServerConnected ? "B" : "E"));
  const [processKind, setProcessKind] = useState<"subtractive_cnc" | "additive_fff">("subtractive_cnc");
  const [affectedOpSeq] = useState("20");
  const [reprogramFee] = useState("250.00");
  const [markupPct] = useState("15");
  const [beforeFileId, setBeforeFileId] = useState("");
  const [afterFileId, setAfterFileId] = useState("");
  const [beforeFileTouched, setBeforeFileTouched] = useState(false);
  const [afterFileTouched, setAfterFileTouched] = useState(false);
  const [compareResult, setCompareResult] = useState<LiveCompareEcoResult | null>(null);

  // Persisted ECO lifecycle state
  const [createOpen, setCreateOpen] = useState(false);
  const [newEcoTitle, setNewEcoTitle] = useState("");
  const [newEcoReason, setNewEcoReason] = useState("Customer engineering revision");
  const [newEcoLane, setNewEcoLane] = useState("standard_ccb");
  const [newEcoWorkflowId, setNewEcoWorkflowId] = useState("");
  const [newEcoPriority, setNewEcoPriority] = useState("normal");
  const [newEcoAssignee, setNewEcoAssignee] = useState("");
  const [newEcoDueDate, setNewEcoDueDate] = useState("");
  const [newEcoEffectiveDate, setNewEcoEffectiveDate] = useState("");
  const [newEcoBomChanges, setNewEcoBomChanges] = useState<BomRedlineDraft[]>([]);
  const [newEcoRoutingChanges, setNewEcoRoutingChanges] = useState<RoutingRedlineDraft[]>([]);
  const [savingEco, setSavingEco] = useState(false);
  const [busyEcoId, setBusyEcoId] = useState<string | null>(null);
  const [implementingEco, setImplementingEco] = useState<EcoRecordDto | null>(null);
  const [implPlaceMesHold, setImplPlaceMesHold] = useState(true);
  const [implBumpItemRev, setImplBumpItemRev] = useState(true);
  const [implementResult, setImplementResult] = useState<ExtendedImplementEcoResponse | null>(null);
  const [pushWoIdsSelected, setPushWoIdsSelected] = useState<string[]>([]);
  const [pushingPostImplWos, setPushingPostImplWos] = useState(false);
  const [postImplPushWarnings, setPostImplPushWarnings] = useState<Array<Record<string, unknown>>>([]);

  // Multi-ECO HANA selector
  const [selectedHanaIdx, setSelectedHanaIdx] = useState(0);

  // Reactive ⌘K & cross-view navigation hints (works on mount AND when already on eng.eco!)
  useNavHintListener(() => {
    const tabHint = consumeNavHint("bomcad.eco.tab");
    if (tabHint === "eto") {
      setSubtab("eto");
    } else if (tabHint === "queue" || tabHint === "cnc-eco") {
      setSubtab("cnc-eco");
    } else if (tabHint === "hana-ecm" && showHanaEcm) {
      setSubtab("hana-ecm");
    }
    const focusEcoId = consumeNavHint("bomcad.eco.focusEcoId");
    if (focusEcoId) {
      setSubtab("cnc-eco");
      setDetailEcoId(focusEcoId);
    }
    const revisePartId = consumeNavHint("bomcad.eco.revisePartId");
    const reviseFromRev = consumeNavHint("bomcad.eco.reviseFromRev");
    if (revisePartId) {
      setSubtab("cnc-eco");
      setPartId(revisePartId);
      if (reviseFromRev) {
        setFromRev(reviseFromRev);
        setToRev(nextRevisionLabel(reviseFromRev));
      }
      setNewEcoTitle(`Revise BOM for ${revisePartId}`);
      if (canEditEng) {
        setCreateOpen(true);
      }
    }
  });

  const prevResetKeyRef = useRef<string>(`${activeTenant}|${isLiveServerConnected}|${showHanaEcm}`);
  useEffect(() => {
    const resetKey = `${activeTenant}|${isLiveServerConnected}|${showHanaEcm}`;
    if (prevResetKeyRef.current === resetKey) return;
    prevResetKeyRef.current = resetKey;
    setSubtab(showHanaEcm ? "hana-ecm" : "cnc-eco");
    setCompareResult(null);
    setImplementResult(null);
    setDetailEcoId(null);
    setSelectedHanaIdx(0);
    setBeforeFileId("");
    setAfterFileId("");
    setBeforeFileTouched(false);
    setAfterFileTouched(false);
    if (isLiveServerConnected) {
      setEcoId(defaultLiveEcoId());
      setPartId(ctxSelectedPartId || "");
      setFromRev("A");
      setToRev("B");
    } else {
      setEcoId("ECO-2026-09");
      setPartId("PRT-SHF-405");
      setFromRev("D");
      setToRev("E");
    }
  }, [activeTenant, ctxSelectedPartId, isLiveServerConnected, showHanaEcm]);

  const itemsQuery = useQuery({
    queryKey: ["master", activeTenant, "items"],
    queryFn: () => bomcadApi.listMaster<ItemRecord>(activeTenant, "items", { include_archived: false }),
    enabled: liveAuthenticated,
    retry: false,
  });

  const bomsQuery = useQuery({
    queryKey: ["master", activeTenant, "boms"],
    queryFn: () => bomcadApi.listMaster<BomRecord>(activeTenant, "boms", { include_archived: false }),
    enabled: liveAuthenticated,
    retry: false,
  });

  const workOrdersQuery = useQuery({
    queryKey: ["master", activeTenant, "work-orders"],
    queryFn: () =>
      bomcadApi.listMaster<WorkOrderRecord>(activeTenant, "work-orders", { include_archived: false }),
    enabled: liveAuthenticated,
    retry: false,
  });

  const filesQuery = useQuery({
    queryKey: ["tenant-files", activeTenant],
    queryFn: () => bomcadApi.listTenantFiles(activeTenant),
    enabled: liveAuthenticated,
    retry: false,
  });

  const ecosQuery = useQuery({
    queryKey: ["ecm-ecos", activeTenant],
    queryFn: () => bomcadApi.listEcos(activeTenant, { company: activeCompany }),
    enabled: liveAuthenticated,
    retry: false,
  });

  const workflowsQuery = useQuery({
    queryKey: ["ecm-workflows", activeTenant],
    queryFn: () => bomcadApi.listEcoWorkflows(activeTenant, { company: activeCompany }),
    enabled: liveAuthenticated,
    retry: false,
  });

  const membersQuery = useQuery({
    queryKey: ["tenant-members", activeTenant],
    queryFn: () => bomcadApi.listTenantMembers(activeTenant),
    enabled: liveAuthenticated,
    retry: false,
  });

  const linkSalesOrdersQuery = useQuery({
    queryKey: ["master", activeTenant, "sales-orders"],
    queryFn: () =>
      bomcadApi.listMaster<SalesOrderRecord>(activeTenant, "sales-orders", { include_archived: false }),
    enabled: liveAuthenticated && Boolean(linkSoModalEco),
    retry: false,
  });

  const linkableSalesOrders = useMemo(
    () => (linkSalesOrdersQuery.data?.items ?? []).filter((e) => !e.archived).map((e) => e.data),
    [linkSalesOrdersQuery.data],
  );

  const handleLinkSalesOrderFromQueue = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!linkSoModalEco) return;
    const trimmedSo = linkSoId.trim();
    if (!trimmedSo) {
      pushToast({ tone: "warn", title: "Enter or select a Sales Order ID" });
      return;
    }
    setLinkingSo(true);
    try {
      const res = await bomcadApi.linkEcoToSalesOrder(activeTenant, linkSoModalEco.eco_id, {
        company: activeCompany,
        sales_order_id: trimmedSo,
        reason: linkSoReason.trim() || undefined,
        customer_notified: linkSoNotified,
      });
      await Promise.all([
        queryClient.invalidateQueries({ queryKey: ["ecm-ecos", activeTenant] }),
        queryClient.invalidateQueries({ queryKey: ["ecm-eco-detail", activeTenant, linkSoModalEco.eco_id] }),
        queryClient.invalidateQueries({
          queryKey: ["ecm-eco-special-order-impact", activeTenant, linkSoModalEco.eco_id],
        }),
      ]);
      const targetEcoId = linkSoModalEco.eco_id;
      const impact =
        res.special_order_impact && typeof res.special_order_impact === "object"
          ? (res.special_order_impact as Record<string, unknown>)
          : null;
      const slipDays = Number(impact?.max_delivery_slip_days ?? impact?.estimated_slip_days ?? 0);
      setLinkSoModalEco(null);
      setLinkSoId("");
      setLinkSoReason("");
      setLinkSoNotified(false);
      setDetailEcoId(targetEcoId);
      pushToast({
        tone: "ok",
        title: `Linked ${targetEcoId} to ${trimmedSo}`,
        detail:
          slipDays > 0
            ? `Projected schedule slip: +${slipDays} day(s). Opened impact summary.`
            : "Opened special-order cost and margin impact summary.",
      });
    } catch (err) {
      reportApiError(`Link ${linkSoModalEco.eco_id} to ${trimmedSo}`, err);
    } finally {
      setLinkingSo(false);
    }
  };

  const hanaPlmQuery = useQuery({
    queryKey: ["hana-engineering-plm", activeTenant],
    queryFn: () => bomcadApi.getHanaEngineeringPlm(activeTenant),
    enabled: liveAuthenticated && showHanaEcm && subtab === "hana-ecm",
    retry: false,
  });
  useQueryErrorToast(
    "HANA PLM query",
    hanaPlmQuery.error,
    liveAuthenticated && showHanaEcm && subtab === "hana-ecm",
  );

  const liveItems = useMemo<ItemRecord[]>(
    () => (itemsQuery.data?.items ?? []).filter((i) => !i.archived).map((i) => i.data),
    [itemsQuery.data],
  );
  const liveBoms = useMemo<BomRecord[]>(
    () => (bomsQuery.data?.items ?? []).filter((b) => !b.archived).map((b) => b.data),
    [bomsQuery.data],
  );
  const liveWorkOrders = useMemo<WorkOrderRecord[]>(
    () => (workOrdersQuery.data?.items ?? []).filter((w) => !w.archived).map((w) => w.data),
    [workOrdersQuery.data],
  );
  const liveWorkflows: EcoWorkflowDto[] = workflowsQuery.data?.workflows ?? [];
  const liveMembers: TenantMemberDto[] = membersQuery.data?.members ?? [];
  const liveVaultFiles = useMemo<TenantFileMeta[]>(
    () =>
      (filesQuery.data?.files ?? []).filter(
        (f) => (f.linked_entity_kind ?? "").trim().toLowerCase() !== "configurator_quote",
      ),
    [filesQuery.data],
  );
  const { partVaultFiles, otherVaultFiles } = useMemo(() => {
    const pLower = partId.trim().toLowerCase();
    const matched: TenantFileMeta[] = [];
    const other: TenantFileMeta[] = [];
    for (const f of liveVaultFiles) {
      const linked = (f.linked_entity_id ?? "").trim().toLowerCase();
      const cadPart = ((f as TenantFileMeta & { cad_part_id?: string | null }).cad_part_id ?? "")
        .trim()
        .toLowerCase();
      const isMatch =
        Boolean(pLower) &&
        (linked === pLower || cadPart === pLower || f.filename.toLowerCase().includes(pLower));
      if (isMatch) matched.push(f);
      else other.push(f);
    }
    return { partVaultFiles: matched, otherVaultFiles: other };
  }, [liveVaultFiles, partId]);
  const afterPartVaultFiles = useMemo(
    () => partVaultFiles.filter((f) => isEligibleAfterFile(f, beforeFileId, fromRev)),
    [beforeFileId, fromRev, partVaultFiles],
  );
  const afterOtherVaultFiles = useMemo(
    () => otherVaultFiles.filter((f) => isEligibleAfterFile(f, beforeFileId, fromRev)),
    [beforeFileId, fromRev, otherVaultFiles],
  );
  const liveCadFiles = useMemo<TenantFileMeta[]>(() => {
    const base = liveVaultFiles.filter(
      (f) => isLocalDirectCadFormat(f.filename) || requiresServerCadConversion(f.filename),
    );
    const pLower = partId.trim().toLowerCase();
    if (!pLower) return base;
    return [...base].sort((a, b) => {
      const aMatch =
        (a.linked_entity_id ?? "").trim().toLowerCase() === pLower ||
        a.filename.toLowerCase().includes(pLower);
      const bMatch =
        (b.linked_entity_id ?? "").trim().toLowerCase() === pLower ||
        b.filename.toLowerCase().includes(pLower);
      if (aMatch !== bMatch) return aMatch ? -1 : 1;
      return 0;
    });
  }, [liveVaultFiles, partId]);
  const persistedEcos = useMemo<EcoRecordDto[]>(
    () => (isLiveServerConnected ? (ecosQuery.data?.ecos ?? []) : []),
    [ecosQuery.data, isLiveServerConnected],
  );

  const todayStr = todayIsoDate();

  const getEcoSlaStatus = (
    eco: EcoRecordDto,
  ): {
    overdue: boolean;
    slaHours: number | null;
    hasSla: boolean;
    slaDueAt: string | null;
    workflowVersion: number | null;
    activeStageName: string | null;
    escalationRole: string | null;
  } => {
    const ext = eco as EcoRecordDto & {
      workflow_version?: number | null;
      active_stage_name?: string | null;
      sla_due_at?: string | null;
      is_overdue?: boolean;
      escalation_role?: string | null;
    };
    const st = String(eco.status ?? "draft").toLowerCase();
    const wf =
      (eco.workflow_id
        ? liveWorkflows.find((w) => w.workflow_id === eco.workflow_id)
        : undefined) ??
      liveWorkflows.find(
        (w) => normalizeLaneKey(w.lane) === normalizeLaneKey(eco.lane) && w.is_default,
      ) ??
      liveWorkflows.find((w) => normalizeLaneKey(w.lane) === normalizeLaneKey(eco.lane)) ??
      liveWorkflows.find((w) => w.is_default);
    const workflowVersion =
      typeof ext.workflow_version === "number" && ext.workflow_version > 0
        ? ext.workflow_version
        : typeof (wf as (EcoWorkflowDto & { version?: number }) | undefined)?.version === "number"
          ? ((wf as EcoWorkflowDto & { version?: number }).version ?? null)
          : null;
    const activeStageName =
      typeof ext.active_stage_name === "string" && ext.active_stage_name.trim()
        ? ext.active_stage_name.trim()
        : null;
    const slaDueAt =
      typeof ext.sla_due_at === "string" && ext.sla_due_at.trim() ? ext.sla_due_at.trim() : null;
    const escalationRole =
      typeof ext.escalation_role === "string" && ext.escalation_role.trim()
        ? ext.escalation_role.trim()
        : null;

    if (st === "draft" || st === "implemented" || st === "rejected") {
      return {
        overdue: false,
        slaHours: null,
        hasSla: false,
        slaDueAt: st === "draft" ? null : slaDueAt,
        workflowVersion,
        activeStageName,
        escalationRole: st === "draft" ? null : escalationRole,
      };
    }
    const stageSlaSum = (wf?.stages ?? []).reduce(
      (acc, s) => acc + (typeof s.sla_hours === "number" && s.sla_hours > 0 ? s.sla_hours : 0),
      0,
    );
    const wfSlaHours =
      typeof wf?.sla_hours === "number" && wf.sla_hours > 0
        ? wf.sla_hours
        : stageSlaSum > 0
          ? stageSlaSum
          : null;
    const dueOverdue = Boolean(eco.due_date && eco.due_date < todayStr);
    const slaDueOverdue = Boolean(
      slaDueAt && Number.isFinite(Date.parse(slaDueAt)) && Date.now() > Date.parse(slaDueAt),
    );
    let hoursOverdue = false;
    if (wfSlaHours && eco.created_at) {
      const createdMs = Date.parse(eco.created_at);
      if (Number.isFinite(createdMs)) {
        const elapsedHours = (Date.now() - createdMs) / 3_600_000;
        if (elapsedHours > wfSlaHours) hoursOverdue = true;
      }
    }
    const overdue =
      typeof ext.is_overdue === "boolean"
        ? ext.is_overdue
        : dueOverdue || slaDueOverdue || hoursOverdue;
    return {
      overdue,
      slaHours: wfSlaHours,
      hasSla: Boolean(wfSlaHours || eco.due_date || slaDueAt || ext.is_overdue !== undefined),
      slaDueAt,
      workflowVersion,
      activeStageName,
      escalationRole,
    };
  };

  const isEcoOverdue = (eco: EcoRecordDto): boolean => getEcoSlaStatus(eco).overdue;

  const overdueEcoCount = useMemo(
    () => persistedEcos.filter((eco) => isEcoOverdue(eco)).length,
    [liveWorkflows, persistedEcos, todayStr],
  );

  const assigneeOptions = useMemo(() => {
    const set = new Set<string>();
    for (const m of liveMembers) {
      if (m.display_name) set.add(m.display_name);
      else if (m.email) set.add(m.email);
    }
    for (const eco of persistedEcos) {
      if (eco.assignee && eco.assignee.trim()) set.add(eco.assignee.trim());
    }
    return Array.from(set).sort();
  }, [liveMembers, persistedEcos]);

  const filteredEcos = useMemo(() => {
    return persistedEcos.filter((eco) => {
      if (laneFilter !== "all" && normalizeLaneKey(eco.lane) !== laneFilter) return false;
      const st = String(eco.status ?? "draft").toLowerCase();
      if (statusFilter !== "all" && st !== statusFilter) return false;
      if (assigneeFilter === "__unassigned__") {
        if (eco.assignee && eco.assignee.trim().length > 0) return false;
      } else if (assigneeFilter !== "all" && (eco.assignee ?? "").trim() !== assigneeFilter) {
        return false;
      }
      if (overdueOnlyFilter && !isEcoOverdue(eco)) return false;
      return true;
    });
  }, [assigneeFilter, laneFilter, overdueOnlyFilter, persistedEcos, statusFilter, todayStr]);

  // Current BOM lines for the selected part (shown inside Create ECO & Implement ECO!)
  const currentPartBomLines = useMemo(() => {
    const target = (implementingEco?.part_id || partId || "").trim();
    if (!target) return [];
    return liveBoms
      .filter((b) => b.parent_item_id === target)
      .flatMap((b) => b.lines ?? []);
  }, [implementingEco?.part_id, liveBoms, partId]);

  const { postImplDirectWos, postImplParentAssemblyWos } = useMemo(() => {
    if (!implementResult) {
      return { postImplDirectWos: [] as WorkOrderRecord[], postImplParentAssemblyWos: [] as WorkOrderRecord[] };
    }
    const targetPart = implementResult.eco.part_id;
    const direct: WorkOrderRecord[] = [];
    const parentAssemblies: WorkOrderRecord[] = [];
    for (const wo of liveWorkOrders) {
      const st = String(wo.status ?? "planned").toLowerCase();
      if (st === "completed" || st === "closed" || st === "cancelled") continue;
      if (isDirectBuildWorkOrder(wo.item_id, targetPart)) {
        direct.push(wo);
      } else if ((wo.components ?? []).some((c) => isDirectBuildWorkOrder(c.part_id, targetPart))) {
        parentAssemblies.push(wo);
      }
    }
    return { postImplDirectWos: direct, postImplParentAssemblyWos: parentAssemblies };
  }, [implementResult, liveWorkOrders]);

  useEffect(() => {
    if (!liveAuthenticated || liveItems.length === 0) return;
    if (!partId || !liveItems.some((it) => it.id === partId)) {
      const preferred =
        (ctxSelectedPartId ? liveItems.find((it) => it.id === ctxSelectedPartId) : undefined) ??
        liveItems[0];
      if (preferred) setPartId(preferred.id);
    }
  }, [ctxSelectedPartId, liveAuthenticated, liveItems, partId]);

  // Sync default vault file selections to files matching the active part
  const prevSyncedPartRef = useRef<string>(partId);
  useEffect(() => {
    if (!liveAuthenticated) return;
    const partChanged = prevSyncedPartRef.current !== partId;
    prevSyncedPartRef.current = partId;
    if (partChanged) {
      setBeforeFileTouched(false);
      setAfterFileTouched(false);
    }
    if (liveVaultFiles.length === 0) {
      if (beforeFileId) setBeforeFileId("");
      if (afterFileId) setAfterFileId("");
      return;
    }
    const validIds = new Set(liveVaultFiles.map((f) => f.file_id));
    const eligibleAfterIds = new Set(
      liveVaultFiles
        .filter((f) => isEligibleAfterFile(f, beforeFileId, fromRev))
        .map((f) => f.file_id),
    );
    const currentBeforeValid = Boolean(beforeFileId && validIds.has(beforeFileId));
    const currentAfterValid = Boolean(afterFileId && eligibleAfterIds.has(afterFileId));
    if (beforeFileId && !currentBeforeValid) setBeforeFileId("");
    if (afterFileId && !currentAfterValid) setAfterFileId("");

    const partCadMatched = partVaultFiles.filter(
      (f) => isLocalDirectCadFormat(f.filename) || requiresServerCadConversion(f.filename),
    );
    const pool = partCadMatched.length > 0 ? partCadMatched : partVaultFiles;
    const fromRevLower = fromRev.trim().toLowerCase();
    const toRevLower = toRev.trim().toLowerCase();

    const pickDefaultBefore = (): string => {
      if (pool.length === 0) return "";
      const byRev = fromRevLower
        ? pool.find((f) => (f.revision ?? "").trim().toLowerCase() === fromRevLower)
        : undefined;
      const byCtx = ctxSelectedCadFileId
        ? pool.find((f) => f.file_id === ctxSelectedCadFileId)
        : undefined;
      return (byRev ?? byCtx ?? pool[0])?.file_id ?? "";
    };

    const pickDefaultAfter = (chosenBeforeId: string): string => {
      const eligiblePool = pool.filter((f) => isEligibleAfterFile(f, chosenBeforeId, fromRev));
      if (eligiblePool.length === 0) return "";
      const byRev = toRevLower
        ? eligiblePool.find((f) => (f.revision ?? "").trim().toLowerCase() === toRevLower)
        : undefined;
      if (byRev) return byRev.file_id;
      return eligiblePool[0]?.file_id ?? "";
    };

    if (partChanged) {
      const nextBefore = pickDefaultBefore();
      setBeforeFileId(nextBefore);
      setAfterFileId(pickDefaultAfter(nextBefore));
      return;
    }

    let resolvedBefore = currentBeforeValid ? beforeFileId : "";
    if (!beforeFileTouched && !resolvedBefore) {
      const nextBefore = pickDefaultBefore();
      if (nextBefore) {
        resolvedBefore = nextBefore;
        setBeforeFileId(nextBefore);
      }
    }
    if (!afterFileTouched && !currentAfterValid) {
      const nextAfter = pickDefaultAfter(resolvedBefore);
      if (nextAfter) {
        setAfterFileId(nextAfter);
      }
    }
  }, [
    afterFileId,
    afterFileTouched,
    beforeFileId,
    beforeFileTouched,
    ctxSelectedCadFileId,
    fromRev,
    liveAuthenticated,
    liveVaultFiles,
    partId,
    partVaultFiles,
    toRev,
  ]);

  const offlineBlastRadius = {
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
    disposition:
      "REWORK IN PLACE — Material removed only (+0.08 mm shoulder relief); existing WIP salvable.",
  };

  // HANA ECM multi-ECO normalization
  const liveHanaEcms = useMemo(
    () => (isLiveServerConnected ? parseLiveHanaEcms(hanaPlmQuery.data) : []),
    [hanaPlmQuery.data, isLiveServerConnected],
  );
  const liveQmelRows = useMemo(
    () => (isLiveServerConnected ? parseLiveQmel(hanaPlmQuery.data) : []),
    [hanaPlmQuery.data, isLiveServerConnected],
  );

  const offlineBkqEcm: NormalizedHanaEcm = useMemo(
    () => ({
      aennr: BKQ_ECM_5000000412.aennr,
      datuv: BKQ_ECM_5000000412.datuv,
      aenst: BKQ_ECM_5000000412.aenst,
      rlkey: BKQ_ECM_5000000412.rlkey,
      material: BKQ_ECM_5000000412.material,
      plant: "2010",
      fromRev: BKQ_ECM_5000000412.fromRev,
      toRev: BKQ_ECM_5000000412.toRev,
      addedMm3: BKQ_ECM_5000000412.addedMm3,
      removedMm3: BKQ_ECM_5000000412.removedMm3,
      isAdditive: true,
      reworkImpossible: true,
      totalScrapQty: 3,
      totalScrapCost: "€2,850.00",
      totalCutoverQty: 7,
      totalReplacementQty: 3,
      totalReplacementCost: "€1,230.00",
      aeoiLinks: BKQ_ECM_5000000412.aeoiLinks,
      findings: [
        {
          code: "ECM-STALE-ORDER-REV",
          objectId: "0001004498",
          message:
            "Production Order AFKO 0001004498 (15 EA BK-HSG-400 · 2026-07-06 → 2026-07-18) is scheduled after DATUV 2026-07-01 yet still holds stale Rev 02 RESB reservations for BK-BEARING-OLD instead of BK-BEARING-CERAMIC.",
        },
      ],
      affectedOrders: BKQ_ECM_5000000412.affectedOrders.map((o) => ({
        ...o,
        reworkInPlaceQty: 0,
      })),
    }),
    [],
  );

  const activeEcm: NormalizedHanaEcm | null = isLiveServerConnected
    ? (liveHanaEcms[selectedHanaIdx] ?? liveHanaEcms[0] ?? null)
    : offlineBkqEcm;

  const handleComputeEco = async () => {
    if (isLiveServerConnected && !liveAuthenticated) {
      pushToast({
        tone: "info",
        title: "Sign in required",
        detail: "Sign in to run 3D revision comparison and ECO impact analysis.",
      });
      return;
    }
    const activePartName =
      partId.trim() || (isLiveServerConnected ? liveItems[0]?.id || "PART-001" : "PRT-SHF-405");
    const activeEco =
      ecoId.trim() || (isLiveServerConnected ? defaultLiveEcoId() : "ECO-2026-09");

    if (!isLiveServerConnected) {
      pushToast({
        tone: "info",
        title: "Subtractive ECO blast-radius preview loaded",
        detail: "4 WIP shafts reworkable ($475.00), 0 scrapped.",
      });
      inspect({
        id: offlineBlastRadius.ecoId,
        kind: "Engineering Change Order",
        area: "engineering",
        title: `${offlineBlastRadius.partId} Rev ${offlineBlastRadius.fromRev} → ${offlineBlastRadius.toRev}`,
        status: { label: "Reworkable WIP", tone: "green" },
        deepLink: `bomcad://${activeTenant}/engineering/eco/${offlineBlastRadius.ecoId}`,
        sections: [
          {
            title: "3D Compare & Subtractive Delta",
            items: [
              { label: "Process Kind", value: offlineBlastRadius.processKind },
              {
                label: "Added Volume",
                value: `${offlineBlastRadius.materialAddedMm3.toFixed(1)} mm³`,
                mono: true,
              },
              {
                label: "Removed Volume",
                value: `${offlineBlastRadius.materialRemovedMm3.toFixed(1)} mm³`,
                mono: true,
              },
              {
                label: "WIP Reworkable",
                value: `${offlineBlastRadius.reworkableWipQty} EA`,
                mono: true,
                tone: "green",
              },
              {
                label: "WIP Scrapped",
                value: `${offlineBlastRadius.scrappedWipQty} EA`,
                mono: true,
              },
              {
                label: "Est. Rework Cost",
                value: formatMoney(offlineBlastRadius.reworkCostEst),
                mono: true,
              },
            ],
          },
        ],
      });
      return;
    }

    // Require two real CAD files when CAD vault has files
    if (liveCadFiles.length > 0 && (!beforeFileId || !afterFileId)) {
      pushToast({
        tone: "warn",
        title: "Two 3D CAD files required for 3D Compare",
        detail:
          "Select both Before and After CAD vault files in New ECO or an ECO drawer, or leave them blank when no 3D change is required.",
      });
      return;
    }

    setRunning(true);
    const basePayload: Record<string, unknown> = {
      company: activeCompany,
      eco_id: activeEco,
      part_id: activePartName,
      from_rev: fromRev.trim() || "A",
      to_rev: toRev.trim() || "B",
      process_kind: processKind,
      ...(affectedOpSeq.trim() ? { affected_op_seq: Number(affectedOpSeq) || 20 } : {}),
      ...(reprogramFee.trim() ? { change_order_setup_reprogram_fee: reprogramFee.trim() } : {}),
      ...(markupPct.trim() ? { change_order_markup_pct: markupPct.trim() } : {}),
      ...(beforeFileId ? { before_file_id: beforeFileId } : {}),
      ...(afterFileId ? { after_file_id: afterFileId } : {}),
    };

    try {
      let res: Record<string, unknown>;
      try {
        res = await bomcadApi.cadCompareEco(activeTenant, basePayload);
      } catch (err) {
        if (
          processKind === "additive_fff" &&
          err instanceof BomcadApiError &&
          (err.status === 422 || err.status === 400) &&
          /additive_print|unknown variant/i.test(err.message)
        ) {
          res = await bomcadApi.cadCompareEco(activeTenant, {
            ...basePayload,
            process_kind: "additive_print",
          });
        } else {
          throw err;
        }
      }

      const parsed = parseCompareEcoResponse(res, {
        ecoId: activeEco,
        partId: activePartName,
        fromRev: fromRev.trim() || "A",
        toRev: toRev.trim() || "B",
        processKind,
      });
      setCompareResult(parsed);

      pushToast({
        tone: "ok",
        title: `ECO blast-radius computed (${parsed.ecoId})`,
        detail: `Added ${parsed.addedMm3.toFixed(1)} mm³ · Removed ${parsed.removedMm3.toFixed(1)} mm³ · Transition cost ${parsed.totalTransitionCost}.`,
      });

      inspect({
        id: parsed.ecoId,
        kind: "Engineering Change Order",
        area: "engineering",
        title: `${parsed.partId} Rev ${parsed.fromRev} → ${parsed.toRev}`,
        status: {
          label: parsed.addedMm3 > 0.1 && parsed.processKind.includes("subtractive")
            ? "Scrap / Re-Cut Required"
            : "Blast Radius Computed",
          tone: parsed.addedMm3 > 0.1 && parsed.processKind.includes("subtractive") ? "red" : "green",
        },
        deepLink: `bomcad://${activeTenant}/engineering/eco/${parsed.ecoId}`,
        sections: [
          {
            title: "3D Compare & Financial Blast Radius",
            items: [
              { label: "Process", value: formatProcessKind(parsed.processKind) },
              { label: "Added Volume", value: `${parsed.addedMm3.toFixed(1)} mm³`, mono: true },
              { label: "Removed Volume", value: `${parsed.removedMm3.toFixed(1)} mm³`, mono: true },
              { label: "Scrap Write-Off", value: parsed.scrapWriteoff, mono: true },
              { label: "Rework Cost", value: parsed.reworkCost, mono: true },
              { label: "Transition Cost", value: parsed.totalTransitionCost, mono: true },
              { label: "Affected WOs / POs", value: `${parsed.affectedWorkOrders.length} WO / ${parsed.affectedPoCount} PO`, mono: true },
            ],
          },
        ],
      });
    } catch (err) {
      if (err instanceof BomcadApiError && err.status === 422 && (!beforeFileId || !afterFileId)) {
        pushToast({
          tone: "warn",
          title: "Two 3D CAD files required for 3D Compare",
          detail:
            "Select Before and After CAD vault files to run a 3D revision comparison, or leave them blank in New ECO when no 3D change is required.",
        });
      } else {
        reportApiError("ECO blast-radius analysis", err);
      }
    } finally {
      setRunning(false);
    }
  };

  const handleCreateEco = async () => {
    if (isLiveServerConnected && !liveAuthenticated) {
      pushToast({ tone: "info", title: "Sign in required", detail: "Sign in to create an Engineering Change Order." });
      return;
    }
    const pId = partId.trim();
    const title = newEcoTitle.trim() || `${pId} Rev ${fromRev} → ${toRev} Engineering Change`;
    if (!pId) {
      pushToast({ tone: "warn", title: "Part ID is required to create an ECO" });
      return;
    }
    const { changes: bomChanges, error: bomErr } = draftsToEcoBomChanges(newEcoBomChanges);
    if (bomErr) {
      pushToast({ tone: "error", title: bomErr });
      return;
    }
    const routingChanges = draftsToEcoRoutingChanges(newEcoRoutingChanges);
    setSavingEco(true);
    try {
      const created = await bomcadApi.createEco(activeTenant, {
        company: activeCompany,
        eco_id: ecoId.trim() || undefined,
        part_id: pId,
        from_rev: fromRev.trim() || "A",
        to_rev: toRev.trim() || "B",
        title,
        reason: newEcoReason.trim() || undefined,
        process_kind: processKind,
        before_file_id: beforeFileId || undefined,
        after_file_id: afterFileId || undefined,
        affected_op_seq: Number(affectedOpSeq) || undefined,
        lane: newEcoLane || undefined,
        workflow_id: newEcoWorkflowId || undefined,
        priority: newEcoPriority || undefined,
        assignee: newEcoAssignee.trim() || undefined,
        due_date: newEcoDueDate.trim() || undefined,
        effective_date: newEcoEffectiveDate.trim() || undefined,
        ...(bomChanges.length > 0 ? { bom_changes: bomChanges } : {}),
        ...(routingChanges.length > 0 ? { routing_changes: routingChanges } : {}),
      });
      await queryClient.invalidateQueries({ queryKey: ["ecm-ecos", activeTenant] });
      pushToast({
        tone: "ok",
        title: `Created ECO ${created.eco.eco_id}`,
        detail: `${created.eco.part_id} Rev ${created.eco.from_rev} → ${created.eco.to_rev} (${formatEcoStatus(created.eco.status)})${bomChanges.length > 0 ? ` · ${bomChanges.length} BOM redline(s)` : ""}${routingChanges.length > 0 ? ` · ${routingChanges.length} routing change(s)` : ""}.`,
      });
      setCreateOpen(false);
      setNewEcoTitle("");
      setNewEcoBomChanges([]);
      setNewEcoRoutingChanges([]);
      setBeforeFileTouched(false);
      setAfterFileTouched(false);
      setDetailEcoId(created.eco.eco_id);
    } catch (err) {
      reportApiError("Create ECO", err);
    } finally {
      setSavingEco(false);
    }
  };

  const handleApproveEco = async (id: string) => {
    setBusyEcoId(id);
    try {
      await bomcadApi.approveEco(activeTenant, id, {
        company: activeCompany,
        note: "Approved in Engineering Changes & ECO",
      });
      await Promise.all([
        queryClient.invalidateQueries({ queryKey: ["ecm-ecos", activeTenant] }),
        queryClient.invalidateQueries({ queryKey: ["ecm-eco-detail", activeTenant, id] }),
      ]);
      pushToast({ tone: "ok", title: `Approved ECO ${id}` });
    } catch (err) {
      if (err instanceof BomcadApiError && (err.status === 403 || err.status === 422)) {
        setDetailEcoId(id);
        pushToast({
          tone: "warn",
          title:
            err.status === 403
              ? "Independent reviewer required"
              : "Review stages or checklist required",
          detail:
            err.status === 403
              ? "Opened review drawer — assign another reviewer or apply Single-Owner Admin Override."
              : err.message,
        });
      } else {
        reportApiError(`Approve ECO ${id}`, err);
      }
    } finally {
      setBusyEcoId(null);
    }
  };

  const openImplementModal = (eco: EcoRecordDto) => {
    setImplementingEco(eco);
    setImplPlaceMesHold(true);
    setImplBumpItemRev(true);
  };

  const handleDownloadEcoPacketPdf = async (id: string) => {
    setBusyEcoId(id);
    try {
      const res = await bomcadApi.downloadEcoPacketPdf(activeTenant, id);
      triggerBlobDownload(res.blob, res.filename || `${id}-packet.pdf`);
      pushToast({ tone: "ok", title: `Downloaded ${id} ECO Packet PDF` });
    } catch (err) {
      reportApiError(`Download ${id} packet PDF`, err);
    } finally {
      setBusyEcoId(null);
    }
  };

  const handleConfirmImplementEco = async () => {
    if (!implementingEco) return;
    const id = implementingEco.eco_id;
    setBusyEcoId(id);
    try {
      const res = (await bomcadApi.implementEco(activeTenant, id, {
        company: activeCompany,
        place_mes_hold: implPlaceMesHold,
        bump_item_rev: implBumpItemRev,
      })) as ExtendedImplementEcoResponse;
      const appliedBomCount = (res.eco.bom_changes ?? implementingEco.bom_changes ?? []).length;
      const appliedRoutingCount = (
        res.eco.routing_changes ?? implementingEco.routing_changes ?? []
      ).length;
      setImplementResult(res);
      setPostImplPushWarnings([]);
      setPushWoIdsSelected(
        liveWorkOrders
          .filter((wo) => {
            const st = String(wo.status ?? "planned").toLowerCase();
            return (
              st !== "completed" &&
              st !== "closed" &&
              st !== "cancelled" &&
              isDirectBuildWorkOrder(wo.item_id, res.eco.part_id)
            );
          })
          .map((w) => w.id),
      );
      setImplementingEco(null);
      await Promise.all([
        queryClient.invalidateQueries({ queryKey: ["ecm-ecos", activeTenant] }),
        queryClient.invalidateQueries({ queryKey: ["ecm-eco-detail", activeTenant, id] }),
        queryClient.invalidateQueries({ queryKey: ["master", activeTenant, "items"] }),
        queryClient.invalidateQueries({ queryKey: ["master", activeTenant, "boms"] }),
        queryClient.invalidateQueries({ queryKey: ["master", activeTenant, "work-orders"] }),
      ]);
      const cutoverCount = Array.isArray(res.wip_cutover_warnings)
        ? res.wip_cutover_warnings.length
        : 0;
      pushToast({
        tone: cutoverCount > 0 ? "warn" : "ok",
        title: `Implemented ECO ${id}`,
        detail: `${res.held_work_orders.length} WO held · ${res.stale_nc_programs.length} stale NC flagged${
          cutoverCount > 0 ? ` · ${cutoverCount} WIP cutover warning(s)` : ""
        }${appliedBomCount > 0 ? ` · ${appliedBomCount} BOM redline(s) applied` : ""}${
          appliedRoutingCount > 0 ? ` · ${appliedRoutingCount} routing change(s)` : ""
        }${res.updated_item_rev ? ` · Rev bumped to ${res.updated_item_rev}` : ""}.`,
      });
    } catch (err) {
      reportApiError(`Implement ECO ${id}`, err);
    } finally {
      setBusyEcoId(null);
    }
  };

  const handlePushPostImplWorkOrders = async () => {
    if (!implementResult) return;
    const directIds = new Set(postImplDirectWos.map((wo) => wo.id));
    const directSelectedIds = pushWoIdsSelected.filter((id) => directIds.has(id));
    if (directSelectedIds.length === 0) return;
    setPushingPostImplWos(true);
    try {
      const res = (await bomcadApi.pushEcoToWorkOrders(activeTenant, implementResult.eco.eco_id, {
        company: activeCompany,
        work_order_ids: directSelectedIds,
      })) as Awaited<ReturnType<typeof bomcadApi.pushEcoToWorkOrders>> & {
        wip_cutover_warnings?: Array<Record<string, unknown>>;
      };
      const warnings = Array.isArray(res.wip_cutover_warnings) ? res.wip_cutover_warnings : [];
      setPostImplPushWarnings(warnings);
      await queryClient.invalidateQueries({ queryKey: ["master", activeTenant, "work-orders"] });
      pushToast({
        tone: warnings.length > 0 ? "warn" : "ok",
        title: `Pushed BOM redlines to ${res.updated_count} open work order(s)`,
        detail:
          res.updated_work_order_ids.length > 0
            ? `Updated: ${res.updated_work_order_ids.join(", ")}${
                warnings.length > 0 ? ` · ${warnings.length} WIP warning(s)` : ""
              }`
            : undefined,
      });
    } catch (err) {
      reportApiError("Push BOM redlines to open work orders", err);
    } finally {
      setPushingPostImplWos(false);
    }
  };

  const renderRoutingRedlineEditor = (
    drafts: RoutingRedlineDraft[],
    setDrafts: React.Dispatch<React.SetStateAction<RoutingRedlineDraft[]>>,
    testPrefix: string,
  ) => (
    <div
      data-testid={`${testPrefix}-routing-redlines`}
      style={{
        display: "flex",
        flexDirection: "column",
        gap: 8,
        paddingTop: 8,
        borderTop: "1px solid var(--border-hairline)",
      }}
    >
      <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", gap: 8 }}>
        <div>
          <strong style={{ fontSize: "var(--text-sm)", display: "inline-flex", alignItems: "center", gap: 5 }}>
            <Wrench size={13} />
            <span>Routing Operation Changes ({drafts.length})</span>
          </strong>
          <div style={{ fontSize: "var(--text-xs)", color: "var(--text-secondary)" }}>
            Add, update, or remove machining/assembly operations, work centers, and setup/run times.
          </div>
        </div>
        <button
          type="button"
          className="btn"
          data-testid={`${testPrefix}-add-routing-change-btn`}
          onClick={() => setDrafts((prev) => [...prev, emptyRoutingRedlineDraft((prev.length + 1) * 10)])}
        >
          <Plus size={12} />
          <span>Add Routing Change</span>
        </button>
      </div>
      {drafts.length === 0 ? (
        <div style={{ fontSize: "var(--text-xs)", color: "var(--text-muted)" }}>
          No routing changes attached yet.
        </div>
      ) : (
        <div style={{ display: "flex", flexDirection: "column", gap: 8 }}>
          {drafts.map((row, idx) => (
            <div
              key={idx}
              style={{
                border: "1px solid var(--border-hairline)",
                borderRadius: "var(--radius-sm)",
                padding: 8,
                background: "var(--bg-panel)",
                display: "flex",
                flexDirection: "column",
                gap: 8,
              }}
            >
              <div style={{ display: "grid", gridTemplateColumns: "110px 72px 1fr auto", gap: 8, alignItems: "end" }}>
                <div className="field">
                  <label>Action</label>
                  <select
                    className="select"
                    value={row.action}
                    onChange={(e) =>
                      setDrafts((prev) =>
                        prev.map((d, i) =>
                          i === idx ? { ...d, action: e.target.value as RoutingRedlineDraft["action"] } : d,
                        ),
                      )
                    }
                  >
                    <option value="add">Add Op</option>
                    <option value="update">Update Op</option>
                    <option value="remove">Remove Op</option>
                  </select>
                </div>
                <div className="field">
                  <label>Op Seq</label>
                  <input
                    type="number"
                    className="input mono num"
                    value={row.seq}
                    onChange={(e) =>
                      setDrafts((prev) => prev.map((d, i) => (i === idx ? { ...d, seq: e.target.value } : d)))
                    }
                  />
                </div>
                <div className="field">
                  <label>Operation Name</label>
                  <input
                    className="input"
                    placeholder="e.g. Finish Mill Boss"
                    value={row.op_name}
                    disabled={row.action === "remove"}
                    onChange={(e) =>
                      setDrafts((prev) => prev.map((d, i) => (i === idx ? { ...d, op_name: e.target.value } : d)))
                    }
                  />
                </div>
                <button
                  type="button"
                  className="btn btn-icon btn-ghost"
                  onClick={() => setDrafts((prev) => prev.filter((_, i) => i !== idx))}
                  aria-label={`Remove routing change ${idx + 1}`}
                >
                  <Trash2 size={13} />
                </button>
              </div>
              {row.action !== "remove" && (
                <div style={{ display: "grid", gridTemplateColumns: "1fr 90px 90px 1.2fr", gap: 8 }}>
                  <div className="field">
                    <label>Work Center</label>
                    <input
                      className="input mono"
                      placeholder="WC-VF4"
                      value={row.work_center}
                      onChange={(e) =>
                        setDrafts((prev) =>
                          prev.map((d, i) => (i === idx ? { ...d, work_center: e.target.value } : d)),
                        )
                      }
                    />
                  </div>
                  <div className="field">
                    <label>Setup (m)</label>
                    <input
                      className="input mono num"
                      value={row.setup_min}
                      onChange={(e) =>
                        setDrafts((prev) =>
                          prev.map((d, i) => (i === idx ? { ...d, setup_min: e.target.value } : d)),
                        )
                      }
                    />
                  </div>
                  <div className="field">
                    <label>Run (m/ea)</label>
                    <input
                      className="input mono num"
                      value={row.run_min_per_unit}
                      onChange={(e) =>
                        setDrafts((prev) =>
                          prev.map((d, i) => (i === idx ? { ...d, run_min_per_unit: e.target.value } : d)),
                        )
                      }
                    />
                  </div>
                  <div className="field">
                    <label>Instructions</label>
                    <input
                      className="input"
                      placeholder="Fixture / tooling note"
                      value={row.instructions}
                      onChange={(e) =>
                        setDrafts((prev) =>
                          prev.map((d, i) => (i === idx ? { ...d, instructions: e.target.value } : d)),
                        )
                      }
                    />
                  </div>
                </div>
              )}
            </div>
          ))}
        </div>
      )}
    </div>
  );

  const renderBomRedlineEditor = (
    drafts: BomRedlineDraft[],
    setDrafts: React.Dispatch<React.SetStateAction<BomRedlineDraft[]>>,
    testPrefix: string,
  ) => (
    <div
      data-testid={`${testPrefix}-bom-redlines`}
      style={{
        display: "flex",
        flexDirection: "column",
        gap: 8,
        paddingTop: 8,
        borderTop: "1px solid var(--border-hairline)",
      }}
    >
      <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", gap: 8 }}>
        <div>
          <strong style={{ fontSize: "var(--text-sm)" }}>BOM Redline Changes ({drafts.length})</strong>
          <div style={{ fontSize: "var(--text-xs)", color: "var(--text-secondary)" }}>
            Applied automatically to the assembly BOM when this ECO is implemented.
          </div>
        </div>
        <button
          type="button"
          className="btn"
          data-testid={`${testPrefix}-add-bom-change-btn`}
          onClick={() => setDrafts((prev) => [...prev, emptyBomRedlineDraft()])}
        >
          <Plus size={12} />
          <span>Add BOM Change</span>
        </button>
      </div>

      {drafts.length === 0 ? (
        <div style={{ fontSize: "var(--text-xs)", color: "var(--text-muted)" }}>
          No BOM redlines attached yet. Click Add BOM Change to add, remove, update quantity, or replace a component part.
        </div>
      ) : (
        <div style={{ display: "flex", flexDirection: "column", gap: 8 }}>
          {drafts.map((row, idx) => (
            <div
              key={idx}
              style={{
                border: "1px solid var(--border-hairline)",
                borderRadius: "var(--radius-sm)",
                padding: 8,
                background: "var(--bg-panel)",
                display: "flex",
                flexDirection: "column",
                gap: 8,
              }}
            >
              <div style={{ display: "grid", gridTemplateColumns: "1fr 1fr auto", gap: 8, alignItems: "end" }}>
                <div className="field">
                  <label>Redline Action</label>
                  <select
                    className="select"
                    aria-label={`BOM redline ${idx + 1} action`}
                    value={row.action}
                    onChange={(e) =>
                      setDrafts((prev) =>
                        prev.map((d, i) =>
                          i === idx ? { ...d, action: e.target.value as BomRedlineAction } : d,
                        ),
                      )
                    }
                  >
                    <option value="add">Add Part</option>
                    <option value="remove">Remove Part</option>
                    <option value="change_qty">Change Qty</option>
                    <option value="replace_part">Replace Part</option>
                  </select>
                </div>
                <div className="field">
                  <label>{row.action === "replace_part" ? "Old Part ID" : "Component Part ID"}</label>
                  <input
                    className="input mono"
                    list="eco-part-options"
                    placeholder="e.g. PRT-BRG-6004"
                    value={row.part_id}
                    onChange={(e) =>
                      setDrafts((prev) =>
                        prev.map((d, i) => (i === idx ? { ...d, part_id: e.target.value } : d)),
                      )
                    }
                  />
                </div>
                <button
                  type="button"
                  className="btn btn-icon btn-ghost"
                  title="Remove redline"
                  aria-label={`Remove BOM redline ${idx + 1}`}
                  onClick={() => setDrafts((prev) => prev.filter((_, i) => i !== idx))}
                >
                  <Trash2 size={13} />
                </button>
              </div>
              <div className="form-grid">
                {row.action === "replace_part" && (
                  <div className="field">
                    <label>Replacement Part ID</label>
                    <input
                      className="input mono"
                      list="eco-part-options"
                      placeholder="New component part ID"
                      value={row.replacement_part_id}
                      onChange={(e) =>
                        setDrafts((prev) =>
                          prev.map((d, i) => (i === idx ? { ...d, replacement_part_id: e.target.value } : d)),
                        )
                      }
                    />
                  </div>
                )}
                {row.action !== "remove" && (
                  <>
                    <div className="field">
                      <label>Qty Per Assembly</label>
                      <input
                        className="input mono num"
                        value={row.qty_per}
                        onChange={(e) =>
                          setDrafts((prev) =>
                            prev.map((d, i) => (i === idx ? { ...d, qty_per: e.target.value } : d)),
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
                          setDrafts((prev) =>
                            prev.map((d, i) => (i === idx ? { ...d, unit: e.target.value } : d)),
                          )
                        }
                      >
                        {BOM_REDLINE_UNITS.map((u) => (
                          <option key={u} value={u}>
                            {u}
                          </option>
                        ))}
                      </select>
                    </div>
                  </>
                )}
                <div className="field">
                  <label>Note (optional)</label>
                  <input
                    className="input"
                    placeholder="Engineering note"
                    value={row.note}
                    onChange={(e) =>
                      setDrafts((prev) =>
                        prev.map((d, i) => (i === idx ? { ...d, note: e.target.value } : d)),
                      )
                    }
                  />
                </div>
              </div>
            </div>
          ))}
        </div>
      )}
    </div>
  );

  const inspectHanaEcmOrder = (ecm: NormalizedHanaEcm, order: NormalizedHanaEcmOrder) => {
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
      hanaLineageRef: { entity: "work_order", id: order.aufnr },
      sapLineage: isOfflineBkq
        ? {
            sourceTable: "AENR / AEOI / AFKO / RESB",
            sapKey: `AENR ${ecm.aennr} · DATUV ${ecm.datuv} · AFKO ${order.aufnr}`,
            mandt: "100",
            scalingNote: `Additive +${ecm.addedMm3.toLocaleString()} mm³ (${order.scrapWipQty} past Op 0020 / ${order.cutoverQty} unstarted)`,
            zzExtensions: {
              AENNR: ecm.aennr,
              DATUV: ecm.datuv,
              ZZ_EXPORT_ECCN: "2B201",
              ...(order.alertCode ? { AUDIT_RULE: order.alertCode } : {}),
            },
          }
        : undefined,
      sections: [
        {
          title: "3D Geometry Diff & WIP Disposition",
          items: [
            { label: "Change Master", value: `${ecm.aennr} (${ecm.aenst})`, mono: true },
            { label: showSapCodes ? "Effective Date (DATUV)" : "Effective Date", value: ecm.datuv, mono: true },
            {
              label: "3D Geometry Delta",
              value: `+${ecm.addedMm3.toLocaleString()} mm³ added · ${ecm.removedMm3.toLocaleString()} mm³ removed`,
              mono: true,
              tone: ecm.isAdditive ? "orange" : "green",
            },
            { label: "AFKO Order / Rev", value: `${order.aufnr} · REVLV ${order.revlv}`, mono: true },
            {
              label: "Scrap WIP / Cost",
              value: `${order.scrapWipQty} EA (${order.scrapCost})`,
              mono: true,
              tone: order.scrapWipQty > 0 ? "red" : "green",
            },
            {
              label: "Zero-Cost Cutover",
              value: `${order.cutoverQty} EA (${order.cutoverCost})`,
              mono: true,
              tone: "green",
            },
            { label: "Disposition", value: order.disposition },
          ],
        },
      ],
    });
  };

  const displayedAddedMm3 = compareResult
    ? compareResult.addedMm3
    : isLiveServerConnected
      ? 0
      : offlineBlastRadius.materialAddedMm3;
  const displayedRemovedMm3 = compareResult
    ? compareResult.removedMm3
    : isLiveServerConnected
      ? 0
      : offlineBlastRadius.materialRemovedMm3;
  const displayPartLabel =
    compareResult?.partId || (isLiveServerConnected ? partId || liveItems[0]?.id || "Selected Part" : offlineBlastRadius.partId);
  const displayFromRev = compareResult ? compareResult.fromRev : isLiveServerConnected ? fromRev : offlineBlastRadius.fromRev;
  const displayToRev = compareResult ? compareResult.toRev : isLiveServerConnected ? toRev : offlineBlastRadius.toRev;

  const schematicCompareStage = (
    <>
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
            <rect x="110" y="65" width="420" height="70" rx="6" fill="#3589AF" fillOpacity="0.82" stroke="var(--text-primary)" />
            <rect x="260" y="48" width="120" height="104" rx="4" fill="#FB7C45" fillOpacity="0.85" stroke="var(--text-primary)" />
          </g>

          <g clipPath="url(#rev-e-clip)">
            <rect x="110" y="65" width="420" height="70" rx="6" fill="#007A76" fillOpacity="0.82" stroke="var(--text-primary)" />
            <rect x="264" y="54" width="112" height="92" rx="4" fill="#38BDF8" fillOpacity="0.35" stroke="#007A76" strokeDasharray="4 3" />
          </g>

          <line x1={6.4 * wipePct} y1="10" x2={6.4 * wipePct} y2="190" stroke="#FFB224" strokeWidth="2.5" />

          {/* Keep labels outside clipPath so dragging the wipe slider never slices text in half */}
          <text x="114" y="34" fontSize="11" fontFamily="var(--font-mono)" fill="var(--text-secondary)">
            REV {displayFromRev} (BASELINE)
          </text>
          <text x="526" y="34" textAnchor="end" fontSize="11" fontFamily="var(--font-mono)" fill="var(--accent)">
            REV {displayToRev} (PROPOSED)
          </text>
        </svg>
      </div>
      <div style={{ display: "flex", alignItems: "center", gap: 12, marginTop: 10 }}>
        <span className="mono" style={{ fontSize: "var(--text-xs)" }}>
          Rev {displayFromRev}
        </span>
        <input
          type="range"
          min={10}
          max={90}
          value={wipePct}
          onChange={(e) => setWipePct(Number(e.target.value))}
          style={{ flex: 1, accentColor: "var(--accent)" }}
          aria-label="Revision compare wipe position"
        />
        <span className="mono" style={{ fontSize: "var(--text-xs)" }}>
          Rev {displayToRev}
        </span>
      </div>
    </>
  );

  return (
    <>
      <div className="view-header">
        <div>
          <h1 className="view-title">Engineering Changes</h1>
        </div>
        <div className="view-actions" style={{ flexWrap: "wrap" }}>
          <OpenEscalationsChip
            departments={["engineering", "quality"]}
            defaultFilterDepartment="engineering"
          />
          {subtab === "cnc-eco" ? (
            <>
              {isLiveServerConnected && (
                <>
                  {canViewGovernance && (
                    <>
                      <button
                        type="button"
                        className="btn"
                        data-testid="eco-workflow-builder-btn"
                        onClick={() => setWorkflowModalOpen(true)}
                      >
                        <Settings2 size={13} />
                        <span>ECO Process &amp; CCB Rules</span>
                      </button>
                      <button
                        type="button"
                        className="btn"
                        data-testid="team-members-btn"
                        onClick={() => setTeamModalOpen(true)}
                      >
                        <Users size={13} />
                        <span>Team &amp; CCB Roles</span>
                      </button>
                    </>
                  )}
                  {canEditEng && (
                    <button
                      type="button"
                      className="btn btn-primary"
                      data-testid="new-eco-btn"
                      onClick={() => setCreateOpen(true)}
                    >
                      <Plus size={13} />
                      <span>New ECO</span>
                    </button>
                  )}
                </>
              )}
              {canViewGovernance && (
                <button
                  type="button"
                  className={isLiveServerConnected ? "btn" : "btn btn-primary"}
                  onClick={() => void handleComputeEco()}
                  disabled={running}
                >
                  <Play size={13} />
                  <span>{running ? "Computing…" : "Compute ECO Blast-Radius"}</span>
                </button>
              )}
            </>
          ) : subtab === "hana-ecm" && activeEcm && activeEcm.affectedOrders.length > 0 ? (
            <button
              type="button"
              className="btn btn-primary"
              data-testid="inspect-ecm-5000000412-btn"
              onClick={() => inspectHanaEcmOrder(activeEcm, activeEcm.affectedOrders[0])}
            >
              <Play size={13} />
              <span>Inspect ECM {activeEcm.aennr} Cutover</span>
            </button>
          ) : null}
        </div>
      </div>

      {(isLiveServerConnected || showHanaEcm) && (
        <div className="subtabs" role="tablist" aria-label="Changes and ECO views">
          <button
            type="button"
            role="tab"
            aria-selected={subtab === "cnc-eco"}
            className={`subtab${subtab === "cnc-eco" ? " active" : ""}`}
            onClick={() => setSubtab("cnc-eco")}
            data-testid="eco-tab-queue"
          >
            <GitCompare size={13} />
            <span>
              {isLiveServerConnected
                ? `Engineering Review Queue & ECOs (${persistedEcos.length})`
                : "Subtractive ECO (ECO-2026-09)"}
            </span>
          </button>
          {isLiveServerConnected && (
            <button
              type="button"
              role="tab"
              aria-selected={subtab === "eto"}
              className={`subtab${subtab === "eto" ? " active" : ""}`}
              onClick={() => setSubtab("eto")}
              data-testid="eco-tab-eto"
            >
              <FolderKanban size={13} />
              <span>ETO Projects</span>
            </button>
          )}
          {showHanaEcm && (
            <button
              type="button"
              role="tab"
              aria-selected={subtab === "hana-ecm"}
              className={`subtab${subtab === "hana-ecm" ? " active" : ""}`}
              onClick={() => setSubtab("hana-ecm")}
              data-testid="hana-ecm-tab"
            >
              <Database size={13} />
              <span>
                {isOfflineBkq
                  ? "SAP HANA ECM & WIP Cutover (5000000412)"
                  : `SAP HANA ECM & WIP Cutover${activeEcm ? ` (${activeEcm.aennr})` : ""}`}
              </span>
            </button>
          )}
        </div>
      )}

      {subtab === "eto" && isLiveServerConnected && (
        <EcoEtoProjectsTab
          liveItems={liveItems}
          ecos={persistedEcos}
          onOpenEco={(id) => {
            setSubtab("cnc-eco");
            setDetailEcoId(id);
          }}
        />
      )}

      {subtab === "cnc-eco" && (
        <>
          {/* Screen 1 Hero: JIRA-Style Engineering Review Queue (Live Mode) */}
          {isLiveServerConnected && (
            <div className="card" data-testid="eco-review-queue">
              <div className="card-header" style={{ flexWrap: "wrap", gap: 8 }}>
                <div style={{ display: "flex", alignItems: "center", gap: 8, flexWrap: "wrap" }}>
                  <h2 className="card-title">
                    <Layers size={14} />
                    <span>Engineering Review Queue</span>
                  </h2>
                  <span className="badge badge-teal mono">
                    {ecosQuery.isLoading ? "Loading…" : `${filteredEcos.length} / ${persistedEcos.length} ECOs`}
                  </span>
                  {overdueEcoCount > 0 && (
                    <button
                      type="button"
                      className={`badge ${overdueOnlyFilter ? "badge-red" : "badge-orange"}`}
                      style={{ cursor: "pointer", border: "none" }}
                      onClick={() => setOverdueOnlyFilter((v) => !v)}
                      data-testid="eco-filter-overdue"
                    >
                      <Clock size={11} />
                      <span>{overdueEcoCount} Overdue SLA</span>
                    </button>
                  )}
                </div>
                <div style={{ display: "flex", gap: 8, flexWrap: "wrap", alignItems: "center" }}>
                  <select
                    className="select"
                    style={{ width: 170, fontSize: "var(--text-xs)" }}
                    value={assigneeFilter}
                    onChange={(e) => setAssigneeFilter(e.target.value)}
                    aria-label="Filter ECOs by assignee"
                    data-testid="eco-filter-assignee"
                  >
                    <option value="all">All Assignees</option>
                    <option value="__unassigned__">Unassigned</option>
                    {assigneeOptions.map((name) => (
                      <option key={name} value={name}>
                        {name}
                      </option>
                    ))}
                  </select>
                </div>
              </div>

              {/* Filter Pills: Lane & Status */}
              <div
                className="card-body"
                style={{
                  borderBottom: "1px solid var(--border-hairline)",
                  display: "flex",
                  flexDirection: "column",
                  gap: 8,
                  paddingTop: 10,
                  paddingBottom: 10,
                }}
              >
                <div style={{ display: "flex", alignItems: "center", gap: 6, flexWrap: "wrap" }}>
                  <span style={{ fontSize: "var(--text-xs)", fontWeight: 650, color: "var(--text-muted)", minWidth: 46 }}>
                    LANE
                  </span>
                  {(
                    [
                      { id: "all", label: "All Lanes" },
                      { id: "standard_ccb", label: "Standard CCB" },
                      { id: "special_order_fast_track", label: "Special-Order Fast-Track" },
                      { id: "quality_capa_fix", label: "Quality / CAPA" },
                    ] as const
                  ).map((opt) => (
                    <button
                      key={opt.id}
                      type="button"
                      className={`btn ${laneFilter === opt.id ? "btn-primary" : ""}`}
                      style={{ padding: "3px 9px", fontSize: "var(--text-xs)" }}
                      onClick={() => setLaneFilter(opt.id)}
                      data-testid={`eco-filter-lane-${opt.id}`}
                    >
                      {opt.label}
                    </button>
                  ))}
                </div>
                <div style={{ display: "flex", alignItems: "center", gap: 6, flexWrap: "wrap" }}>
                  <span style={{ fontSize: "var(--text-xs)", fontWeight: 650, color: "var(--text-muted)", minWidth: 46 }}>
                    STATUS
                  </span>
                  {(
                    [
                      { id: "all", label: "All" },
                      { id: "draft", label: "Draft" },
                      { id: "in_review", label: "In Review" },
                      { id: "changes_requested", label: "Changes Requested" },
                      { id: "approved", label: "Approved" },
                      { id: "implemented", label: "Implemented" },
                      { id: "rejected", label: "Rejected" },
                    ] as const
                  ).map((opt) => (
                    <button
                      key={opt.id}
                      type="button"
                      className={`btn ${statusFilter === opt.id ? "btn-primary" : ""}`}
                      style={{ padding: "3px 9px", fontSize: "var(--text-xs)" }}
                      onClick={() => setStatusFilter(opt.id)}
                      data-testid={`eco-filter-status-${opt.id}`}
                    >
                      {opt.label}
                    </button>
                  ))}
                </div>
              </div>

              <div data-testid="persisted-ecos-card">
                {filteredEcos.length === 0 ? (
                  <div className="card-body" style={{ fontSize: "var(--text-sm)", color: "var(--text-secondary)" }}>
                    {persistedEcos.length === 0
                      ? "No Engineering Change Orders in this workspace yet. Click New ECO to create a change order with CCB sign-offs, BOM/routing redlines, and shop-floor release controls."
                      : "No Engineering Change Orders match the active queue filters."}
                  </div>
                ) : (
                  <div className="table-wrap">
                    <table className="data-table">
                      <thead>
                        <tr>
                          <th>ECO ID &amp; Lane</th>
                          <th>Part &amp; Rev</th>
                          <th>Title &amp; Redlines</th>
                          <th>Assignee / Due</th>
                          <th>Status</th>
                          <th className="align-right">Lifecycle Actions</th>
                        </tr>
                      </thead>
                      <tbody>
                        {filteredEcos.map((eco) => {
                          const statusLower = String(eco.status ?? "draft").toLowerCase();
                          const isBusy = busyEcoId === eco.eco_id;
                          const sla = getEcoSlaStatus(eco);
                          const overdue = sla.overdue;
                          const isWorkflowGoverned =
                            Boolean(eco.workflow_id) ||
                            Boolean(eco.lane && eco.lane.trim().length > 0) ||
                            liveWorkflows.some(
                              (w) =>
                                normalizeLaneKey(w.lane) === normalizeLaneKey(eco.lane) ||
                                w.is_default,
                            ) ||
                            statusLower === "in_review";
                          return (
                            <tr
                              key={eco.eco_id}
                              data-testid={`eco-row-${eco.eco_id}`}
                              style={{ cursor: "pointer" }}
                              onClick={() => {
                                setDetailEcoId(eco.eco_id);
                                inspect({
                                  id: eco.eco_id,
                                  kind: "Engineering Change Order",
                                  area: "engineering",
                                  title: eco.title,
                                  status: {
                                    label: formatEcoStatus(eco.status),
                                    tone:
                                      statusLower === "implemented"
                                        ? "green"
                                        : statusLower === "approved"
                                          ? "teal"
                                          : statusLower === "rejected"
                                            ? "red"
                                            : statusLower === "changes_requested"
                                              ? "orange"
                                              : statusLower === "in_review"
                                                ? "blue"
                                                : "amber",
                                  },
                                  deepLink: `bomcad://${activeTenant}/engineering/eco/${eco.eco_id}`,
                                  sections: [
                                    {
                                      title: "Change Record",
                                      items: [
                                        { label: "Part ID", value: eco.part_id, mono: true },
                                        { label: "Revision", value: `${eco.from_rev} → ${eco.to_rev}`, mono: true },
                                        { label: "Lane", value: formatLaneLabel(eco.lane) },
                                        { label: "Process", value: formatProcessKind(eco.process_kind) },
                                        ...(eco.sales_order_id ? [{ label: "Sales Order", value: eco.sales_order_id, mono: true }] : []),
                                        ...(eco.customer_id ? [{ label: "Customer", value: eco.customer_id, mono: true }] : []),
                                        ...(eco.assignee ? [{ label: "Assignee", value: eco.assignee }] : []),
                                        ...(sla.workflowVersion ? [{ label: "Workflow Version", value: `v${sla.workflowVersion}`, mono: true }] : []),
                                        ...(sla.activeStageName ? [{ label: "Active Stage", value: sla.activeStageName }] : []),
                                        ...(sla.slaDueAt ? [{ label: "SLA Due", value: sla.slaDueAt.slice(0, 16).replace("T", " "), mono: true }] : []),
                                        ...(sla.escalationRole ? [{ label: "Escalation Role", value: formatEnumLabel(sla.escalationRole) }] : []),
                                        ...(eco.due_date ? [{ label: "Due Date (SLA)", value: eco.due_date, mono: true }] : []),
                                        ...(sla.slaHours ? [{ label: "Workflow SLA", value: `${sla.slaHours}h (${overdue ? "Overdue" : "Within SLA"})`, mono: true }] : []),
                                        ...(eco.effective_date ? [{ label: showSapCodes ? "Effective Date (DATUV)" : "Effective Date", value: eco.effective_date, mono: true }] : []),
                                        ...(eco.external_issue_key ? [{ label: "JIRA Key", value: eco.external_issue_key, mono: true }] : []),
                                        ...(eco.reason ? [{ label: "Reason", value: eco.reason }] : []),
                                      ],
                                    },
                                    ...(eco.bom_changes && eco.bom_changes.length > 0
                                      ? [
                                          {
                                            title: `BOM Redlines (${eco.bom_changes.length})`,
                                            items: eco.bom_changes.map((ch, idx) => {
                                              const badge = formatBomChangeBadge(ch);
                                              return {
                                                label: `Redline #${idx + 1}`,
                                                value: `${badge.label}${ch.note ? ` · ${ch.note}` : ""}`,
                                                mono: true,
                                              };
                                            }),
                                          },
                                        ]
                                      : []),
                                    ...(eco.routing_changes && eco.routing_changes.length > 0
                                      ? [
                                          {
                                            title: `Routing Changes (${eco.routing_changes.length})`,
                                            items: eco.routing_changes.map((rc, idx) => {
                                              const badge = formatRoutingChangeBadge(rc);
                                              return {
                                                label: `Op #${idx + 1}`,
                                                value: badge.label,
                                                mono: true,
                                              };
                                            }),
                                          },
                                        ]
                                      : []),
                                  ],
                                });
                              }}
                            >
                              <td>
                                <div className="mono" style={{ fontWeight: 700 }}>{eco.eco_id}</div>
                                <div style={{ display: "flex", gap: 4, flexWrap: "wrap", marginTop: 3 }}>
                                  <span className="badge badge-neutral" style={{ fontSize: 10 }}>
                                    {formatLaneLabel(eco.lane)}
                                    {sla.workflowVersion ? ` v${sla.workflowVersion}` : ""}
                                  </span>
                                  {sla.activeStageName && (
                                    <span
                                      className="badge badge-blue"
                                      style={{ fontSize: 10 }}
                                      data-testid={`eco-active-stage-${eco.eco_id}`}
                                    >
                                      {sla.activeStageName}
                                    </span>
                                  )}
                                  {eco.sales_order_id && (
                                    <button
                                      type="button"
                                      className="badge badge-blue mono"
                                      style={{ fontSize: 10, cursor: "pointer", border: "none" }}
                                      title={`Open Sales Order ${eco.sales_order_id}`}
                                      data-testid={`eco-sales-order-badge-${eco.eco_id}`}
                                      onClick={(e) => {
                                        e.stopPropagation();
                                        emitNavHints({
                                          "bomcad.sales.tab": "orders",
                                          "bomcad.sales.focusOrderId": eco.sales_order_id!,
                                        });
                                        navigate("ops.sales");
                                      }}
                                    >
                                      SO {eco.sales_order_id} ↗
                                    </button>
                                  )}
                                  {eco.customer_id && (
                                    <button
                                      type="button"
                                      className="badge badge-neutral mono"
                                      style={{ fontSize: 10, cursor: "pointer", border: "none" }}
                                      title={`Open Customer 360 for ${eco.customer_id}`}
                                      data-testid={`eco-customer-badge-${eco.eco_id}`}
                                      onClick={(e) => {
                                        e.stopPropagation();
                                        emitNavHints({
                                          "bomcad.sales.tab": "customer360",
                                          "bomcad.sales.focusCustomerId": eco.customer_id!,
                                        });
                                        navigate("ops.sales");
                                      }}
                                    >
                                      {eco.customer_id} ↗
                                    </button>
                                  )}
                                  {eco.external_issue_key && (
                                    <span className="badge badge-teal mono" style={{ fontSize: 10 }}>
                                      {eco.external_issue_key}
                                    </span>
                                  )}
                                  {(eco.source_ncr_id || eco.source_capa_id) && (
                                    <span className="badge badge-orange mono" style={{ fontSize: 10 }}>
                                      {eco.source_capa_id || eco.source_ncr_id}
                                    </span>
                                  )}
                                </div>
                              </td>
                              <td className="mono">
                                <div>
                                  {eco.part_id} · Rev {eco.from_rev} → {eco.to_rev}
                                </div>
                                {eco.effective_date && (
                                  <div style={{ fontSize: "var(--text-xs)", color: "var(--text-muted)" }}>
                                    {showSapCodes ? `DATUV ${eco.effective_date}` : `Effective ${eco.effective_date}`}
                                  </div>
                                )}
                              </td>
                              <td>
                                <div style={{ fontWeight: 600 }}>{eco.title}</div>
                                <div style={{ fontSize: "var(--text-xs)", color: "var(--text-secondary)" }}>
                                  {formatProcessKind(eco.process_kind)}
                                  {eco.affected_op_seq ? ` · Op ${eco.affected_op_seq}` : ""}
                                </div>
                                {((eco.bom_changes && eco.bom_changes.length > 0) ||
                                  (eco.routing_changes && eco.routing_changes.length > 0)) && (
                                  <div
                                    style={{ display: "flex", gap: 4, flexWrap: "wrap", marginTop: 4 }}
                                    data-testid={`eco-bom-badges-${eco.eco_id}`}
                                  >
                                    {(eco.bom_changes ?? []).map((ch, idx) => {
                                      const badge = formatBomChangeBadge(ch);
                                      return (
                                        <span key={`${eco.eco_id}-bc-${idx}`} className={`badge ${badge.badgeClass} mono`}>
                                          {badge.label}
                                        </span>
                                      );
                                    })}
                                    {(eco.routing_changes ?? []).map((rc, idx) => {
                                      const badge = formatRoutingChangeBadge(rc);
                                      return (
                                        <span key={`${eco.eco_id}-rc-${idx}`} className={`badge ${badge.badgeClass} mono`}>
                                          {badge.label}
                                        </span>
                                      );
                                    })}
                                  </div>
                                )}
                              </td>
                              <td>
                                <div style={{ fontSize: "var(--text-xs)", fontWeight: 600 }}>
                                  {eco.assignee || "Unassigned"}
                                </div>
                                <div style={{ display: "flex", gap: 4, flexWrap: "wrap", marginTop: 3, alignItems: "center" }}>
                                  {sla.hasSla && statusLower !== "draft" && (
                                    <span
                                      className={`badge ${overdue ? "badge-red" : "badge-green"} mono`}
                                      style={{ fontSize: 10 }}
                                      data-testid={
                                        overdue
                                          ? `eco-overdue-badge-${eco.eco_id}`
                                          : `eco-sla-badge-${eco.eco_id}`
                                      }
                                    >
                                      {overdue
                                        ? `Overdue SLA${sla.slaHours ? ` (${sla.slaHours}h)` : ""}`
                                        : `Within SLA${sla.slaHours ? ` (${sla.slaHours}h)` : ""}`}
                                    </span>
                                  )}
                                  {sla.slaDueAt ? (
                                    <span className="mono nowrap" style={{ fontSize: "var(--text-xs)", color: "var(--text-muted)" }}>
                                      SLA {sla.slaDueAt.slice(0, 16).replace("T", " ")}
                                    </span>
                                  ) : eco.due_date ? (
                                    <span className="mono nowrap" style={{ fontSize: "var(--text-xs)", color: "var(--text-muted)" }}>
                                      Due {eco.due_date}
                                    </span>
                                  ) : null}
                                  {sla.escalationRole && (
                                    <span
                                      className="badge badge-orange"
                                      style={{ fontSize: 10 }}
                                      data-testid={`eco-escalation-badge-${eco.eco_id}`}
                                    >
                                      Esc: {formatEnumLabel(sla.escalationRole)}
                                    </span>
                                  )}
                                </div>
                              </td>
                              <td className="nowrap">
                                <span className={`status-signal ${ecoStatusSignalClass(eco.status)}`}>
                                  <span className="dot" />
                                  <span>{formatEcoStatus(eco.status)}</span>
                                </span>
                              </td>
                              <td className="align-right nowrap" onClick={(e) => e.stopPropagation()}>
                                {(() => {
                                  const canImplement = canApproveEco && statusLower === "approved";
                                  const canDirectApprove =
                                    canApproveEco && !isWorkflowGoverned && statusLower === "draft";
                                  return (
                                    <RowActionMenu
                                      menuLabel={`Actions for ${eco.eco_id}`}
                                      primary={{
                                        label:
                                          statusLower === "draft"
                                            ? "Open Draft"
                                            : isWorkflowGoverned &&
                                                (statusLower === "in_review" ||
                                                  statusLower === "changes_requested")
                                              ? "Review & Sign Off"
                                              : "Review",
                                        testId: `eco-open-detail-btn-${eco.eco_id}`,
                                        onClick: () => setDetailEcoId(eco.eco_id),
                                      }}
                                      overflow={[
                                        ...(canImplement
                                          ? [
                                              {
                                                label: isBusy ? "Running…" : "Implement ECO",
                                                disabled: isBusy,
                                                testId: `eco-implement-btn-${eco.eco_id}`,
                                                onClick: () => openImplementModal(eco),
                                              },
                                            ]
                                          : []),
                                        {
                                          label: "Download ECO Packet PDF",
                                          disabled: isBusy,
                                          testId: `eco-download-pdf-btn-${eco.eco_id}`,
                                          onClick: () => void handleDownloadEcoPacketPdf(eco.eco_id),
                                        },
                                        ...(canLinkSalesOrder
                                          ? [
                                              {
                                                label: "Link Sales Order",
                                                disabled: isBusy,
                                                testId: `eco-link-so-btn-${eco.eco_id}`,
                                                onClick: () => {
                                                  setLinkSoModalEco(eco);
                                                  setLinkSoId(eco.sales_order_id ?? "");
                                                  setLinkSoReason("");
                                                  setLinkSoNotified(false);
                                                },
                                              },
                                            ]
                                          : []),
                                        ...(canDirectApprove
                                          ? [
                                              {
                                                label: "Approve ECO",
                                                disabled: isBusy,
                                                testId: `eco-approve-btn-${eco.eco_id}`,
                                                onClick: () => void handleApproveEco(eco.eco_id),
                                              },
                                            ]
                                          : []),
                                      ]}
                                    />
                                  );
                                })()}
                              </td>
                            </tr>
                          );
                        })}
                      </tbody>
                    </table>
                  </div>
                )}
              </div>
            </div>
          )}

          {/* ECO Implementation Result Banner + Push BOM Redlines to Open Work Orders */}
          {isLiveServerConnected && implementResult && (
            <div className="card" data-testid="eco-implement-result-card">
              <div className="card-header" style={{ flexWrap: "wrap", gap: 8 }}>
                <h2 className="card-title">
                  <ShieldAlert size={14} style={{ color: "var(--status-orange)" }} />
                  <span>ECO Implemented · {implementResult.eco.eco_id}</span>
                </h2>
                {implementResult.updated_item_rev && (
                  <span className="badge badge-green mono">
                    Item Rev Bumped → {implementResult.updated_item_rev}
                  </span>
                )}
              </div>
              <div className="card-body" style={{ display: "flex", flexDirection: "column", gap: 12 }}>
                <div style={{ display: "grid", gridTemplateColumns: "repeat(auto-fit, minmax(220px, 1fr))", gap: 10 }}>
                  <div>
                    <div style={{ fontSize: "var(--text-xs)", color: "var(--text-muted)", fontWeight: 650 }}>
                      HELD WORK ORDERS ({implementResult.held_work_orders.length})
                    </div>
                    <div className="mono" style={{ fontSize: "var(--text-sm)", marginTop: 4 }}>
                      {implementResult.held_work_orders.length > 0
                        ? implementResult.held_work_orders.join(", ")
                        : "None placed on hold"}
                    </div>
                  </div>
                  <div>
                    <div style={{ fontSize: "var(--text-xs)", color: "var(--text-muted)", fontWeight: 650 }}>
                      STALE NC PROGRAMS FLAGGED ({implementResult.stale_nc_programs.length})
                    </div>
                    <div className="mono" style={{ fontSize: "var(--text-sm)", marginTop: 4 }}>
                      {implementResult.stale_nc_programs.length > 0
                        ? implementResult.stale_nc_programs.join(", ")
                        : "None flagged"}
                    </div>
                  </div>
                </div>

                {Array.isArray(implementResult.wip_cutover_warnings) &&
                  implementResult.wip_cutover_warnings.length > 0 && (
                    <div
                      className="banner banner-warn"
                      data-testid="eco-wip-cutover-warnings"
                      style={{ flexDirection: "column", alignItems: "flex-start", gap: 4 }}
                    >
                      <div style={{ display: "flex", alignItems: "center", gap: 6, fontWeight: 650 }}>
                        <AlertTriangle size={14} style={{ color: "var(--status-orange)", flexShrink: 0 }} />
                        <span>
                          WIP Cutover Warnings ({implementResult.wip_cutover_warnings.length})
                        </span>
                      </div>
                      {implementResult.wip_cutover_warnings.map((w, idx) => (
                        <div key={idx} style={{ fontSize: "var(--text-xs)" }}>
                          {formatWipCutoverWarning(w)}
                        </div>
                      ))}
                    </div>
                  )}

                {((implementResult.released_file_ids && implementResult.released_file_ids.length > 0) ||
                  (implementResult.obsoleted_file_ids && implementResult.obsoleted_file_ids.length > 0) ||
                  (implementResult.obsolete_po_alerts && implementResult.obsolete_po_alerts.length > 0)) && (
                  <div style={{ display: "flex", flexWrap: "wrap", gap: 6 }}>
                    {implementResult.released_file_ids && implementResult.released_file_ids.length > 0 && (
                      <span className="badge badge-green mono">
                        Released files: {implementResult.released_file_ids.length}
                      </span>
                    )}
                    {implementResult.obsoleted_file_ids && implementResult.obsoleted_file_ids.length > 0 && (
                      <span className="badge badge-neutral mono">
                        Obsoleted files: {implementResult.obsoleted_file_ids.length}
                      </span>
                    )}
                    {implementResult.obsolete_po_alerts && implementResult.obsolete_po_alerts.length > 0 && (
                      <span className="badge badge-orange mono">
                        Obsolete PO alerts: {implementResult.obsolete_po_alerts.length}
                      </span>
                    )}
                  </div>
                )}

                {postImplPushWarnings.length > 0 && (
                  <div
                    className="banner banner-warn"
                    data-testid="eco-post-impl-push-warnings"
                    style={{ flexDirection: "column", alignItems: "flex-start", gap: 4 }}
                  >
                    <strong>Work Order Push Warnings ({postImplPushWarnings.length})</strong>
                    {postImplPushWarnings.map((w, idx) => (
                      <div key={idx} style={{ fontSize: "var(--text-xs)" }}>
                        {formatWipCutoverWarning(w)}
                      </div>
                    ))}
                  </div>
                )}

                {(postImplDirectWos.length > 0 || postImplParentAssemblyWos.length > 0) && canPushWo && (() => {
                  const directIdSet = new Set(postImplDirectWos.map((wo) => wo.id));
                  const selectedDirectIds = pushWoIdsSelected.filter((id) => directIdSet.has(id));
                  return (
                    <div
                      style={{
                        borderTop: "1px solid var(--border-hairline)",
                        paddingTop: 10,
                        display: "flex",
                        flexDirection: "column",
                        gap: 8,
                      }}
                      data-testid="eco-post-impl-push-wos"
                    >
                      <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", flexWrap: "wrap", gap: 8 }}>
                        <strong style={{ fontSize: "var(--text-sm)" }}>
                          Push BOM Redlines to Open Work Orders ({postImplDirectWos.length})
                        </strong>
                        <button
                          type="button"
                          className="btn btn-primary"
                          disabled={pushingPostImplWos || postImplDirectWos.length === 0 || selectedDirectIds.length === 0}
                          title={
                            postImplDirectWos.length === 0
                              ? "Only parent assembly work orders are open; BOM redlines push to direct-build work orders only"
                              : "Push approved BOM redlines to selected direct-build work orders"
                          }
                          onClick={() => void handlePushPostImplWorkOrders()}
                          data-testid="eco-post-impl-push-wos-btn"
                        >
                          <Play size={12} />
                          <span>
                            {pushingPostImplWos
                              ? "Pushing…"
                              : postImplDirectWos.length === 0
                                ? "No Direct-Build WOs to Push"
                                : `Push BOM Redlines to ${selectedDirectIds.length} Work Order(s)`}
                          </span>
                        </button>
                      </div>
                      {postImplDirectWos.length > 0 ? (
                        <div
                          style={{ display: "flex", flexWrap: "wrap", gap: 8 }}
                          data-testid="eco-post-impl-direct-wos"
                        >
                          {postImplDirectWos.map((wo) => (
                            <label
                              key={wo.id}
                              style={{
                                display: "inline-flex",
                                alignItems: "center",
                                gap: 6,
                                padding: "4px 8px",
                                borderRadius: "var(--radius-sm)",
                                border: "1px solid var(--border-hairline)",
                                fontSize: "var(--text-xs)",
                                cursor: "pointer",
                              }}
                            >
                              <input
                                type="checkbox"
                                checked={pushWoIdsSelected.includes(wo.id)}
                                onChange={(e) =>
                                  setPushWoIdsSelected((prev) =>
                                    e.target.checked
                                      ? [...prev, wo.id]
                                      : prev.filter((id) => id !== wo.id),
                                  )
                                }
                              />
                              <span className="mono" style={{ fontWeight: 650 }}>{wo.id}</span>
                              <span>({formatStatusLabel(wo.status || "open")})</span>
                            </label>
                          ))}
                        </div>
                      ) : (
                        <div style={{ fontSize: "var(--text-xs)", color: "var(--text-secondary)" }}>
                          No open direct-build work orders for <span className="mono">{implementResult.eco.part_id}</span>.
                        </div>
                      )}
                      {postImplParentAssemblyWos.length > 0 && (
                        <div
                          style={{
                            border: "1px solid var(--border-hairline)",
                            borderRadius: "var(--radius-sm)",
                            padding: "8px 10px",
                            background: "var(--bg-panel)",
                            display: "flex",
                            flexDirection: "column",
                            gap: 6,
                          }}
                          data-testid="eco-post-impl-parent-wos"
                        >
                          <div style={{ fontSize: "var(--text-xs)", fontWeight: 650, color: "var(--text-muted)" }}>
                            Impacted Parent Assembly WOs ({postImplParentAssemblyWos.length})
                          </div>
                          <div style={{ fontSize: "var(--text-xs)", color: "var(--text-secondary)" }}>
                            Informational only — these open work orders consume{" "}
                            <span className="mono">{implementResult.eco.part_id}</span> as a component and do not receive direct BOM redline pushes.
                          </div>
                          <div style={{ display: "flex", flexWrap: "wrap", gap: 6 }}>
                            {postImplParentAssemblyWos.map((wo) => (
                              <span
                                key={wo.id}
                                className="badge badge-neutral mono"
                                style={{ fontWeight: 500 }}
                              >
                                {wo.id} · {wo.item_id} ({formatStatusLabel(wo.status || "open")})
                              </span>
                            ))}
                          </div>
                        </div>
                      )}
                    </div>
                  );
                })()}
              </div>
            </div>
          )}

          {/* Offline Preview Revision Compare (live ECOs compare CAD & 2D drawings inside EcoDetailDrawer) */}
          {!isLiveServerConnected && (
            <div className="card">
              <div className="card-header">
                <h2 className="card-title">
                  <GitCompare size={14} />
                  <span>
                    3D Revision Compare · {displayPartLabel} Rev {displayFromRev} vs Rev {displayToRev}
                  </span>
                </h2>
                <div style={{ display: "flex", gap: 8, alignItems: "center", flexWrap: "wrap" }}>
                  <span className="badge badge-blue">Added: {displayedAddedMm3.toFixed(1)} mm³</span>
                  <span className="badge badge-orange">Removed: {displayedRemovedMm3.toFixed(1)} mm³</span>
                </div>
              </div>
              <div className="card-body">{schematicCompareStage}</div>
            </div>
          )}

          {/* Live Rendered Compare-ECO Blast Radius Result */}
          {isLiveServerConnected && compareResult ? (
            <div data-testid="live-eco-blast-radius-result" style={{ display: "flex", flexDirection: "column", gap: "var(--gap-sm)" }}>
              <div className="kpi-grid">
                <div className="kpi-card">
                  <span className="kpi-label">Transition Cost</span>
                  <span className="kpi-value">{compareResult.totalTransitionCost}</span>
                  <span className="kpi-sub">
                    Scrap {compareResult.scrapWriteoff} · Rework {compareResult.reworkCost}
                  </span>
                </div>
                <div className="kpi-card">
                  <span className="kpi-label">Financial Exposure</span>
                  <span className="kpi-value">{compareResult.totalFinancialExposure}</span>
                  <span className="kpi-sub">
                    Open PO exposure {compareResult.poExposure} ({compareResult.affectedPoCount} POs)
                  </span>
                </div>
                <div className="kpi-card">
                  <span className="kpi-label">Affected ERP Records</span>
                  <span className="kpi-value">
                    {compareResult.affectedWorkOrders.length} WOs · {compareResult.affectedStockCount} Stock
                  </span>
                  <span className="kpi-sub">
                    Process: {formatProcessKind(compareResult.processKind)} · {compareResult.compareMs.toFixed(1)} ms
                  </span>
                </div>
                {compareResult.changeOrderDelta && (
                  <div className="kpi-card">
                    <span className="kpi-label">Customer Change Order Delta</span>
                    <span className="kpi-value" style={{ color: "var(--accent)" }}>
                      {compareResult.changeOrderDelta.totalQuoteDelta}
                    </span>
                    <span className="kpi-sub">
                      Scrap {compareResult.changeOrderDelta.scrappedWipQty} · Cutover{" "}
                      {compareResult.changeOrderDelta.cutoverQty} · Setup{" "}
                      {compareResult.changeOrderDelta.reprogrammingFee}
                    </span>
                  </div>
                )}
              </div>

              <div className="banner banner-ok">
                <span>
                  <strong className="mono">{compareResult.ecoId}:</strong> {compareResult.compareSummaryWords}
                  {compareResult.changeOrderDelta?.summary ? ` — ${compareResult.changeOrderDelta.summary}` : ""}
                </span>
              </div>

              {compareResult.affectedWorkOrders.length > 0 && (
                <div className="card">
                  <div className="card-header">
                    <h2 className="card-title">
                      <Layers size={14} />
                      <span>Affected Work Orders & Op Rework / Scrap Splits</span>
                    </h2>
                    <span className="badge badge-teal mono">{compareResult.affectedWorkOrders.length} orders</span>
                  </div>
                  <div className="table-wrap">
                    <table className="data-table">
                      <thead>
                        <tr>
                          <th>Work Order</th>
                          <th>Plant</th>
                          <th>Disposition</th>
                          <th>WIP Op Split</th>
                          <th className="align-right">Scrap / Rework</th>
                          <th>Rationale</th>
                        </tr>
                      </thead>
                      <tbody>
                        {compareResult.affectedWorkOrders.map((wo) => (
                          <tr key={wo.workOrderId}>
                            <td className="mono" style={{ fontWeight: 700 }}>{wo.workOrderId}</td>
                            <td className="mono">{wo.plant}</td>
                            <td>
                              <span
                                className={`badge ${
                                  wo.disposition.includes("scrap")
                                    ? "badge-red"
                                    : wo.disposition.includes("rework")
                                      ? "badge-orange"
                                      : "badge-green"
                                }`}
                              >
                                {formatDisposition(wo.disposition)}
                              </span>
                            </td>
                            <td className="mono" style={{ fontSize: "var(--text-xs)" }}>
                              {wo.qtyPastOp !== undefined
                                ? `Op ${wo.affectedOpSeq ?? "—"}: ${wo.qtyPastOp} past / ${wo.qtyUnstarted ?? "0"} unstarted`
                                : "Full order"}
                            </td>
                            <td className="align-right mono num">
                              {wo.scrapWriteoff} / {wo.reworkCost}
                            </td>
                            <td style={{ fontSize: "var(--text-xs)", color: "var(--text-secondary)" }}>
                              {wo.rationale}
                            </td>
                          </tr>
                        ))}
                      </tbody>
                    </table>
                  </div>
                </div>
              )}
            </div>
          ) : !isLiveServerConnected ? (
            <>
              <div className="kpi-grid">
                <div className="kpi-card">
                  <span className="kpi-label">Disposition</span>
                  <span className="kpi-value" style={{ color: "var(--status-green)" }}>Reworkable</span>
                  <span className="kpi-sub">Subtractive cut only</span>
                </div>
                <div className="kpi-card">
                  <span className="kpi-label">WIP Units Salvaged</span>
                  <span className="kpi-value">{offlineBlastRadius.reworkableWipQty} EA</span>
                  <span className="kpi-sub">0 units scrapped</span>
                </div>
                <div className="kpi-card">
                  <span className="kpi-label">Rework Estimate</span>
                  <span className="kpi-value">{formatMoney(offlineBlastRadius.reworkCostEst)}</span>
                  <span className="kpi-sub">1 open PO flagged</span>
                </div>
              </div>

              <div className="banner banner-ok">{offlineBlastRadius.disposition}</div>
            </>
          ) : null}
        </>
      )}

      {/* SAP HANA ECM Tab */}
      {subtab === "hana-ecm" && showHanaEcm && (
        <div data-testid="hana-ecm-panel" style={{ display: "flex", flexDirection: "column", gap: "var(--gap-md)" }}>
          {isLiveServerConnected && liveHanaEcms.length > 1 && (
            <div className="card">
              <div className="card-body" style={{ display: "flex", alignItems: "center", gap: 10, flexWrap: "wrap" }}>
                <span style={{ fontSize: "var(--text-xs)", fontWeight: 650, color: "var(--text-muted)" }}>
                  SAP CHANGE MASTER (AENR):
                </span>
                {liveHanaEcms.map((item, idx) => (
                  <button
                    key={`${item.aennr}-${idx}`}
                    type="button"
                    className={`btn ${selectedHanaIdx === idx ? "btn-primary" : ""}`}
                    onClick={() => setSelectedHanaIdx(idx)}
                  >
                    <span className="mono">
                      {item.aennr} · {item.material} ({item.fromRev}→{item.toRev})
                    </span>
                  </button>
                ))}
              </div>
            </div>
          )}

          {!activeEcm ? (
            <div className="card">
              <div className="card-body" style={{ fontSize: "var(--text-sm)", color: "var(--text-secondary)" }}>
                {hanaPlmQuery.isLoading
                  ? "Loading SAP HANA ECM change masters (AENR / AEOI / AFKO)…"
                  : `No SAP AENR Engineering Change Masters returned for ${activeTenant}.`}
              </div>
            </div>
          ) : (
            <>
              {/* 3D Compare Wipe Stage */}
              <div className="card">
                <div className="card-header">
                  <h2 className="card-title">
                    <GitCompare size={14} />
                    <span>
                      ECM {activeEcm.aennr} · {activeEcm.material} (REVLV {activeEcm.fromRev} → {activeEcm.toRev}) · DATUV {activeEcm.datuv}
                    </span>
                  </h2>
                  <div style={{ display: "flex", gap: 6, flexWrap: "wrap" }}>
                    <span className="badge badge-blue mono">
                      Added: +{activeEcm.addedMm3.toLocaleString()} mm³
                    </span>
                    <span className="badge badge-neutral mono">
                      Removed: {activeEcm.removedMm3.toLocaleString()} mm³
                    </span>
                    <span className="badge badge-teal mono">
                      AENST {activeEcm.aenst} · {activeEcm.rlkey}
                    </span>
                  </div>
                </div>
                <div className="card-body">
                  <div className="studio-stage" style={{ minHeight: 215, justifyContent: "center", alignItems: "center" }}>
                    <svg viewBox="0 0 640 200" style={{ width: "100%", height: 200 }}>
                      <defs>
                        <clipPath id="hana-rev-from-clip">
                          <rect x="0" y="0" width={6.4 * hanaWipePct} height="200" />
                        </clipPath>
                        <clipPath id="hana-rev-to-clip">
                          <rect x={6.4 * hanaWipePct} y="0" width={640 - 6.4 * hanaWipePct} height="200" />
                        </clipPath>
                      </defs>

                      <g clipPath="url(#hana-rev-from-clip)">
                        <rect x="130" y="64" width="380" height="84" rx="8" fill="#3589AF" fillOpacity="0.82" stroke="var(--text-primary)" />
                        <rect x="240" y="48" width="160" height="16" rx="3" fill="#4B5A66" fillOpacity="0.8" />
                      </g>

                      <g clipPath="url(#hana-rev-to-clip)">
                        <rect x="130" y="64" width="380" height="84" rx="8" fill="#007A76" fillOpacity="0.85" stroke="var(--text-primary)" />
                        <rect x="222" y="36" width="196" height="28" rx="4" fill="#38BDF8" fillOpacity="0.85" stroke="#0C6A94" strokeWidth="1.6" />
                      </g>

                      <line x1={6.4 * hanaWipePct} y1="10" x2={6.4 * hanaWipePct} y2="190" stroke="#FFB224" strokeWidth="2.5" />

                      {/* Keep labels outside clipPath so dragging the wipe slider never slices text */}
                      <text x="130" y="28" fontSize="11" fontFamily="var(--font-mono)" fill="var(--text-secondary)">
                        REV {activeEcm.fromRev} (BASELINE)
                      </text>
                      <text x="510" y="28" textAnchor="end" fontSize="11" fontFamily="var(--font-mono)" fill="var(--accent)">
                        REV {activeEcm.toRev} (+{activeEcm.addedMm3.toLocaleString()} mm³)
                      </text>
                    </svg>
                  </div>
                  <div style={{ display: "flex", alignItems: "center", gap: 12, marginTop: 10 }}>
                    <span className="mono" style={{ fontSize: "var(--text-xs)" }}>Rev {activeEcm.fromRev}</span>
                    <input
                      type="range"
                      min={10}
                      max={90}
                      value={hanaWipePct}
                      onChange={(e) => setHanaWipePct(Number(e.target.value))}
                      style={{ flex: 1, accentColor: "var(--accent)" }}
                      aria-label="HANA ECM revision wipe position"
                    />
                    <span className="mono" style={{ fontSize: "var(--text-xs)" }}>
                      Rev {activeEcm.toRev} (DATUV {activeEcm.datuv})
                    </span>
                  </div>
                </div>
              </div>

              {/* Dynamic WIP Split KPIs */}
              <div className="kpi-grid">
                <div
                  className="kpi-card"
                  onClick={() =>
                    activeEcm.affectedOrders[0] &&
                    inspectHanaEcmOrder(activeEcm, activeEcm.affectedOrders[0])
                  }
                >
                  <span className="kpi-label">
                    {activeEcm.affectedOrders[0]
                      ? `AFKO ${activeEcm.affectedOrders[0].aufnr} Split`
                      : "WIP Cutover Split"}
                  </span>
                  <span className="kpi-value mono num" style={{ color: "var(--status-red)" }}>
                    {activeEcm.totalScrapQty} Scrap WIP / {activeEcm.totalCutoverQty} Zero-Cost Cutover
                  </span>
                  <span className="kpi-sub">
                    Scrap WIP cost {activeEcm.totalScrapCost} · {activeEcm.affectedOrders.length} open AFKO orders
                  </span>
                </div>
                <div className="kpi-card">
                  <span className="kpi-label">Replacement Procurement</span>
                  <span className="kpi-value mono num">
                    {activeEcm.totalReplacementQty} Replacement Castings
                  </span>
                  <span className="kpi-sub">
                    {activeEcm.reworkImpossible
                      ? `Additive +${activeEcm.addedMm3.toLocaleString()} mm³ cannot be reworked on machined Rev ${activeEcm.fromRev}`
                      : `Replacement blank cost ${activeEcm.totalReplacementCost}`}
                  </span>
                </div>
                <div
                  className="kpi-card"
                  onClick={() =>
                    activeEcm.affectedOrders[1] &&
                    inspectHanaEcmOrder(activeEcm, activeEcm.affectedOrders[1])
                  }
                >
                  <span className="kpi-label">Effective-Date Cutover Alert</span>
                  <span
                    className="kpi-value mono"
                    style={{
                      color: activeEcm.findings.length > 0 ? "var(--status-red)" : "var(--status-green)",
                      fontSize: "var(--text-md)",
                    }}
                  >
                    {activeEcm.findings[0]?.code ?? "No Stale Orders"}
                  </span>
                  <span className="kpi-sub">
                    {activeEcm.findings.length > 0
                      ? `${activeEcm.findings.length} finding(s) on orders scheduled >= ${activeEcm.datuv}`
                      : `All post-cutover orders aligned to Rev ${activeEcm.toRev}`}
                  </span>
                </div>
              </div>

              {activeEcm.findings.map((finding, idx) => (
                <div
                  key={`${finding.code}-${finding.objectId}-${idx}`}
                  className="banner banner-error"
                  data-testid={idx === 0 ? "ecm-stale-order-rev-alert" : undefined}
                >
                  <AlertTriangle size={16} style={{ color: "var(--status-red)", flexShrink: 0 }} />
                  <span>
                    <strong className="mono">{finding.code}:</strong> {finding.message}
                  </span>
                </div>
              ))}

              {/* Open Production Orders (AFKO/RESB) Blast Radius Table */}
              <div className="card">
                <div className="card-header">
                  <h2 className="card-title">
                    <Layers size={14} />
                    <span>
                      {showSapCodes
                        ? "Production Order Cutover Impact (AFKO / RESB)"
                        : "Production Order Cutover Impact"}
                    </span>
                  </h2>
                  <span className="badge badge-teal mono">
                    AEOI: {activeEcm.aeoiLinks.length} Linked Objects
                  </span>
                </div>
                {activeEcm.affectedOrders.length === 0 ? (
                  <div className="card-body" style={{ fontSize: "var(--text-sm)", color: "var(--text-secondary)" }}>
                    No open AFKO production orders impacted by ECM {activeEcm.aennr}.
                  </div>
                ) : (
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
                        {activeEcm.affectedOrders.map((order) => (
                          <tr
                            key={order.aufnr}
                            data-testid={`ecm-order-${order.aufnr}`}
                            onClick={() => inspectHanaEcmOrder(activeEcm, order)}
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
                )}
                {activeEcm.aeoiLinks.length > 0 && (
                  <div
                    className="card-body"
                    style={{
                      borderTop: "1px solid var(--border-hairline)",
                      display: "flex",
                      gap: 6,
                      flexWrap: "wrap",
                    }}
                  >
                    {activeEcm.aeoiLinks.map((link, idx) => (
                      <span key={`${link}-${idx}`} className="badge badge-neutral mono">
                        AEOI · {link}
                      </span>
                    ))}
                  </div>
                )}
              </div>

              {/* Live SAP Quality Notifications (QMEL) linked to ECM when present */}
              {isLiveServerConnected && liveQmelRows.length > 0 && (
                <div className="card" data-testid="hana-ecm-qmel-card">
                  <div className="card-header">
                    <h2 className="card-title">
                      <AlertTriangle size={14} style={{ color: "var(--status-orange)" }} />
                      <span>Linked Quality Notifications (QMEL)</span>
                    </h2>
                    <span className="badge badge-orange mono">{liveQmelRows.length} notifications</span>
                  </div>
                  <div className="table-wrap">
                    <table className="data-table">
                      <thead>
                        <tr>
                          <th>QMNUM</th>
                          <th>Type</th>
                          <th>Material</th>
                          <th>Plant</th>
                          <th>Description</th>
                          <th>Status</th>
                        </tr>
                      </thead>
                      <tbody>
                        {liveQmelRows.map((q) => (
                          <tr key={q.qmnum}>
                            <td className="mono" style={{ fontWeight: 700 }}>{q.qmnum}</td>
                            <td className="mono">{q.qmart}</td>
                            <td className="mono">{q.matnr}</td>
                            <td className="mono">{q.werks}</td>
                            <td>{q.description}</td>
                            <td><span className="badge badge-orange mono">{q.status}</span></td>
                          </tr>
                        ))}
                      </tbody>
                    </table>
                  </div>
                </div>
              )}
            </>
          )}
        </div>
      )}

      {/* Create Persisted ECO Drawer */}
      <DrawerModal
        open={createOpen}
        onClose={() => setCreateOpen(false)}
        title="Create Engineering Change Order"
        subtitle="Save a new engineering change order with approval and shop-floor stop-work holds."
        variant="drawer"
        width="md"
        testId="create-eco-drawer"
        footer={
          <div style={{ display: "flex", justifyContent: "flex-end", gap: 8 }}>
            <button type="button" className="btn" onClick={() => setCreateOpen(false)}>
              Cancel
            </button>
            <button
              type="button"
              className="btn btn-primary"
              disabled={savingEco}
              onClick={() => void handleCreateEco()}
            >
              <Plus size={13} />
              <span>{savingEco ? "Creating…" : "Create ECO"}</span>
            </button>
          </div>
        }
      >
        <div className="form-grid" style={{ display: "flex", flexDirection: "column", gap: 12 }}>
          <label className="form-field">
            <span>ECO ID</span>
            <input
              className="input mono"
              value={ecoId}
              onChange={(e) => setEcoId(e.target.value)}
              placeholder="ECO-2026-10"
            />
          </label>
          <label className="form-field">
            <span>Part ID</span>
            <input
              className="input mono"
              list="eco-part-options"
              value={partId}
              onChange={(e) => setPartId(e.target.value)}
            />
            <datalist id="eco-part-options">
              {liveItems.map((it) => (
                <option key={it.id} value={it.id}>
                  {it.name}
                </option>
              ))}
            </datalist>
          </label>
          <div style={{ display: "grid", gridTemplateColumns: "1fr 1fr", gap: 10 }}>
            <label className="form-field">
              <span>From Revision</span>
              <input className="input mono" value={fromRev} onChange={(e) => setFromRev(e.target.value)} />
            </label>
            <label className="form-field">
              <span>To Revision</span>
              <input className="input mono" value={toRev} onChange={(e) => setToRev(e.target.value)} />
            </label>
          </div>
          <label className="form-field">
            <span>Title</span>
            <input
              className="input"
              value={newEcoTitle}
              onChange={(e) => setNewEcoTitle(e.target.value)}
              placeholder="Increase mounting boss wall thickness"
            />
          </label>
          <label className="form-field">
            <span>Reason</span>
            <input
              className="input"
              value={newEcoReason}
              onChange={(e) => setNewEcoReason(e.target.value)}
            />
          </label>
          <div style={{ display: "grid", gridTemplateColumns: "1fr 1fr", gap: 10 }}>
            <label className="form-field">
              <span>Review Lane</span>
              <select
                className="select"
                value={newEcoLane}
                onChange={(e) => setNewEcoLane(e.target.value)}
              >
                <option value="standard_ccb">Standard CCB</option>
                <option value="special_order_fast_track">Special-Order Fast-Track</option>
                <option value="quality_capa_fix">Quality / CAPA</option>
              </select>
            </label>
            <label className="form-field">
              <span>CCB Workflow</span>
              <select
                className="select"
                value={newEcoWorkflowId}
                onChange={(e) => setNewEcoWorkflowId(e.target.value)}
              >
                <option value="">Default for Lane</option>
                {liveWorkflows.map((wf) => (
                  <option key={wf.workflow_id} value={wf.workflow_id}>
                    {wf.name}
                  </option>
                ))}
              </select>
            </label>
          </div>
          <div style={{ display: "grid", gridTemplateColumns: "1fr 1fr 1fr", gap: 10 }}>
            <label className="form-field">
              <span>Priority</span>
              <select
                className="select"
                value={newEcoPriority}
                onChange={(e) => setNewEcoPriority(e.target.value)}
              >
                <option value="low">Low</option>
                <option value="normal">Normal</option>
                <option value="high">High</option>
                <option value="critical">Critical</option>
              </select>
            </label>
            <label className="form-field">
              <span>Due Date (SLA)</span>
              <input
                type="date"
                className="input mono"
                value={newEcoDueDate}
                onChange={(e) => setNewEcoDueDate(e.target.value)}
              />
            </label>
            <label className="form-field">
              <span>{showSapCodes ? "Effective Date (DATUV)" : "Effective Date"}</span>
              <input
                type="date"
                className="input mono"
                value={newEcoEffectiveDate}
                onChange={(e) => setNewEcoEffectiveDate(e.target.value)}
                data-testid="eco-create-effective-date"
              />
            </label>
          </div>
          <div style={{ display: "grid", gridTemplateColumns: "1fr 1fr", gap: 10 }}>
            <label className="form-field">
              <span>Assignee</span>
              <input
                className="input"
                list="eco-member-options"
                placeholder="Assign owner or engineer"
                value={newEcoAssignee}
                onChange={(e) => setNewEcoAssignee(e.target.value)}
              />
            </label>
            <label className="form-field">
              <span>Manufacturing Process</span>
              <select
                className="select"
                value={processKind}
                onChange={(e) =>
                  setProcessKind(e.target.value as "subtractive_cnc" | "additive_fff")
                }
              >
                <option value="subtractive_cnc">CNC Machining</option>
                <option value="additive_fff">3D Printing</option>
              </select>
            </label>
          </div>
          <div style={{ display: "grid", gridTemplateColumns: "1fr 1fr", gap: 10 }}>
            <label className="form-field">
              <span>Before File (Rev {fromRev.trim() || "from"})</span>
              <select
                className="select mono"
                value={beforeFileId}
                onChange={(e) => {
                  const nextBefore = e.target.value;
                  setBeforeFileTouched(true);
                  setBeforeFileId(nextBefore);
                  if (nextBefore && nextBefore === afterFileId) {
                    setAfterFileId("");
                  }
                }}
                data-testid="eco-create-before-file-select"
              >
                <option value="">None (leave blank if no 3D/file change)</option>
                {partVaultFiles.length > 0 && (
                  <optgroup label={`Files for ${partId.trim() || "Selected Part"}`}>
                    {partVaultFiles.map((f) => (
                      <option key={f.file_id} value={f.file_id}>
                        {formatVaultFileOptionLabel(f)}
                      </option>
                    ))}
                  </optgroup>
                )}
                {otherVaultFiles.length > 0 && (
                  <optgroup
                    label={
                      partVaultFiles.length > 0 ? "Other Workspace Vault Files" : "Workspace Vault Files"
                    }
                  >
                    {otherVaultFiles.map((f) => (
                      <option key={f.file_id} value={f.file_id}>
                        {formatVaultFileOptionLabel(f)}
                      </option>
                    ))}
                  </optgroup>
                )}
              </select>
            </label>
            <label className="form-field">
              <span>After File (Rev {toRev.trim() || "to"})</span>
              <select
                className="select mono"
                value={afterFileId}
                onChange={(e) => {
                  setAfterFileTouched(true);
                  setAfterFileId(e.target.value);
                }}
                data-testid="eco-create-after-file-select"
              >
                <option value="">None (leave blank if no 3D/file change)</option>
                {afterPartVaultFiles.length > 0 && (
                  <optgroup label={`3D CAD Candidates for ${partId.trim() || "Selected Part"}`}>
                    {afterPartVaultFiles.map((f) => (
                      <option key={f.file_id} value={f.file_id}>
                        {formatVaultFileOptionLabel(f)}
                      </option>
                    ))}
                  </optgroup>
                )}
                {afterOtherVaultFiles.length > 0 && (
                  <optgroup
                    label={
                      afterPartVaultFiles.length > 0
                        ? "Other Eligible 3D CAD Files"
                        : "Eligible 3D CAD Files"
                    }
                  >
                    {afterOtherVaultFiles.map((f) => (
                      <option key={f.file_id} value={f.file_id}>
                        {formatVaultFileOptionLabel(f)}
                      </option>
                    ))}
                  </optgroup>
                )}
              </select>
            </label>
          </div>
          <div style={{ fontSize: "var(--text-xs)", color: "var(--text-muted)", marginTop: -6 }}>
            Attach baseline and revised 3D CAD vault files to compare revisions, or leave blank for BOM/routing-only ECOs.
          </div>
          <datalist id="eco-member-options">
            {liveMembers.map((m) => (
              <option key={m.user_id} value={m.display_name || m.email}>
                {m.email}
              </option>
            ))}
          </datalist>
          {currentPartBomLines.length > 0 && (
            <div
              style={{
                border: "1px solid var(--border-hairline)",
                borderRadius: "var(--radius-sm)",
                padding: 8,
                background: "var(--bg-panel)",
              }}
              data-testid="eco-create-current-bom"
            >
              <div style={{ fontSize: "var(--text-xs)", fontWeight: 650, color: "var(--text-muted)", marginBottom: 4 }}>
                CURRENT BOM LINES FOR {partId} ({currentPartBomLines.length})
              </div>
              <div style={{ display: "flex", flexWrap: "wrap", gap: 4 }}>
                {currentPartBomLines.map((ln, idx) => (
                  <span key={`${ln.component_item_id}-${idx}`} className="badge badge-neutral mono">
                    {ln.component_item_id} × {ln.qty_per} {ln.unit}
                  </span>
                ))}
              </div>
            </div>
          )}
          {renderBomRedlineEditor(newEcoBomChanges, setNewEcoBomChanges, "eco-create")}
          {renderRoutingRedlineEditor(newEcoRoutingChanges, setNewEcoRoutingChanges, "eco-create")}
        </div>
      </DrawerModal>

      {/* Implement Approved ECO Modal */}
      <DrawerModal
        open={Boolean(implementingEco)}
        onClose={() => setImplementingEco(null)}
        title={implementingEco ? `Implement Approved ECO · ${implementingEco.eco_id}` : "Implement ECO"}
        subtitle={
          implementingEco
            ? `${implementingEco.part_id} Rev ${implementingEco.from_rev} → ${implementingEco.to_rev} · Confirm approved BOM & routing redlines before release.`
            : undefined
        }
        variant="modal"
        width="lg"
        testId="implement-eco-modal"
        footer={
          <div style={{ display: "flex", justifyContent: "flex-end", gap: 8 }}>
            <button type="button" className="btn" onClick={() => setImplementingEco(null)}>
              Cancel
            </button>
            <button
              type="button"
              className="btn btn-primary"
              data-testid="confirm-implement-eco-btn"
              disabled={busyEcoId === implementingEco?.eco_id}
              onClick={() => void handleConfirmImplementEco()}
            >
              <Play size={13} />
              <span>{busyEcoId === implementingEco?.eco_id ? "Implementing…" : "Confirm & Implement ECO"}</span>
            </button>
          </div>
        }
      >
        {implementingEco && (() => {
          const approvedBomChanges = implementingEco.bom_changes ?? [];
          const approvedRoutingChanges = implementingEco.routing_changes ?? [];
          return (
            <div style={{ display: "flex", flexDirection: "column", gap: 12 }}>
              <div style={{ display: "flex", gap: 16, flexWrap: "wrap" }}>
                <label style={{ display: "inline-flex", alignItems: "center", gap: 6, cursor: "pointer", fontSize: "var(--text-sm)" }}>
                  <input
                    type="checkbox"
                    checked={implPlaceMesHold}
                    onChange={(e) => setImplPlaceMesHold(e.target.checked)}
                  />
                  <span>Place affected open work orders on stop-work hold</span>
                </label>
                <label style={{ display: "inline-flex", alignItems: "center", gap: 6, cursor: "pointer", fontSize: "var(--text-sm)" }}>
                  <input
                    type="checkbox"
                    checked={implBumpItemRev}
                    onChange={(e) => setImplBumpItemRev(e.target.checked)}
                  />
                  <span>Bump item revision to Rev {implementingEco.to_rev}</span>
                </label>
              </div>
              {currentPartBomLines.length > 0 && (
                <div
                  style={{
                    border: "1px solid var(--border-hairline)",
                    borderRadius: "var(--radius-sm)",
                    padding: 8,
                    background: "var(--bg-panel)",
                  }}
                >
                  <div style={{ fontSize: "var(--text-xs)", fontWeight: 650, color: "var(--text-muted)", marginBottom: 4 }}>
                    CURRENT BOM LINES FOR {implementingEco.part_id} ({currentPartBomLines.length})
                  </div>
                  <div style={{ display: "flex", flexWrap: "wrap", gap: 4 }}>
                    {currentPartBomLines.map((ln, idx) => (
                      <span key={`${ln.component_item_id}-${idx}`} className="badge badge-neutral mono">
                        {ln.component_item_id} × {ln.qty_per} {ln.unit}
                      </span>
                    ))}
                  </div>
                </div>
              )}

              <div
                data-testid="eco-implement-redlines-locked-note"
                style={{
                  display: "flex",
                  alignItems: "center",
                  gap: 8,
                  padding: "8px 10px",
                  borderRadius: "var(--radius-sm)",
                  border: "1px solid var(--border-hairline)",
                  background: "var(--bg-panel)",
                  fontSize: "var(--text-xs)",
                  color: "var(--text-secondary)",
                }}
              >
                <Lock size={13} style={{ flexShrink: 0, color: "var(--text-muted)" }} />
                <span>
                  CCB-approved redlines are locked for release. To edit BOM or routing changes, revise the ECO and obtain re-approval first.
                </span>
              </div>

              <div
                data-testid="eco-implement-bom-redlines"
                style={{
                  display: "flex",
                  flexDirection: "column",
                  gap: 6,
                  paddingTop: 8,
                  borderTop: "1px solid var(--border-hairline)",
                }}
              >
                <strong style={{ fontSize: "var(--text-sm)" }}>
                  Approved BOM Redlines ({approvedBomChanges.length})
                </strong>
                {approvedBomChanges.length === 0 ? (
                  <div style={{ fontSize: "var(--text-xs)", color: "var(--text-muted)" }}>
                    No BOM redlines attached to this ECO.
                  </div>
                ) : (
                  <div style={{ display: "flex", flexWrap: "wrap", gap: 6 }}>
                    {approvedBomChanges.map((ch, idx) => {
                      const badge = formatBomChangeBadge(ch);
                      return (
                        <span key={idx} className={`badge ${badge.badgeClass} mono`}>
                          {badge.label}
                          {ch.note ? ` · ${ch.note}` : ""}
                        </span>
                      );
                    })}
                  </div>
                )}
              </div>

              <div
                data-testid="eco-implement-routing-redlines"
                style={{
                  display: "flex",
                  flexDirection: "column",
                  gap: 6,
                  paddingTop: 8,
                  borderTop: "1px solid var(--border-hairline)",
                }}
              >
                <strong style={{ fontSize: "var(--text-sm)", display: "inline-flex", alignItems: "center", gap: 5 }}>
                  <Wrench size={13} />
                  <span>Approved Routing Changes ({approvedRoutingChanges.length})</span>
                </strong>
                {approvedRoutingChanges.length === 0 ? (
                  <div style={{ fontSize: "var(--text-xs)", color: "var(--text-muted)" }}>
                    No routing operation changes attached to this ECO.
                  </div>
                ) : (
                  <div style={{ display: "flex", flexDirection: "column", gap: 6 }}>
                    {approvedRoutingChanges.map((rc, idx) => {
                      const badge = formatRoutingChangeBadge(rc);
                      const timingNotes = [
                        rc.setup_min !== undefined && rc.setup_min !== null && String(rc.setup_min).trim() !== ""
                          ? `Setup ${rc.setup_min}m`
                          : "",
                        rc.run_min_per_unit !== undefined &&
                        rc.run_min_per_unit !== null &&
                        String(rc.run_min_per_unit).trim() !== ""
                          ? `Run ${rc.run_min_per_unit}m/ea`
                          : "",
                        rc.instructions || rc.note || "",
                      ]
                        .filter(Boolean)
                        .join(" · ");
                      return (
                        <div
                          key={idx}
                          style={{
                            display: "flex",
                            justifyContent: "space-between",
                            alignItems: "center",
                            flexWrap: "wrap",
                            gap: 6,
                            padding: "5px 8px",
                            borderRadius: "var(--radius-sm)",
                            border: "1px solid var(--border-hairline)",
                            background: "var(--bg-panel)",
                            fontSize: "var(--text-xs)",
                          }}
                        >
                          <span className={`badge ${badge.badgeClass} mono`}>{badge.label}</span>
                          {timingNotes && (
                            <span className="mono" style={{ color: "var(--text-secondary)" }}>
                              {timingNotes}
                            </span>
                          )}
                        </div>
                      );
                    })}
                  </div>
                )}
              </div>
            </div>
          );
        })()}
      </DrawerModal>

      {/* Link Sales Order to ECO Modal */}
      <DrawerModal
        open={Boolean(linkSoModalEco)}
        onClose={() => setLinkSoModalEco(null)}
        title={linkSoModalEco ? `Link Sales Order · ${linkSoModalEco.eco_id}` : "Link Sales Order"}
        subtitle={
          linkSoModalEco
            ? `Evaluate BOM cost, routing labor/setup, FIFO slip days, and margin impact for ${linkSoModalEco.part_id}.`
            : undefined
        }
        variant="modal"
        width="sm"
        testId="eco-queue-link-so-modal"
        footer={
          <div style={{ display: "flex", justifyContent: "flex-end", gap: 8 }}>
            <button type="button" className="btn" onClick={() => setLinkSoModalEco(null)}>
              Cancel
            </button>
            <button
              type="submit"
              form="eco-queue-link-so-form"
              className="btn btn-primary"
              disabled={linkingSo || !linkSoId.trim()}
              data-testid="eco-queue-link-so-submit-btn"
            >
              <Link2 size={12} />
              <span>{linkingSo ? "Linking…" : "Link & View Impact"}</span>
            </button>
          </div>
        }
      >
        <form
          id="eco-queue-link-so-form"
          onSubmit={(e) => void handleLinkSalesOrderFromQueue(e)}
          style={{ display: "flex", flexDirection: "column", gap: 10 }}
        >
          <label className="form-field">
            <span>Sales Order ID</span>
            <input
              className="input mono"
              required
              list="eco-queue-link-so-options"
              placeholder="e.g. SO-2026-0042"
              value={linkSoId}
              onChange={(e) => setLinkSoId(e.target.value)}
              data-testid="eco-queue-link-so-input"
            />
            <datalist id="eco-queue-link-so-options">
              {linkableSalesOrders.map((so) => (
                <option key={so.id} value={so.id}>
                  {so.id} · {so.customer_id} ({formatStatusLabel(so.status)})
                </option>
              ))}
            </datalist>
          </label>
          <label className="form-field">
            <span>Linkage Reason (optional)</span>
            <input
              className="input"
              placeholder="e.g. Customer-requested special-order revision"
              value={linkSoReason}
              onChange={(e) => setLinkSoReason(e.target.value)}
              data-testid="eco-queue-link-so-reason-input"
            />
          </label>
          <label style={{ display: "inline-flex", alignItems: "center", gap: 6, fontSize: "var(--text-xs)", cursor: "pointer" }}>
            <input
              type="checkbox"
              checked={linkSoNotified}
              onChange={(e) => setLinkSoNotified(e.target.checked)}
              data-testid="eco-queue-link-so-notified-checkbox"
            />
            <span>Customer notified of cost and schedule impact</span>
          </label>
        </form>
      </DrawerModal>

      {/* Rich ECO Detail Drawer (CCB Sign-Offs, Checklist, Comments, Where-Used, Push to WOs, JIRA) */}
      <EcoDetailDrawer
        ecoId={detailEcoId}
        onClose={() => setDetailEcoId(null)}
        onOpenImplement={(eco) => {
          setDetailEcoId(null);
          openImplementModal(eco);
        }}
        workflows={liveWorkflows}
        members={liveMembers}
        liveItems={liveItems}
      />

      {/* Configurable ECO Process & CCB Rules Builder Modal */}
      <EcoWorkflowBuilderModal
        open={workflowModalOpen}
        onClose={() => setWorkflowModalOpen(false)}
      />

      {/* Team & CCB Approval Roles Modal */}
      <TeamMembersModal
        open={teamModalOpen}
        onClose={() => setTeamModalOpen(false)}
      />
    </>
  );
}
