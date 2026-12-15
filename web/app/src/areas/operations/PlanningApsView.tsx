import { useEffect, useMemo, useRef, useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import {
  Activity,
  AlertTriangle,
  ArrowDown,
  ArrowRightLeft,
  ArrowUp,
  Ban,
  Calendar,
  CheckCircle2,
  Database,
  Flame,
  GitBranch,
  PackageCheck,
  Play,
  Plus,
  RefreshCw,
  Search,
  Sparkles,
  Split,
  Truck,
  Wrench,
} from "lucide-react";
import { DrawerModal } from "../../components/DrawerModal";
import { OpenEscalationsChip } from "../../components/OpenEscalationsChip";
import { RowActionMenu, type RowActionItem } from "../../components/RowActionMenu";
import { MrpShortageAnalyzerModal } from "./MrpShortageAnalyzerModal";
import { bomcadApi } from "../../api/client";
import { useQueryErrorToast } from "../../api/useQueryErrorToast";
import type {
  BatchConvertPlannedOrdersRequest,
  ExecuteMrpExceptionRequest,
} from "../../types/domain";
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
} from "../../data/hanaSandboxData";
import { formatMoney, formatShortDate, parseDecimal, todayIsoDate, countOf } from "../../lib/format";
import { formatEnumLabel, formatStatusLabel } from "../../lib/enumLabels";
import { consumeNavHint, useNavHintListener } from "../../lib/navHints";
import { useShowSapCodes } from "../../lib/preferences";
import { getProfileConfig } from "../../lib/profiles";
import { useAppState, useCapabilities } from "../../state/AppStateContext";

type PlannedOrderKindNorm = "make" | "buy" | "subcontract" | "transfer";

const PLANNING_ESCALATION_DEPARTMENTS = [
  "operations",
  "planning",
  "purchasing",
  "warehouse",
  "manufacturing",
  "production",
];

interface PlanningMd04Row {
  id: string;
  date: string;
  plant: string;
  partId: string;
  mrpElement: string;
  docRef: string;
  deltaQty: number;
  projectedAvail: number;
  peggedTo: string;
  exception: string | null;
  plannedOrderKind?: PlannedOrderKindNorm;
  firmed?: boolean;
  sourcePlant?: string;
  vendorId?: string;
  segment?: string;
  mrpController?: string;
  exceptionCode?: string;
  recommendedDate?: string;
}

interface Md07CockpitRow {
  id: string;
  partId: string;
  plantId: string;
  segment: string;
  mrpController: string;
  llc: number;
  onHand: number;
  safetyStock: number;
  totalDemand: number;
  totalScheduledReceipts: number;
  totalPlannedOrderQty: number;
  daysOfSupply: string | null;
  receiptDaysOfSupply: string | null;
  exceptionGroupCounts: Record<number, number>;
  totalExceptions: number;
  plannedOrdersCount: number;
  firmedOrdersCount: number;
  convertiblePrOrderIds: string[];
  convertibleWoOrderIds: string[];
  convertibleStoOrderIds: string[];
  transferOrderCount: number;
  actionPriority: "critical" | "warning" | "healthy";
}

interface LiveMrpExceptionRow {
  key: string;
  triageKey: string;
  partId: string;
  plant: string;
  kind: string;
  sapGroup: number;
  referenceId: string;
  date: string;
  recommendedDate?: string;
  qty: string;
  message: string;
}

interface PlannedOrderSummary {
  id: string;
  kind?: PlannedOrderKindNorm;
  qty?: number;
  firmed?: boolean;
  sourcePlant?: string;
}

interface Cm25Bar {
  id: string;
  label: string;
  startPct: number;
  widthPct: number;
  kind: "job" | "pm-outage";
  detail: string;
  workOrderId?: string;
  plannedOrderId?: string;
  plant?: string;
  opSeq?: number;
  startDate?: string;
  dueDate?: string;
  outageId?: string;
  active?: boolean;
  priority?: string;
  priorityRank?: number;
  isRush?: boolean;
  onTime?: boolean;
  delayDays?: number;
  ctpDate?: string;
}

interface Cm25WorkCenterRow {
  workCenterId: string;
  name: string;
  plant: string;
  utilizationPct: number;
  avgUtilizationPct?: number;
  peakUnconstrainedPct?: number;
  isBottleneck?: boolean;
  dailyCapacityMinutes?: number;
  bars: Cm25Bar[];
}

interface HanaProcureOrderView {
  ebeln: string;
  plant: string;
  company: string;
  currency: string;
  vendorId: string;
  vendorName: string;
  material: string;
  pstyp: string;
  orderedQty: number;
  unitPrice: string;
  poTotal: string;
  netReceivedQty: number;
  openGrQty: number;
  invoicedQty: number;
  grIrImbalanceQty: number;
  grIrImbalanceValue: string;
  eordBlocked: boolean;
  eordNote: string;
  fixedAlternativeVendor?: string;
  ekbeTimeline: string[];
  subcontractSummary?: string;
  scalingNote: string;
}

interface WhatIfResultState {
  newShortages: number;
  baselineExceptions: number;
  pushedJobs: number;
  baselineOrders: number;
  scenarioOrders: number;
  capacityUtilPct: number | null;
  estimatedSpendDelta?: string;
  deltasApplied: number;
  recommendation: string;
}

interface Md04OtherPlantRow {
  part_id: string;
  plant_id: string;
  plant_name: string;
  unrestricted_qty: string;
  quarantined_qty: string;
  reserved_qty: string;
  in_transit_in_qty: string;
  net_available_qty: string;
  active_plant_id: string;
  active_plant_shortage_qty: string;
  can_cover_shortage: boolean;
  recommended_expedite_qty: string;
}

interface Md04InboundTransferRow {
  sto_id: string;
  transfer_id: string;
  part_id: string;
  supplying_plant: string;
  from_plant_id: string;
  receiving_plant: string;
  to_plant_id: string;
  qty_ordered: string;
  qty_in_transit: string;
  qty_received: string;
  open_qty: string;
  due_date?: string | null;
  status: string;
  priority: string;
  notes?: string | null;
}

const EXCEPTION_GROUP_LABELS: Record<number, string> = {
  1: "Time fence",
  2: "Past due",
  3: "Late receipt",
  4: "Expedite",
  5: "Defer",
  6: "Cancel",
  7: "Shortage",
  8: "Safety",
};

type Md07SortKey =
  | "actionPriority"
  | "plantId"
  | "partId"
  | "mrpController"
  | "onHand"
  | "daysOfSupply"
  | "plannedOrdersCount";

type Md04SortKey =
  | "date"
  | "plant"
  | "partId"
  | "mrpElement"
  | "docRef"
  | "deltaQty"
  | "projectedAvail";

const PRIORITY_SORT_RANK: Record<Md07CockpitRow["actionPriority"], number> = {
  critical: 0,
  warning: 1,
  healthy: 2,
};

function formatSupplyDays(d1: string | null, d2: string | null): string {
  if (d1 === null && d2 === null) return "—";
  const s1 = d1 !== null ? `${d1}d` : "—";
  const s2 = d2 !== null ? `${d2}d` : "—";
  return `${s1} / ${s2}`;
}

function formatPlannedOrders(count: number, totalQty: number): string {
  if (count <= 0 && totalQty <= 0) return "—";
  return `${count} ${count === 1 ? "order" : "orders"} · ${totalQty} ea`;
}

const PLANNER_GROUP_NAMES: Record<string, string> = {
  M01: "Machining 1",
  M02: "Machining 2",
  B01: "Buying 1",
  B02: "Buying 2",
  E01: "Electronics",
  D01: "Drives 1",
  D02: "Drives 2",
  S01: "Subcontract",
  X01: "Export 1",
  X02: "Export 2",
};

function formatPlannerGroup(code: string | null | undefined): string {
  const trimmed = (code ?? "").trim();
  if (!trimmed || trimmed === "—") return "—";
  return PLANNER_GROUP_NAMES[trimmed.toUpperCase()] ?? trimmed;
}

function formatPlanningDocumentLabel(refId: string): {
  label: string;
  isCode: boolean;
} {
  const trimmed = refId.trim();
  const upper = trimmed.toUpperCase();
  if (upper === "INITIAL_STOCK" || upper === "OPENING_STOCK") {
    return { label: "Opening stock", isCode: false };
  }
  const bucketMatch = /^BUCKET-(\d{4}-\d{2}-\d{2})/i.exec(trimmed);
  if (bucketMatch) {
    return { label: `Projected stock · ${formatShortDate(bucketMatch[1])}`, isCode: false };
  }
  return { label: trimmed || "—", isCode: true };
}

function isInitialStockRef(refId: string | undefined | null): boolean {
  const upper = (refId ?? "").trim().toUpperCase();
  return upper === "INITIAL_STOCK" || upper === "OPENING_STOCK" || upper === "STOCK";
}

function formatInlineExceptionDates(text: string): string {
  return text
    .replace(/\b(?:INITIAL_STOCK|OPENING_STOCK)\b/gi, "Opening stock")
    .replace(/['"]?BUCKET-(\d{4}-\d{2}-\d{2})['"]?/g, (_, d: string) => formatShortDate(d))
    .replace(
      /(^|[^A-Za-z0-9_:-])(\d{4}-\d{2}-\d{2})(?=$|[^A-Za-z0-9_-])/g,
      (_, prefix: string, d: string) => `${prefix}${formatShortDate(d)}`,
    );
}

function extractProjectedStockFromMessage(message: string): number | null {
  const m = /Projected stock\s*\((-?\d+(?:\.\d+)?)\)/i.exec(message);
  return m ? Number(m[1]) : null;
}

function isNegativeProjectedStockException(exc: LiveMrpExceptionRow): boolean {
  const proj = extractProjectedStockFromMessage(exc.message);
  return proj !== null && proj < 0;
}

function formatPeggedDemandLabel(rawPeg: string): string {
  const trimmed = rawPeg.trim();
  const soLineQty = /^([A-Z0-9]+-[A-Z0-9-]+)-L(\d+)\s*\((\d+(?:\.\d+)?)\)$/i.exec(trimmed);
  if (soLineQty) {
    return `For ${soLineQty[1]}, line ${soLineQty[2]} · ${soLineQty[3]} ea`;
  }
  const soLine = /^([A-Z0-9]+-[A-Z0-9-]+)-L(\d+)$/i.exec(trimmed);
  if (soLine) {
    return `For ${soLine[1]}, line ${soLine[2]}`;
  }
  const docQty = /^([A-Z0-9-]+)\s*\((\d+(?:\.\d+)?)\)$/i.exec(trimmed);
  if (docQty) {
    return `For ${docQty[1]} · ${docQty[2]} ea`;
  }
  return `For ${trimmed}`;
}

function formatPlanningExceptionMessage(exc: LiveMrpExceptionRow): string {
  const raw = exc.message.trim();
  const safetyMatch =
    /^Projected stock\s*\((-?\d+(?:\.\d+)?)\)\s*breaches safety stock\s*\((\d+(?:\.\d+)?)\)\s*on\s*(\d{4}-\d{2}-\d{2})(.*)$/i.exec(
      raw,
    );
  if (safetyMatch) {
    const proj = Number(safetyMatch[1]);
    const safety = Number(safetyMatch[2]);
    const dateStr = formatShortDate(safetyMatch[3]);
    const shortfall = Math.max(0, Math.round((safety - proj) * 100) / 100);
    const trailing = safetyMatch[4] ? formatInlineExceptionDates(safetyMatch[4]) : "";
    if (proj < 0) {
      return `Short ${Math.abs(proj)} on ${dateStr} (${shortfall} below safety stock of ${safety})${trailing}`;
    }
    return `Stock falls to ${proj} on ${dateStr} (${shortfall} below safety stock)${trailing}`;
  }
  const deferMatch =
    /^Defer\s+['"]?([^'"]+)['"]?\s+from\s+(\d{4}-\d{2}-\d{2})\s+to\s+(\d{4}-\d{2}-\d{2})(.*)$/i.exec(raw);
  if (deferMatch) {
    const doc = formatPlanningDocumentLabel(deferMatch[1]).label;
    const extra = deferMatch[4].trim();
    const hasCustomExtra = extra.length > 0 && !/^\(supply not needed earlier\)$/i.test(extra);
    if (hasCustomExtra) {
      const sep = extra.startsWith(";") || extra.startsWith(",") ? "" : " ";
      return `Push ${doc} from ${formatShortDate(deferMatch[2])} to ${formatShortDate(deferMatch[3])}${sep}${formatInlineExceptionDates(extra)}`;
    }
    return `Push ${doc} from ${formatShortDate(deferMatch[2])} to ${formatShortDate(deferMatch[3])} — not needed earlier`;
  }
  const cancelMatch = /^Cancel\s+['"]?([^'"]+)['"]?(.*)$/i.exec(raw);
  if (cancelMatch) {
    const doc = formatPlanningDocumentLabel(cancelMatch[1]).label;
    const extra = cancelMatch[2].trim();
    if (extra) {
      const sep = extra.startsWith(";") || extra.startsWith(",") ? "" : " ";
      return `Cancel ${doc}${sep}${formatInlineExceptionDates(extra)}`;
    }
    return `Cancel ${doc} — no remaining demand`;
  }
  return formatInlineExceptionDates(raw);
}

type OmduActionVerb = "expedite" | "defer" | "cancel" | "create_order";

function extractIsoDate(value?: string): string | undefined {
  const match = /^(\d{4}-\d{2}-\d{2})/.exec((value ?? "").trim());
  return match ? match[1] : undefined;
}

function formatPlannedOrderConvertLabel(
  plannedOrder?: PlannedOrderSummary,
  isTransferPartPlant = false,
): string {
  const kind = plannedOrder?.kind ?? (isTransferPartPlant ? "transfer" : undefined);
  const target =
    kind === "transfer"
      ? "STO"
      : kind === "buy" || kind === "subcontract"
        ? "PO"
        : kind === "make"
          ? "WO"
          : "planned order";
  const qty =
    plannedOrder?.qty !== undefined && plannedOrder.qty > 0
      ? Number(plannedOrder.qty.toFixed(3))
      : undefined;
  return qty !== undefined ? `Convert ${target} (${qty} ea)` : `Convert ${target}`;
}

function resolveExceptionTriageMeta(
  exc: LiveMrpExceptionRow,
  plannedOrder?: PlannedOrderSummary,
  isTransferPartPlant = false,
): {
  badgeClass: string;
  badgeLabel: string;
  primaryLabel: string;
  primaryVerb: OmduActionVerb;
} {
  const k = exc.kind.toLowerCase();
  const trimmedRef = exc.referenceId.trim();
  const isBucketRef = /^BUCKET-/i.test(trimmedRef);
  const isPloRef = /^PLO-/i.test(trimmedRef) || Boolean(plannedOrder);
  const excDate = extractIsoDate(exc.date);
  const recDate = extractIsoDate(exc.recommendedDate);
  const isPushOut = Boolean(recDate && excDate && recDate > excDate);
  const isPullIn = Boolean(recDate && excDate && recDate < excDate);
  const createOrConvertLabel = isPloRef
    ? formatPlannedOrderConvertLabel(plannedOrder, isTransferPartPlant)
    : "Create order";
  if (isNegativeProjectedStockException(exc)) {
    return {
      badgeClass: "badge-red",
      badgeLabel: "Shortage",
      primaryLabel: createOrConvertLabel,
      primaryVerb: "create_order",
    };
  }
  if (k.includes("safety")) {
    return {
      badgeClass: "badge-amber",
      badgeLabel: formatEnumLabel(exc.kind),
      primaryLabel: createOrConvertLabel,
      primaryVerb: "create_order",
    };
  }
  if (isBucketRef) {
    return {
      badgeClass: "badge-red",
      badgeLabel: "Shortage",
      primaryLabel: "Create order",
      primaryVerb: "create_order",
    };
  }
  if (k.includes("defer") || k.includes("reschedule_out") || k.includes("push")) {
    return {
      badgeClass: "badge-neutral",
      badgeLabel: formatEnumLabel(exc.kind),
      primaryLabel: recDate ? `Push to ${formatShortDate(recDate)}` : "Push out",
      primaryVerb: "defer",
    };
  }
  if (k.includes("cancel") || k.includes("excess")) {
    return {
      badgeClass: "badge-neutral",
      badgeLabel: formatEnumLabel(exc.kind),
      primaryLabel: "Cancel order",
      primaryVerb: "cancel",
    };
  }
  if (k.includes("past_due")) {
    return {
      badgeClass: "badge-red",
      badgeLabel: formatEnumLabel(exc.kind),
      primaryLabel: "Reschedule",
      primaryVerb: "expedite",
    };
  }
  if (isPushOut && recDate) {
    return {
      badgeClass: "badge-red",
      badgeLabel: formatEnumLabel(exc.kind),
      primaryLabel: `Push to ${formatShortDate(recDate)}`,
      primaryVerb: "defer",
    };
  }
  if (isPullIn) {
    return {
      badgeClass: "badge-red",
      badgeLabel: formatEnumLabel(exc.kind),
      primaryLabel: "Expedite",
      primaryVerb: "expedite",
    };
  }
  return {
    badgeClass: "badge-red",
    badgeLabel: formatEnumLabel(exc.kind),
    primaryLabel:
      !recDate && (k.includes("expedite") || k.includes("reschedule_in"))
        ? "Expedite"
        : "Reschedule",
    primaryVerb: "expedite",
  };
}

function resolveOmduTargetDate(
  exc: LiveMrpExceptionRow,
  action: OmduActionVerb,
  planningDate: string,
): string | undefined {
  const planDate = extractIsoDate(planningDate) ?? todayIsoDate();
  const needDate = extractIsoDate(exc.date);
  const recDate = extractIsoDate(exc.recommendedDate);
  const isPastDue =
    exc.kind.toLowerCase().includes("past_due") || Boolean(needDate && needDate < planDate);

  if (action === "cancel") return undefined;
  if (action === "defer") {
    const candidate = recDate || needDate;
    return candidate && candidate >= planDate ? candidate : planDate;
  }
  if (action === "create_order") {
    return needDate && needDate >= planDate ? needDate : planDate;
  }

  if (isPastDue) {
    return recDate && recDate >= planDate ? recDate : planDate;
  }

  if (recDate) {
    return recDate < planDate ? planDate : recDate;
  }
  return planDate;
}

function addDaysIso(isoDate: string, days: number): string {
  const base = isoDate && /^\d{4}-\d{2}-\d{2}$/.test(isoDate) ? new Date(`${isoDate}T00:00:00Z`) : new Date();
  base.setUTCDate(base.getUTCDate() + days);
  return base.toISOString().slice(0, 10);
}

function formatMoneyValue(raw: unknown, currency: string): string {
  if (raw === null || raw === undefined) return formatMoney(0, currency || "USD");
  if (typeof raw === "object") {
    const obj = raw as Record<string, unknown>;
    const amt = obj.amount ?? 0;
    const ccy = typeof obj.currency === "string" && obj.currency.trim() ? obj.currency : currency || "USD";
    return formatMoney(String(amt), ccy);
  }
  const s = String(raw).trim();
  if (/^[€$¥£]|^[A-Z]{3}\s/.test(s)) return s;
  return formatMoney(s, currency || "USD");
}

function formatSegmentLabel(raw: unknown): string {
  if (!raw) return "Unrestricted";
  if (typeof raw === "string") {
    if (raw === "plant_unrestricted") return "Unrestricted";
    return raw;
  }
  if (typeof raw === "object") {
    const obj = raw as Record<string, unknown>;
    if (typeof obj.sales_order_mto === "string") return `MTO ${obj.sales_order_mto}`;
    if (typeof obj.project_wbs === "string") return `WBS ${obj.project_wbs}`;
  }
  return "Unrestricted";
}

function parsePlannedOrderKind(rawKind: unknown, isSubcontract = false): {
  kind: PlannedOrderKindNorm;
  sourcePlant?: string;
} {
  if (isSubcontract) return { kind: "subcontract" };
  if (typeof rawKind === "string") {
    const lower = rawKind.toLowerCase();
    if (lower.includes("sub")) return { kind: "subcontract" };
    if (lower.includes("transfer") || lower.includes("sto")) return { kind: "transfer" };
    if (lower.includes("buy") || lower.includes("pr") || lower.includes("po")) return { kind: "buy" };
    return { kind: "make" };
  }
  if (rawKind && typeof rawKind === "object") {
    const obj = rawKind as Record<string, unknown>;
    if ("transfer" in obj) {
      const inner = obj.transfer as Record<string, unknown> | string | undefined;
      const sourcePlant =
        typeof inner === "string"
          ? inner
          : inner && typeof inner === "object" && typeof inner.source_plant === "string"
            ? inner.source_plant
            : undefined;
      return { kind: "transfer", sourcePlant };
    }
    if ("subcontract" in obj) return { kind: "subcontract" };
    if ("buy" in obj) return { kind: "buy" };
    if ("make" in obj) return { kind: "make" };
  }
  return { kind: "make" };
}

function decodeMd04ElementKind(rawKind: unknown, isSubcontract = false): {
  label: string;
  plannedOrderKind?: PlannedOrderKindNorm;
  sourcePlant?: string;
} {
  if (typeof rawKind === "string") {
    const lower = rawKind.toLowerCase();
    if (lower === "stock" || lower === "initial_stock" || lower === "opening_stock") {
      return { label: "Stock" };
    }
    if (lower === "dependent_demand") return { label: "DepReq" };
    if (lower === "planned_order") return { label: "PlannedOrder", plannedOrderKind: isSubcontract ? "subcontract" : "make" };
    return { label: rawKind };
  }
  if (rawKind && typeof rawKind === "object") {
    const obj = rawKind as Record<string, unknown>;
    if ("scheduled_receipt" in obj) {
      const src = String(obj.scheduled_receipt ?? "").toLowerCase();
      if (src.includes("purchase_order") || src === "po") return { label: "PurchaseOrder" };
      if (src.includes("work_order") || src === "wo") return { label: "WorkOrder" };
      if (src.includes("transfer") || src.includes("sto")) return { label: "STO" };
      if (src.includes("requisition") || src === "pr") return { label: "PurchaseReq" };
      return { label: "ScheduledReceipt" };
    }
    if ("independent_demand" in obj) {
      const src = obj.independent_demand;
      if (typeof src === "string") {
        const lower = src.toLowerCase();
        if (lower.includes("sales")) return { label: "SalesOrder" };
        if (lower.includes("forecast") || lower.includes("pir")) return { label: "Forecast" };
        return { label: src };
      }
      if (src && typeof src === "object" && "wbs" in (src as Record<string, unknown>)) {
        return { label: "WBS" };
      }
      return { label: "SalesOrder" };
    }
    if ("planned_order" in obj) {
      const parsed = parsePlannedOrderKind(obj.planned_order, isSubcontract);
      return {
        label: "PlannedOrder",
        plannedOrderKind: parsed.kind,
        sourcePlant: parsed.sourcePlant,
      };
    }
  }
  return { label: "Stock" };
}

function formatEkbeStep(step: unknown, fallbackCurrency: string, showHanaCodes = false): string {
  if (typeof step === "string") return step;
  if (!step || typeof step !== "object") return String(step ?? "");
  const obj = step as Record<string, unknown>;
  const postingDate = String(obj.posting_date ?? obj.budat ?? "").trim();
  const docNumber = String(obj.doc_number ?? obj.belnr ?? "").trim();
  const bwart = String(obj.bwart ?? obj.movement_type ?? "").trim();
  const histType = String(obj.hist_type ?? obj.kind ?? obj.vgabe ?? "").trim();
  const kindPretty = histType
    .replace(/_/g, " ")
    .replace(/\b\w/g, (c) => c.toUpperCase());
  const rawQty = obj.signed_qty ?? obj.quantity ?? obj.qty;
  const qtyNum = rawQty !== undefined && rawQty !== null ? parseDecimal(String(rawQty)) : null;
  const qtyStr =
    qtyNum !== null
      ? `${qtyNum > 0 ? `+${qtyNum}` : String(qtyNum)} EA`
      : "";
  const rawAmount = obj.signed_amount ?? obj.amount;
  const amtCcy =
    typeof obj.currency === "string" && obj.currency.trim()
      ? obj.currency
      : fallbackCurrency;
  const amtStr = rawAmount !== undefined && rawAmount !== null ? formatMoneyValue(rawAmount, amtCcy) : "";
  const parts = [
    postingDate,
    bwart ? (showHanaCodes ? `BWART ${bwart}` : kindPretty || `Movement ${bwart}`) : kindPretty,
    docNumber ? `#${docNumber}` : "",
    qtyStr,
    amtStr,
  ].filter((p) => p.length > 0);
  return parts.length > 0 ? parts.join(" · ") : showHanaCodes ? "EKBE Event" : "Purchase Order Event";
}

function formatSubcontractSummary(
  raw: unknown,
  fallbackCurrency: string,
  showHanaCodes = false,
): string | undefined {
  if (raw === null || raw === undefined) return undefined;
  if (typeof raw === "string") {
    const trimmed = raw.trim();
    return trimmed.length > 0 ? trimmed : undefined;
  }
  if (typeof raw === "object") {
    const obj = raw as Record<string, unknown>;
    const issued = obj.issued_541_qty ?? obj.components_issued;
    const consumed = obj.consumed_543_qty ?? obj.components_consumed;
    const finished = obj.finished_101_qty;
    const remMslb = obj.remaining_po_mslb_qty ?? obj.remaining_mslb_qty;
    const delta = obj.gl_1315_delta;
    const reconciled = obj.is_reconciled ?? obj.reconciled;
    const comp = obj.component_matnr ? String(obj.component_matnr) : "";
    const parts: string[] = [];
    if (comp) parts.push(`Comp ${comp}`);
    if (issued !== undefined) parts.push(`${showHanaCodes ? "541 Issued" : "Issued"} ${String(issued)}`);
    if (consumed !== undefined) parts.push(`${showHanaCodes ? "543 Consumed" : "Consumed"} ${String(consumed)}`);
    if (finished !== undefined) parts.push(`${showHanaCodes ? "101 Finished" : "Finished"} ${String(finished)}`);
    if (remMslb !== undefined) parts.push(`${showHanaCodes ? "MSLB Rem" : "Subcon Rem"} ${String(remMslb)}`);
    if (delta !== undefined) parts.push(`GL 1315 Δ ${formatMoneyValue(delta, fallbackCurrency)}`);
    if (typeof reconciled === "boolean") parts.push(reconciled ? "Reconciled" : "Variance");
    return parts.length > 0 ? parts.join(" · ") : "Subcontract PO Active";
  }
  return undefined;
}

function extractLiveMd04Rows(raw: Record<string, unknown> | undefined): {
  rows: PlanningMd04Row[];
  exceptions: LiveMrpExceptionRow[];
  plannedOrderById: Map<string, PlannedOrderSummary>;
} | null {
  if (!raw || typeof raw !== "object") return null;
  const mrp = (raw.mrp && typeof raw.mrp === "object" ? raw.mrp : raw) as Record<string, unknown>;

  const plannedOrders = Array.isArray(mrp.planned_orders)
    ? (mrp.planned_orders as Array<Record<string, unknown>>)
    : [];
  const rawExceptions = Array.isArray(mrp.exceptions)
    ? (mrp.exceptions as Array<Record<string, unknown>>)
    : [];
  const peggingLinks = Array.isArray(mrp.pegging_links)
    ? (mrp.pegging_links as Array<Record<string, unknown>>)
    : [];
  const subcontractOrders = Array.isArray(mrp.subcontract_orders)
    ? (mrp.subcontract_orders as Array<Record<string, unknown>>)
    : [];
  const firmedSet = new Set<string>(
    Array.isArray(mrp.firmed_order_ids)
      ? (mrp.firmed_order_ids as unknown[]).map((v) => String(v))
      : [],
  );

  const subconById = new Map<string, string>();
  for (const sc of subcontractOrders) {
    const id = String(sc.planned_order_id ?? "");
    if (id) subconById.set(id, String(sc.vendor_id ?? "SUBCON"));
  }

  const plannedOrderById = new Map<string, PlannedOrderSummary>();
  for (const plo of plannedOrders) {
    const id = String(plo.id ?? "").trim();
    if (!id) continue;
    const parsedKind = parsePlannedOrderKind(plo.kind, subconById.has(id));
    const parsedQty = Math.abs(parseDecimal(String(plo.qty ?? "0")));
    plannedOrderById.set(id, {
      id,
      kind: parsedKind.kind,
      qty: parsedQty > 0 ? parsedQty : undefined,
      firmed: firmedSet.has(id) || Boolean(plo.firmed),
      sourcePlant: parsedKind.sourcePlant ?? (plo.source_plant ? String(plo.source_plant) : undefined),
    });
  }

  const recordPlannedOrderRow = (row: PlanningMd04Row) => {
    const id = row.docRef.trim();
    if (!id || row.mrpElement !== "PlannedOrder") return;
    const existing = plannedOrderById.get(id);
    const rowQty = Math.abs(row.deltaQty);
    plannedOrderById.set(id, {
      id,
      kind: existing?.kind ?? row.plannedOrderKind,
      qty: existing?.qty ?? (rowQty > 0 ? rowQty : undefined),
      firmed: Boolean(existing?.firmed || row.firmed),
      sourcePlant: existing?.sourcePlant ?? row.sourcePlant,
    });
  };

  // Build pegging lookup supporting all canonical keys (`planned_order_id`, `supply_doc_id`, `supply_ref`, `supply_id`)
  const pegBySupply = new Map<string, { target: string; qty: string }>();
  for (const link of peggingLinks) {
    const supplyId = String(
      link.planned_order_id ?? link.supply_doc_id ?? link.supply_ref ?? link.supply_id ?? "",
    );
    const demandId = String(link.root_demand_id ?? link.demand_id ?? "");
    const qty = String(link.pegged_qty ?? link.quantity ?? "");
    if (supplyId && demandId) {
      const prev = pegBySupply.get(supplyId);
      if (!prev) {
        pegBySupply.set(supplyId, { target: demandId, qty });
      } else if (!prev.target.includes(demandId)) {
        pegBySupply.set(supplyId, { target: `${prev.target}, ${demandId}`, qty: prev.qty });
      }
    }
  }

  const normalizedExceptions: LiveMrpExceptionRow[] = rawExceptions.map((exc, idx) => {
    const ref = String(exc.reference_id ?? exc.order_id ?? exc.id ?? `EXC-${idx + 1}`);
    const partId = String(exc.part_id ?? "");
    const plant = String(exc.plant ?? "");
    const kind = String(exc.kind ?? "exception");
    const date = String(exc.date ?? exc.due_date ?? "");
    const codeRef = kind.trim() ? `${kind.trim()}:${ref.trim()}` : ref.trim();
    const triageKey = plant.trim() ? `${plant.trim()}:${codeRef}` : codeRef;
    return {
      key: `${partId}|${plant}|${kind}|${ref}|${date}`,
      triageKey,
      partId,
      plant,
      kind,
      sapGroup: Number(exc.sap_exception_group ?? 0),
      referenceId: ref,
      date,
      recommendedDate: exc.recommended_date ? String(exc.recommended_date) : undefined,
      qty: String(exc.qty ?? exc.shortage_qty ?? "0"),
      message: String(exc.message ?? kind),
    };
  });

  const excByRefAndPart = new Map<string, LiveMrpExceptionRow>();
  for (const exc of normalizedExceptions) {
    if (exc.plant) {
      excByRefAndPart.set(`${exc.plant}::${exc.partId}::${exc.referenceId}`, exc);
    }
    excByRefAndPart.set(`${exc.partId}::${exc.referenceId}`, exc);
  }

  // Case 1: Explicit flat `raw.rows` (compat)
  if (Array.isArray(raw.rows)) {
    const rows = (raw.rows as Array<Record<string, unknown>>).map((r, idx) => ({
      id: String(r.id ?? `md04-${idx}`),
      date: String(r.date ?? r.due_date ?? ""),
      plant: String(r.plant ?? "US-01"),
      partId: String(r.part_id ?? r.partId ?? ""),
      mrpElement: String(r.mrp_element ?? r.mrpElement ?? "PlannedOrder"),
      docRef: String(r.doc_ref ?? r.docRef ?? r.id ?? ""),
      deltaQty: Number(r.delta_qty ?? r.deltaQty ?? r.qty ?? 0),
      projectedAvail: Number(r.projected_avail ?? r.projectedAvail ?? 0),
      peggedTo: String(r.pegged_to ?? r.peggedTo ?? "—"),
      exception: r.exception ? String(r.exception) : null,
      plannedOrderKind: r.planned_order_kind
        ? parsePlannedOrderKind(r.planned_order_kind).kind
        : undefined,
    }));
    for (const row of rows) recordPlannedOrderRow(row);
    return { rows, exceptions: normalizedExceptions, plannedOrderById };
  }

  // Case 2: Real Rust `mrp.md04_by_key` (serialized as `Array<{ key, value }>` or Record) or `mrp.md04`
  const md04Lists: Array<Record<string, unknown>> = [];
  if (Array.isArray(mrp.md04_by_key)) {
    for (const entry of mrp.md04_by_key as Array<Record<string, unknown>>) {
      const val = entry?.value;
      if (val && typeof val === "object") md04Lists.push(val as Record<string, unknown>);
    }
  } else if (mrp.md04_by_key && typeof mrp.md04_by_key === "object") {
    for (const val of Object.values(mrp.md04_by_key as Record<string, unknown>)) {
      if (val && typeof val === "object") md04Lists.push(val as Record<string, unknown>);
    }
  } else if (mrp.md04 && typeof mrp.md04 === "object") {
    for (const val of Object.values(mrp.md04 as Record<string, unknown>)) {
      if (val && typeof val === "object") md04Lists.push(val as Record<string, unknown>);
    }
  }

  const rows: PlanningMd04Row[] = [];
  if (md04Lists.length > 0) {
    for (const list of md04Lists) {
      const partId = String(list.part_id ?? "");
      const plant = String(list.plant ?? "");
      const segment = formatSegmentLabel(list.segment);
      const controller = list.mrp_controller ? String(list.mrp_controller) : undefined;
      const listRows = Array.isArray(list.rows) ? (list.rows as Array<Record<string, unknown>>) : [];
      listRows.forEach((r, idx) => {
        const refId = String(r.reference_id ?? `${partId}-${idx}`);
        const isSubcon = subconById.has(refId);
        const decoded = decodeMd04ElementKind(r.kind, isSubcon);
        const peg = pegBySupply.get(refId);
        const matchedExc =
          (plant ? excByRefAndPart.get(`${plant}::${partId}::${refId}`) : undefined) ??
          excByRefAndPart.get(`${partId}::${refId}`);
        const excKinds = Array.isArray(r.exception_kinds)
          ? (r.exception_kinds as unknown[]).map((k) => String(k).toUpperCase())
          : [];
        const exceptionLabel = matchedExc
          ? matchedExc.message
          : excKinds.length > 0
            ? excKinds.join(", ")
            : null;
        rows.push({
          id: `md04-${plant}-${partId}-${segment}-${refId}-${idx}`,
          date: String(r.date ?? ""),
          plant,
          partId,
          mrpElement: decoded.label,
          docRef: refId,
          deltaQty: parseDecimal(String(r.change_qty ?? "0")),
          projectedAvail: parseDecimal(String(r.available_qty ?? "0")),
          peggedTo: peg
            ? peg.qty
              ? `${peg.target} (${peg.qty})`
              : peg.target
            : segment !== "Unrestricted"
              ? segment
              : "—",
          exception: exceptionLabel,
          plannedOrderKind: decoded.plannedOrderKind,
          sourcePlant: decoded.sourcePlant,
          vendorId: subconById.get(refId),
          firmed: firmedSet.has(refId),
          segment,
          mrpController: controller,
          exceptionCode: matchedExc?.kind,
          recommendedDate: matchedExc?.recommendedDate,
        });
      });
    }
    for (const row of rows) recordPlannedOrderRow(row);
    return { rows, exceptions: normalizedExceptions, plannedOrderById };
  }

  // Case 3: Fallback from `planned_orders` + `exceptions` if `md04_by_key` absent
  if (plannedOrders.length > 0 || normalizedExceptions.length > 0) {
    for (const po of plannedOrders) {
      const id = String(po.id ?? `PLO-${rows.length + 1}`);
      const qty = parseDecimal(String(po.qty ?? "0"));
      const parsedKind = parsePlannedOrderKind(po.kind, subconById.has(id));
      const peg = pegBySupply.get(id);
      rows.push({
        id: `plo-${id}`,
        date: String(po.due_date ?? po.start_date ?? ""),
        plant: String(po.plant ?? ""),
        partId: String(po.part_id ?? ""),
        mrpElement: "PlannedOrder",
        docRef: id,
        deltaQty: qty,
        projectedAvail: qty,
        peggedTo: peg ? peg.target : "MRP Net Req",
        exception: null,
        plannedOrderKind: parsedKind.kind,
        sourcePlant: parsedKind.sourcePlant,
        vendorId: subconById.get(id),
        firmed: firmedSet.has(id),
      });
    }
    for (const exc of normalizedExceptions) {
      const qtyNum = parseDecimal(exc.qty);
      rows.push({
        id: `exc-${exc.referenceId}-${rows.length}`,
        date: exc.date,
        plant: exc.plant,
        partId: exc.partId,
        mrpElement: "Exception",
        docRef: exc.referenceId,
        deltaQty: -Math.abs(qtyNum),
        projectedAvail: -Math.abs(qtyNum),
        peggedTo: exc.message,
        exception: exc.message,
        exceptionCode: exc.kind,
        recommendedDate: exc.recommendedDate,
      });
    }
    return { rows, exceptions: normalizedExceptions, plannedOrderById };
  }

  // Live API returned `{}` or empty MRP run
  if ("mrp" in raw || "planning_date" in raw || "planned_orders" in mrp) {
    return { rows: [], exceptions: [], plannedOrderById };
  }
  return null;
}

function extractLiveMd07Cockpit(raw: Record<string, unknown> | undefined): {
  rows: Md07CockpitRow[];
  planningDate: string;
  criticalCount: number;
  warningCount: number;
  healthyCount: number;
  totalPlannedOrders: number;
  totalConvertiblePr: number;
  totalConvertibleWo: number;
  totalConvertibleSto: number;
} | null {
  if (!raw || typeof raw !== "object") return null;
  const cockpit = (raw.cockpit && typeof raw.cockpit === "object" ? raw.cockpit : raw) as Record<
    string,
    unknown
  >;
  if (!Array.isArray(cockpit.rows)) return null;

  const rows: Md07CockpitRow[] = (cockpit.rows as Array<Record<string, unknown>>).map((row, idx) => {
    const partId = String(row.part_id ?? "");
    const plantId = String(row.plant_id ?? row.plant ?? "");
    const segment = formatSegmentLabel(row.segment);
    const rawPriority = String(row.action_priority ?? row.severity ?? "healthy").toLowerCase();
    const actionPriority: Md07CockpitRow["actionPriority"] =
      rawPriority === "critical"
        ? "critical"
        : rawPriority === "warning" || rawPriority === "warn"
          ? "warning"
          : "healthy";

    const groupCounts: Record<number, number> = {};
    if (row.exception_group_counts && typeof row.exception_group_counts === "object") {
      for (const [k, v] of Object.entries(row.exception_group_counts as Record<string, unknown>)) {
        const gNum = Number(k);
        const cnt = Number(v ?? 0);
        if (Number.isFinite(gNum) && cnt > 0) groupCounts[gNum] = cnt;
      }
    }

    const totalExceptions =
      row.total_exceptions !== undefined
        ? Number(row.total_exceptions)
        : Object.values(groupCounts).reduce((a, b) => a + b, 0);

    const rawStoIds = Array.isArray(row.convertible_sto_order_ids)
      ? (row.convertible_sto_order_ids as unknown[]).map(String)
      : [];
    const stoIdSet = new Set(rawStoIds);
    const rawPrIds = Array.isArray(row.convertible_pr_order_ids)
      ? (row.convertible_pr_order_ids as unknown[]).map(String).filter((id) => !stoIdSet.has(id))
      : [];
    const transferOrderCount =
      row.transfer_order_count !== undefined && row.transfer_order_count !== null
        ? Number(row.transfer_order_count)
        : rawStoIds.length;

    return {
      id: `md07-${plantId}-${partId}-${segment}-${idx}`,
      partId,
      plantId,
      segment,
      mrpController: String(row.mrp_controller ?? "—"),
      llc: Number(row.llc ?? 0),
      onHand: parseDecimal(String(row.on_hand ?? "0")),
      safetyStock: parseDecimal(String(row.safety_stock ?? "0")),
      totalDemand: parseDecimal(String(row.total_demand ?? "0")),
      totalScheduledReceipts: parseDecimal(String(row.total_scheduled_receipts ?? "0")),
      totalPlannedOrderQty: parseDecimal(String(row.total_planned_order_qty ?? "0")),
      daysOfSupply:
        row.days_of_supply !== undefined && row.days_of_supply !== null
          ? String(row.days_of_supply)
          : null,
      receiptDaysOfSupply:
        row.receipt_days_of_supply !== undefined && row.receipt_days_of_supply !== null
          ? String(row.receipt_days_of_supply)
          : null,
      exceptionGroupCounts: groupCounts,
      totalExceptions,
      plannedOrdersCount: Number(row.planned_orders_count ?? row.open_planned_orders ?? 0),
      firmedOrdersCount: Number(row.firmed_orders_count ?? 0),
      convertiblePrOrderIds: rawPrIds,
      convertibleWoOrderIds: Array.isArray(row.convertible_wo_order_ids)
        ? (row.convertible_wo_order_ids as unknown[]).map(String)
        : [],
      convertibleStoOrderIds: rawStoIds,
      transferOrderCount,
      actionPriority,
    };
  });

  return {
    rows,
    planningDate: String(cockpit.planning_date ?? ""),
    criticalCount: Number(
      cockpit.critical_count ?? rows.filter((r) => r.actionPriority === "critical").length,
    ),
    warningCount: Number(
      cockpit.warning_count ?? rows.filter((r) => r.actionPriority === "warning").length,
    ),
    healthyCount: Number(
      cockpit.healthy_count ?? rows.filter((r) => r.actionPriority === "healthy").length,
    ),
    totalPlannedOrders: Number(
      cockpit.total_planned_orders ?? rows.reduce((acc, r) => acc + r.plannedOrdersCount, 0),
    ),
    totalConvertiblePr: Number(
      cockpit.total_convertible_pr_orders ??
        rows.reduce((acc, r) => acc + r.convertiblePrOrderIds.length, 0),
    ),
    totalConvertibleWo: Number(
      cockpit.total_convertible_wo_orders ??
        rows.reduce((acc, r) => acc + r.convertibleWoOrderIds.length, 0),
    ),
    totalConvertibleSto: Number(
      cockpit.total_convertible_sto_orders ??
        cockpit.transfer_order_count ??
        rows.reduce((acc, r) => acc + Math.max(r.convertibleStoOrderIds.length, r.transferOrderCount), 0),
    ),
  };
}

function extractLiveCm25Board(
  cm25Raw: Record<string, unknown> | undefined,
  breakdownsRaw: Array<Record<string, unknown>> | undefined,
  fallbackOutagesRaw: unknown,
): Cm25WorkCenterRow[] {
  const byWc = new Map<string, Cm25WorkCenterRow>();
  const bottleneckIds = new Set<string>();

  if (cm25Raw && Array.isArray(cm25Raw.bottleneck_work_centers)) {
    for (const b of cm25Raw.bottleneck_work_centers as Array<unknown>) {
      if (typeof b === "string") bottleneckIds.add(b);
      else if (b && typeof b === "object") {
        const obj = b as Record<string, unknown>;
        const id = String(obj.work_center_id ?? obj.id ?? "");
        if (id) bottleneckIds.add(id);
      }
    }
  }

  const ensureWc = (wcId: string, name?: string, plant?: string, utilPct?: number, capMin?: number) => {
    const existing = byWc.get(wcId);
    if (existing) {
      if (plant && plant.trim() && existing.plant === "PLANT") {
        existing.plant = plant.trim();
      }
      if (utilPct !== undefined && utilPct > existing.utilizationPct) {
        existing.utilizationPct = Math.round(utilPct);
      }
      if (bottleneckIds.has(wcId)) existing.isBottleneck = true;
      return existing;
    }
    const created: Cm25WorkCenterRow = {
      workCenterId: wcId,
      name: name && name.trim() ? name : wcId,
      plant: plant && plant.trim() ? plant : "PLANT",
      utilizationPct: Math.round(utilPct ?? 0),
      isBottleneck: bottleneckIds.has(wcId) || (utilPct ?? 0) >= 90,
      dailyCapacityMinutes: capMin,
      bars: [],
    };
    byWc.set(wcId, created);
    return created;
  };

  if (cm25Raw && Array.isArray(cm25Raw.work_centers)) {
    for (const wc of cm25Raw.work_centers as Array<Record<string, unknown>>) {
      const wcId = String(wc.work_center_id ?? wc.id ?? wc.code ?? "");
      if (!wcId) continue;
      const peakFinite =
        wc.peak_finite_load_pct !== undefined && wc.peak_finite_load_pct !== null
          ? parseDecimal(String(wc.peak_finite_load_pct))
          : undefined;
      const avgFinite =
        wc.avg_finite_utilization_pct !== undefined && wc.avg_finite_utilization_pct !== null
          ? parseDecimal(String(wc.avg_finite_utilization_pct))
          : undefined;
      const peakUnconstrained =
        wc.peak_unconstrained_load_pct !== undefined && wc.peak_unconstrained_load_pct !== null
          ? parseDecimal(String(wc.peak_unconstrained_load_pct))
          : undefined;
      const fallbackUtil =
        wc.utilization_pct !== undefined && wc.utilization_pct !== null
          ? parseDecimal(String(wc.utilization_pct))
          : wc.peak_utilization_pct !== undefined && wc.peak_utilization_pct !== null
            ? parseDecimal(String(wc.peak_utilization_pct))
            : 0;
      const resolvedUtil = peakFinite ?? avgFinite ?? peakUnconstrained ?? fallbackUtil;
      const row = ensureWc(
        wcId,
        String(wc.name ?? wcId),
        String(wc.plant_id ?? wc.plant ?? ""),
        resolvedUtil,
        wc.daily_capacity_minutes !== undefined ? Number(wc.daily_capacity_minutes) : undefined,
      );
      if (avgFinite !== undefined) row.avgUtilizationPct = Math.round(avgFinite);
      if (peakUnconstrained !== undefined) row.peakUnconstrainedPct = Math.round(peakUnconstrained);
    }
  }

  const scheduledOps =
    cm25Raw && Array.isArray(cm25Raw.scheduled_operations)
      ? (cm25Raw.scheduled_operations as Array<Record<string, unknown>>)
      : [];

  scheduledOps.forEach((op, idx) => {
    const wcId = String(op.work_center_id ?? op.work_center ?? "WC-UNASSIGNED");
    const wc = ensureWc(
      wcId,
      String(op.work_center_name ?? wcId),
      String(op.plant_id ?? op.plant ?? ""),
      op.utilization_pct !== undefined ? parseDecimal(String(op.utilization_pct)) : undefined,
    );
    const woId = op.work_order_id
      ? String(op.work_order_id)
      : op.is_firm_work_order && op.order_id
        ? String(op.order_id)
        : undefined;
    const ploId = op.planned_order_id
      ? String(op.planned_order_id)
      : !op.is_firm_work_order && op.order_id
        ? String(op.order_id)
        : undefined;
    const opSeq = op.op_seq !== undefined ? Number(op.op_seq) : op.seq !== undefined ? Number(op.seq) : 10;
    const docId = woId ?? ploId ?? String(op.order_id ?? op.id ?? `OP-${idx + 1}`);
    const partId = String(op.part_id ?? op.item_id ?? "");
    const startDate = String(op.start_date ?? op.scheduled_start ?? "");
    const dueDate = String(op.due_date ?? op.end_date ?? op.scheduled_end ?? "");
    const durationMin = Number(op.duration_minutes ?? op.total_minutes ?? op.load_minutes ?? op.active_minutes ?? 0);
    const priority = typeof op.priority === "string" ? op.priority : undefined;
    const rawRank =
      op.priority_rank !== undefined && op.priority_rank !== null && Number.isFinite(Number(op.priority_rank))
        ? Number(op.priority_rank)
        : undefined;
    const isRush = Boolean(op.is_rush) || rawRank === 0 || priority?.toLowerCase() === "rush";
    const priorityRank =
      rawRank !== undefined ? rawRank : isRush ? 0 : priority?.toLowerCase() === "high" ? 1 : 2;
    const onTime = typeof op.on_time === "boolean" ? op.on_time : undefined;
    const delayDays =
      op.delay_days !== undefined && op.delay_days !== null && Number.isFinite(Number(op.delay_days))
        ? Number(op.delay_days)
        : undefined;
    const ctpDate = typeof op.ctp_date === "string" && op.ctp_date.trim() ? op.ctp_date.trim() : undefined;
    const barIndex = wc.bars.filter((b) => b.kind === "job").length;
    const startPct = Math.min(72, 4 + barIndex * 22);
    const widthPct = Math.max(14, Math.min(34, durationMin > 0 ? Math.round(durationMin / 20) : 20));
    wc.bars.push({
      id: `${docId}-op${opSeq}-${idx}`,
      label: `${docId} · Op${opSeq}${partId ? ` (${partId})` : ""}`,
      startPct,
      widthPct,
      kind: "job",
      detail: `${startDate || "TBD"} → ${dueDate || "TBD"}${durationMin > 0 ? ` · ${durationMin} min` : ""}${
        priorityRank === 0 ? " · RUSH" : priorityRank === 1 ? " · HIGH" : ""
      }`,
      workOrderId: woId,
      plannedOrderId: ploId,
      plant: String(op.plant_id ?? op.plant ?? wc.plant ?? "").trim() || undefined,
      opSeq,
      startDate,
      dueDate,
      priority,
      priorityRank,
      isRush,
      onTime,
      delayDays,
      ctpDate,
    });
  });

  const combinedOutages: Array<Record<string, unknown>> = [];
  const seenOutageIds = new Set<string>();
  const pushOutage = (o: Record<string, unknown>) => {
    const id = String(o.outage_id ?? o.order_id ?? o.id ?? "");
    if (id && seenOutageIds.has(id)) return;
    if (id) seenOutageIds.add(id);
    combinedOutages.push(o);
  };

  if (Array.isArray(breakdownsRaw)) {
    for (const b of breakdownsRaw) {
      if (b.active === false || String(b.status ?? "").toLowerCase() === "resolved") continue;
      pushOutage(b);
    }
  }
  if (cm25Raw && Array.isArray(cm25Raw.pm_outages)) {
    for (const o of cm25Raw.pm_outages as Array<Record<string, unknown>>) pushOutage(o);
  }
  if (Array.isArray(fallbackOutagesRaw)) {
    for (const o of fallbackOutagesRaw as Array<Record<string, unknown>>) pushOutage(o);
  }

  combinedOutages.forEach((outage, idx) => {
    const wcId = String(outage.work_center_id ?? `WC-${idx + 1}`);
    const wc = ensureWc(
      wcId,
      String(outage.work_center_name ?? wcId),
      String(outage.plant ?? outage.plant_id ?? ""),
      100,
    );
    const outageId = String(outage.outage_id ?? outage.order_id ?? outage.id ?? `PM-BD-${idx + 1}`);
    let parsedPayload: Record<string, unknown> = {};
    if (typeof outage.payload_json === "string" && outage.payload_json.trim().startsWith("{")) {
      try {
        const parsed = JSON.parse(outage.payload_json);
        if (parsed && typeof parsed === "object") parsedPayload = parsed as Record<string, unknown>;
      } catch {
        // ignore malformed payload_json
      }
    }
    const innerPayload =
      parsedPayload.order && typeof parsedPayload.order === "object"
        ? (parsedPayload.order as Record<string, unknown>)
        : parsedPayload;
    const desc = String(
      outage.description ??
        outage.reason ??
        outage.failure_mode ??
        innerPayload.description ??
        innerPayload.symptom ??
        innerPayload.reason ??
        innerPayload.failure_mode ??
        parsedPayload.description ??
        parsedPayload.symptom ??
        parsedPayload.reason ??
        parsedPayload.failure_mode ??
        "Maintenance Outage",
    );
    const start = String(
      outage.scheduled_start ??
        outage.start_date ??
        innerPayload.scheduled_start ??
        innerPayload.start_date ??
        "",
    );
    const end = String(
      outage.scheduled_end ??
        outage.end_date ??
        innerPayload.scheduled_end ??
        innerPayload.end_date ??
        "",
    );
    const dur =
      outage.duration_hours_str ??
      outage.duration_hours ??
      innerPayload.duration_hours ??
      (outage.estimated_downtime_minutes !== undefined
        ? `${(Number(outage.estimated_downtime_minutes) / 60).toFixed(1)}h`
        : outage.reduced_capacity_minutes !== undefined
          ? `${String(outage.reduced_capacity_minutes)} min`
          : "");
    wc.bars.push({
      id: outageId,
      outageId,
      active: true,
      label: `PM BREAKDOWN: ${desc}`,
      startPct: Math.min(72, 10 + idx * 18),
      widthPct: 24,
      kind: "pm-outage",
      detail: `${start} → ${end}${dur ? ` (${dur})` : ""}`,
      startDate: start,
      dueDate: end,
    });
    wc.utilizationPct = 100;
    wc.isBottleneck = true;
  });

  // Normalize horizontal bar positions across ONE shared calendar date axis across all work centers
  const allDated: Array<{ bar: Cm25Bar; s: number; e: number }> = [];
  for (const wc of byWc.values()) {
    for (const b of wc.bars) {
      const s = b.startDate && /^\d{4}-\d{2}-\d{2}$/.test(b.startDate) ? Date.parse(`${b.startDate}T00:00:00Z`) : NaN;
      const e = b.dueDate && /^\d{4}-\d{2}-\d{2}$/.test(b.dueDate) ? Date.parse(`${b.dueDate}T00:00:00Z`) : NaN;
      if (Number.isFinite(s) && Number.isFinite(e)) {
        allDated.push({ bar: b, s, e: Math.max(e, s) });
      }
    }
  }
  if (allDated.length > 0) {
    const minMs = Math.min(...allDated.map((d) => d.s));
    const maxMs = Math.max(...allDated.map((d) => d.e + 86_400_000));
    const spanMs = Math.max(86_400_000, maxMs - minMs);
    for (const item of allDated) {
      const left = ((item.s - minMs) / spanMs) * 100;
      const durMs = Math.max(86_400_000, item.e - item.s + 86_400_000);
      const width = Math.max(6, Math.min(100 - left, (durMs / spanMs) * 100));
      item.bar.startPct = Math.round(left * 10) / 10;
      item.bar.widthPct = Math.round(width * 10) / 10;
    }
  }

  return Array.from(byWc.values());
}

function mapDemoCm25(
  rows: DemoCm25WorkCenter[],
  rushOverrides: Record<string, boolean> = {},
): Cm25WorkCenterRow[] {
  return rows.map((r) => ({
    ...r,
    isBottleneck: r.utilizationPct >= 95,
    bars: r.bars.map((b) => {
      const woId = b.kind === "job" ? b.id : undefined;
      const hasOverride = woId !== undefined && woId in rushOverrides;
      const isRush = hasOverride ? rushOverrides[woId] : false;
      return {
        ...b,
        workOrderId: woId,
        isRush,
        priority: isRush ? "rush" : "normal",
        priorityRank: isRush ? 0 : 2,
        outageId: b.kind === "pm-outage" ? b.id : undefined,
        active: b.kind === "pm-outage",
      };
    }),
  }));
}

function mapDemoMd04(rows: DemoMd04Row[]): PlanningMd04Row[] {
  return rows.map((r) => ({
    ...r,
    plannedOrderKind: r.mrpElement === "PlannedOrder" ? "make" : undefined,
  }));
}

export function PlanningApsView() {
  const {
    activeTenant,
    activeTenantObj,
    activeTenantProfile,
    hanaMeta,
    isLiveServerConnected,
    liveAuthenticated,
    navigate,
    inspect,
    pushToast,
    reportApiError,
  } = useAppState();
  const queryClient = useQueryClient();

  const activeCompany = activeTenantObj?.companies?.[0] ?? "US01";
  const isOfflineBkq = !isLiveServerConnected && isHanaSandboxTenant(activeTenant);
  const profileConfig = useMemo(
    () =>
      getProfileConfig(activeTenantProfile, {
        isLive: isLiveServerConnected,
        hasHanaSandbox: hanaMeta.active,
        isOfflineHanaTenant: isHanaSandboxTenant(activeTenant),
      }),
    [activeTenantProfile, isLiveServerConnected, hanaMeta.active, activeTenant],
  );

  const [showSapCodes] = useShowSapCodes();
  const caps = useCapabilities();
  const canPlan = !isLiveServerConnected || caps.can_edit_planning_params;
  const canReleaseProd = !isLiveServerConnected || caps.can_release_production;
  const canApprovePo = !isLiveServerConnected || caps.can_approve_po;
  const canCreatePo = !isLiveServerConnected || caps.can_approve_po || caps.can_manage_procurement;
  const canCreateDraftPo =
    !isLiveServerConnected || caps.can_create_draft_po || caps.can_approve_po || caps.can_manage_procurement;
  const canCreateReq =
    !isLiveServerConnected || caps.can_create_requisition || caps.can_edit_planning_params;
  const canExpediteTransfer =
    !isLiveServerConnected ||
    caps.can_edit_planning_params ||
    caps.can_post_stock ||
    caps.can_manage_procurement;
  const [omduStatusByRef, setOmduStatusByRef] = useState<Record<string, string>>({});
  const [expeditingTransferKey, setExpeditingTransferKey] = useState<string | null>(null);

  const shouldDefaultHana = isOfflineBkq || (isLiveServerConnected && hanaMeta.active);

  const [subtab, setSubtab] = useState<"cm25" | "md04" | "md07" | "whatif" | "hana-mrp">(
    shouldDefaultHana ? "hana-mrp" : "md07",
  );
  const [selectedId, setSelectedId] = useState<string | null>(null);
  const [convertedOrders, setConvertedOrders] = useState<Set<string>>(new Set());
  const [selectedPloIds, setSelectedPloIds] = useState<Set<string>>(new Set());
  const [md07Sort, setMd07Sort] = useState<{ key: Md07SortKey; dir: "asc" | "desc" } | null>(null);
  const [md04Sort, setMd04Sort] = useState<{ key: Md04SortKey; dir: "asc" | "desc" } | null>(null);

  // Live MRP filter & Run controls
  const [plantFilter, setPlantFilter] = useState<string>("");
  const [controllerFilter, setControllerFilter] = useState<string>("");
  const [partFilter, setPartFilter] = useState<string>("");
  const [showAllMd07PlannedOrders, setShowAllMd07PlannedOrders] = useState(false);
  const [planningDate, setPlanningDate] = useState<string>(todayIsoDate);
  const effectivePlanDate = /^\d{4}-\d{2}-\d{2}$/.test(planningDate) ? planningDate : todayIsoDate();
  const [mrpRunMode, setMrpRunMode] = useState<"regenerative" | "netch">("regenerative");
  const [runningMrp, setRunningMrp] = useState(false);

  // HANA plant and as-of date selectors
  const [hanaPlant, setHanaPlant] = useState<string>("");
  const [hanaAsOf, setHanaAsOf] = useState<string>("");

  // Pegging drawer
  const [peggingDocId, setPeggingDocId] = useState<string | null>(null);

  // PM Breakdown & CM25 Dispatch drawers
  const [breakdownDrawerOpen, setBreakdownDrawerOpen] = useState(false);
  const [bdWorkCenter, setBdWorkCenter] = useState("");
  const [bdEquipmentId, setBdEquipmentId] = useState("");
  const [bdDescription, setBdDescription] = useState("");
  const [bdFailureMode, setBdFailureMode] = useState("Spindle / Mechanical");
  const [bdStartDate, setBdStartDate] = useState(todayIsoDate);
  const [bdEndDate, setBdEndDate] = useState(() => addDaysIso(todayIsoDate(), 1));
  const [bdDurationHrs, setBdDurationHrs] = useState("8");
  const [bdWaitingParts, setBdWaitingParts] = useState(false);
  const [submittingBreakdown, setSubmittingBreakdown] = useState(false);

  const [dispatchTarget, setDispatchTarget] = useState<{
    workOrderId?: string;
    plannedOrderId?: string;
    opSeq: number;
    currentWc: string;
    plantId: string;
    startDate: string;
    dueDate: string;
  } | null>(null);
  const [dispatchAltWc, setDispatchAltWc] = useState("");
  const [dispatchStartDate, setDispatchStartDate] = useState("");
  const [dispatchDueDate, setDispatchDueDate] = useState("");
  const [submittingDispatch, setSubmittingDispatch] = useState(false);
  const [togglingRushWoId, setTogglingRushWoId] = useState<string | null>(null);
  const [previewRushOverrides, setPreviewRushOverrides] = useState<Record<string, boolean>>({});

  // Split Planned Order modal state (`POST /mrp/planned-orders/{id}/split`)
  const [splittingRow, setSplittingRow] = useState<PlanningMd04Row | null>(null);
  const [splitQty, setSplitQty] = useState("");
  const [splitSecondDueDate, setSplitSecondDueDate] = useState("");
  const [submittingSplit, setSubmittingSplit] = useState(false);

  // Shortage Analyzer modal state (`POST /analyzers/shortage`)
  const [shortageAnalyzerOpen, setShortageAnalyzerOpen] = useState(false);

  // What-If simulator parameters
  const [demandDeltaPct, setDemandDeltaPct] = useState(25);
  const [extraOutageHrs, setExtraOutageHrs] = useState(6);
  const [leadTimeSpikeDays, setLeadTimeSpikeDays] = useState(0);
  const [whatIfPartId, setWhatIfPartId] = useState("");
  const [whatIfWorkCenterId, setWhatIfWorkCenterId] = useState("");
  const [whatIfResult, setWhatIfResult] = useState<WhatIfResultState | null>(null);
  const [simRunning, setSimRunning] = useState(false);

  const applyPlanningNavHints = () => {
    const rawTab = consumeNavHint("bomcad.planning.tab");
    if (rawTab === "md04") setSubtab("md04");
    else if (rawTab === "md07") setSubtab("md07");
    else if (rawTab === "cm25") setSubtab("cm25");
    else if (rawTab === "what-if" || rawTab === "whatif") setSubtab("whatif");
    return Boolean(rawTab);
  };

  useNavHintListener(() => {
    applyPlanningNavHints();
  });

  const mountedTenantKeyRef = useRef<string | null>(null);
  useEffect(() => {
    const wantHana =
      (!isLiveServerConnected && isHanaSandboxTenant(activeTenant)) ||
      (isLiveServerConnected && hanaMeta.active);
    const key = `${activeTenant}|${wantHana ? "1" : "0"}|${hanaMeta.asOfDate || ""}`;
    if (mountedTenantKeyRef.current === null) {
      mountedTenantKeyRef.current = key;
      setHanaAsOf(hanaMeta.asOfDate || "");
      return;
    }
    if (mountedTenantKeyRef.current === key) return;
    mountedTenantKeyRef.current = key;

    const consumed = applyPlanningNavHints();
    if (!consumed) {
      setSubtab(wantHana ? "hana-mrp" : "md07");
    }
    setPlantFilter("");
    setControllerFilter("");
    setPartFilter("");
    setShowAllMd07PlannedOrders(false);
    setHanaPlant("");
    setHanaAsOf(hanaMeta.asOfDate || "");
    setSelectedPloIds(new Set());
    setConvertedOrders(new Set());
  }, [activeTenant, isLiveServerConnected, hanaMeta.active, hanaMeta.asOfDate]);

  useEffect(() => {
    if (subtab === "hana-mrp" && !profileConfig.showHanaTabs) {
      setSubtab("md07");
    }
  }, [subtab, profileConfig.showHanaTabs]);

  // Live Queries
  const plantsQuery = useQuery({
    queryKey: ["master-plants", activeTenant],
    queryFn: () => bomcadApi.listMaster(activeTenant, "plants", { company: activeCompany }),
    enabled: liveAuthenticated && subtab !== "hana-mrp",
    retry: false,
  });

  const itemsQuery = useQuery({
    queryKey: ["master", activeTenant, "items"],
    queryFn: () => bomcadApi.listMaster(activeTenant, "items", { include_archived: false }),
    enabled: liveAuthenticated && subtab !== "hana-mrp",
    retry: false,
  });

  const md04Query = useQuery({
    queryKey: ["mrp-md04", activeTenant, plantFilter, planningDate],
    queryFn: () =>
      bomcadApi.getMd04(activeTenant, {
        company: activeCompany,
        plant: plantFilter || undefined,
        planning_date: planningDate || undefined,
      }),
    enabled: liveAuthenticated && subtab !== "hana-mrp",
    retry: false,
  });

  const md07Query = useQuery({
    queryKey: ["mrp-md07", activeTenant, plantFilter, controllerFilter, planningDate],
    queryFn: () =>
      bomcadApi.getMd07(activeTenant, {
        company: activeCompany,
        plant: plantFilter || undefined,
        controller: controllerFilter || undefined,
        planning_date: planningDate || undefined,
      }),
    enabled: liveAuthenticated && subtab !== "hana-mrp",
    retry: false,
  });

  const cm25Query = useQuery({
    queryKey: ["mrp-cm25", activeTenant, plantFilter, planningDate],
    queryFn: () =>
      bomcadApi.getMrpCm25(activeTenant, {
        company: activeCompany,
        plant: plantFilter || undefined,
        planning_date: planningDate || undefined,
      }),
    enabled: liveAuthenticated && (subtab === "cm25" || subtab === "whatif"),
    retry: false,
  });

  const breakdownsQuery = useQuery({
    queryKey: ["breakdowns", activeTenant, plantFilter],
    queryFn: () =>
      bomcadApi.listBreakdowns(activeTenant, {
        company: activeCompany,
        plant: plantFilter || undefined,
      }),
    enabled: liveAuthenticated && subtab === "cm25",
    retry: false,
  });

  const triageQuery = useQuery({
    queryKey: ["mrp-exception-triage", activeTenant, plantFilter],
    queryFn: () =>
      bomcadApi.listMrpExceptionTriage(activeTenant, {
        company: activeCompany,
        plant: plantFilter || undefined,
      }),
    enabled: liveAuthenticated && subtab === "md07",
    retry: false,
  });

  const purchaseOrdersQuery = useQuery({
    queryKey: ["master", activeTenant, "purchase-orders"],
    queryFn: () =>
      bomcadApi.listMaster(activeTenant, "purchase-orders", { include_archived: false }),
    enabled: liveAuthenticated && subtab === "md07",
    retry: false,
  });

  const poStatusById = useMemo(() => {
    const map = new Map<string, string>();
    for (const entry of purchaseOrdersQuery.data?.items ?? []) {
      if (entry.archived) continue;
      const data = (entry.data ?? {}) as Record<string, unknown>;
      const id = String(data.id ?? entry.id ?? "").trim();
      const status = String(data.status ?? "").trim().toLowerCase();
      if (id && status) {
        map.set(id.toUpperCase(), status);
      }
    }
    return map;
  }, [purchaseOrdersQuery.data]);

  const peggingQuery = useQuery({
    queryKey: ["mrp-pegging", activeTenant, peggingDocId],
    queryFn: () => bomcadApi.getMrpPegging(activeTenant, peggingDocId!, { company: activeCompany }),
    enabled: liveAuthenticated && Boolean(peggingDocId),
    retry: false,
  });

  // Live HANA queries
  const hanaMrpQuery = useQuery({
    queryKey: ["hana-mrp-plan", activeTenant, hanaPlant, hanaAsOf],
    queryFn: () =>
      bomcadApi.getHanaMrpPlan(activeTenant, {
        plant: hanaPlant || undefined,
        as_of: hanaAsOf || undefined,
      }),
    enabled: liveAuthenticated && subtab === "hana-mrp",
    retry: false,
  });

  const hanaProcureQuery = useQuery({
    queryKey: ["hana-procure-orders", activeTenant],
    queryFn: () => bomcadApi.getHanaProcureOrders(activeTenant),
    enabled: liveAuthenticated && subtab === "hana-mrp",
    retry: false,
  });

  const hanaWmPmQmQuery = useQuery({
    queryKey: ["hana-wm-pm-qm", activeTenant, hanaPlant],
    queryFn: () =>
      bomcadApi.getHanaWmPmQm(activeTenant, {
        plant: hanaPlant || undefined,
      }),
    enabled: liveAuthenticated && subtab === "hana-mrp",
    retry: false,
  });

  useQueryErrorToast("Supply & demand", md04Query.error, liveAuthenticated && subtab === "md04");
  useQueryErrorToast("Planning exceptions", md07Query.error, liveAuthenticated && subtab === "md07");
  useQueryErrorToast("HANA MRP explosion query", hanaMrpQuery.error, liveAuthenticated && subtab === "hana-mrp");
  useQueryErrorToast("HANA procurement orders query", hanaProcureQuery.error, liveAuthenticated && subtab === "hana-mrp");

  const availablePlants = useMemo<string[]>(() => {
    const set = new Set<string>();
    const items = plantsQuery.data?.items ?? [];
    for (const item of items) {
      const pid = String((item.data as Record<string, unknown>)?.plant_id ?? item.id ?? "");
      if (pid) set.add(pid);
    }
    const md07 = extractLiveMd07Cockpit(md07Query.data);
    if (md07) {
      for (const r of md07.rows) if (r.plantId) set.add(r.plantId);
    }
    return Array.from(set).sort();
  }, [plantsQuery.data, md07Query.data]);

  const availablePlanners = useMemo<string[]>(() => {
    const set = new Set<string>();
    const md07 = extractLiveMd07Cockpit(md07Query.data);
    if (md07) {
      for (const r of md07.rows) {
        if (r.mrpController && r.mrpController !== "—") set.add(r.mrpController);
      }
    }
    return Array.from(set).sort();
  }, [md07Query.data]);

  const md04Extracted = useMemo(() => extractLiveMd04Rows(md04Query.data), [md04Query.data]);

  const allMd04Rows = useMemo<PlanningMd04Row[]>(() => {
    if (isLiveServerConnected) return md04Extracted?.rows ?? [];
    return mapDemoMd04(DEMO_MD04_ROWS);
  }, [md04Extracted, isLiveServerConnected]);

  const md04Rows = useMemo<PlanningMd04Row[]>(() => {
    if (!partFilter.trim()) return allMd04Rows;
    const needle = partFilter.trim().toLowerCase();
    return allMd04Rows.filter(
      (r) =>
        r.partId.toLowerCase().includes(needle) ||
        r.docRef.toLowerCase().includes(needle) ||
        formatPlanningDocumentLabel(r.docRef).label.toLowerCase().includes(needle) ||
        r.plant.toLowerCase().includes(needle),
    );
  }, [allMd04Rows, partFilter]);

  const partNameById = useMemo(() => {
    const map = new Map<string, string>();
    const items = itemsQuery.data?.items ?? [];
    for (const entry of items) {
      const data = (entry.data ?? {}) as Record<string, unknown>;
      const id = String(data.id ?? entry.id ?? "").trim();
      const name = String(data.name ?? "").trim();
      if (id && name && name !== id) map.set(id, name);
    }
    return map;
  }, [itemsQuery.data]);

  const md04ContextByPartPlant = useMemo(() => {
    const map = new Map<string, { needDate?: string; peggedTo?: string }>();
    for (const r of allMd04Rows) {
      const key = `${r.plant}::${r.partId}`;
      const existing = map.get(key) ?? {};
      const isDemandOrPlan = r.deltaQty < 0 || r.mrpElement === "PlannedOrder";
      if (isDemandOrPlan && r.date && (!existing.needDate || r.date < existing.needDate)) {
        existing.needDate = r.date;
      }
      const peg = (r.peggedTo ?? "").trim();
      if (!existing.peggedTo && peg && peg !== "—" && peg !== "MRP Net Req") {
        existing.peggedTo = peg;
      }
      map.set(key, existing);
    }
    return map;
  }, [allMd04Rows]);

  const peggedByDocRef = useMemo(() => {
    const map = new Map<string, string>();
    for (const r of allMd04Rows) {
      const peg = (r.peggedTo ?? "").trim();
      if (r.docRef && peg && peg !== "—" && peg !== "MRP Net Req" && !map.has(r.docRef)) {
        map.set(r.docRef, peg);
      }
    }
    return map;
  }, [allMd04Rows]);

  const md04OtherPlants = useMemo<Md04OtherPlantRow[]>(() => {
    const raw = md04Query.data?.other_plants_availability;
    if (!Array.isArray(raw)) return [];
    return (raw as Array<Record<string, unknown>>).map((item) => ({
      part_id: String(item.part_id ?? ""),
      plant_id: String(item.plant_id ?? ""),
      plant_name: String(item.plant_name ?? item.plant_id ?? ""),
      unrestricted_qty: String(item.unrestricted_qty ?? "0"),
      quarantined_qty: String(item.quarantined_qty ?? "0"),
      reserved_qty: String(item.reserved_qty ?? "0"),
      in_transit_in_qty: String(item.in_transit_in_qty ?? "0"),
      net_available_qty: String(item.net_available_qty ?? "0"),
      active_plant_id: String(item.active_plant_id ?? plantFilter ?? ""),
      active_plant_shortage_qty: String(item.active_plant_shortage_qty ?? "0"),
      can_cover_shortage: Boolean(item.can_cover_shortage),
      recommended_expedite_qty: String(item.recommended_expedite_qty ?? "0"),
    }));
  }, [md04Query.data, plantFilter]);

  const md04InboundTransfers = useMemo<Md04InboundTransferRow[]>(() => {
    const raw = md04Query.data?.active_inbound_transfers;
    if (!Array.isArray(raw)) return [];
    return (raw as Array<Record<string, unknown>>).map((item) => ({
      sto_id: String(item.sto_id ?? item.transfer_id ?? ""),
      transfer_id: String(item.transfer_id ?? item.sto_id ?? ""),
      part_id: String(item.part_id ?? ""),
      supplying_plant: String(item.supplying_plant ?? item.from_plant_id ?? ""),
      from_plant_id: String(item.from_plant_id ?? item.supplying_plant ?? ""),
      receiving_plant: String(item.receiving_plant ?? item.to_plant_id ?? ""),
      to_plant_id: String(item.to_plant_id ?? item.receiving_plant ?? ""),
      qty_ordered: String(item.qty_ordered ?? "0"),
      qty_in_transit: String(item.qty_in_transit ?? "0"),
      qty_received: String(item.qty_received ?? "0"),
      open_qty: String(item.open_qty ?? "0"),
      due_date: item.due_date ? String(item.due_date) : null,
      status: String(item.status ?? "in_transit"),
      priority: String(item.priority ?? "normal"),
      notes: item.notes ? String(item.notes) : null,
    }));
  }, [md04Query.data]);

  const filteredMd04OtherPlants = useMemo(() => {
    const needle = partFilter.trim().toLowerCase();
    if (!needle) return md04OtherPlants;
    return md04OtherPlants.filter(
      (r) =>
        r.part_id.toLowerCase().includes(needle) ||
        r.plant_id.toLowerCase().includes(needle) ||
        r.active_plant_id.toLowerCase().includes(needle),
    );
  }, [md04OtherPlants, partFilter]);

  const filteredMd04InboundTransfers = useMemo(() => {
    const needle = partFilter.trim().toLowerCase();
    if (!needle) return md04InboundTransfers;
    return md04InboundTransfers.filter(
      (t) =>
        t.part_id.toLowerCase().includes(needle) ||
        t.transfer_id.toLowerCase().includes(needle) ||
        t.from_plant_id.toLowerCase().includes(needle) ||
        t.to_plant_id.toLowerCase().includes(needle),
    );
  }, [md04InboundTransfers, partFilter]);

  const otherPlantsByPart = useMemo(() => {
    const map = new Map<string, Md04OtherPlantRow[]>();
    for (const row of md04OtherPlants) {
      const list = map.get(row.part_id) ?? [];
      list.push(row);
      map.set(row.part_id, list);
    }
    return map;
  }, [md04OtherPlants]);

  const inboundTransfersByPart = useMemo(() => {
    const map = new Map<string, Md04InboundTransferRow[]>();
    for (const t of md04InboundTransfers) {
      const list = map.get(t.part_id) ?? [];
      list.push(t);
      map.set(t.part_id, list);
    }
    return map;
  }, [md04InboundTransfers]);

  const rawLiveExceptions = useMemo<LiveMrpExceptionRow[]>(
    () => md04Extracted?.exceptions ?? [],
    [md04Extracted],
  );

  const negativeStockPartPlants = useMemo(() => {
    const set = new Set<string>();
    for (const exc of rawLiveExceptions) {
      if (isNegativeProjectedStockException(exc)) {
        set.add(`${exc.plant}::${exc.partId}`);
      }
    }
    return set;
  }, [rawLiveExceptions]);

  const liveExceptions = useMemo<LiveMrpExceptionRow[]>(() => {
    return rawLiveExceptions.filter((exc) => {
      const k = exc.kind.toLowerCase();
      if (
        (k.includes("defer") || k.includes("reschedule_out")) &&
        negativeStockPartPlants.has(`${exc.plant}::${exc.partId}`)
      ) {
        return false;
      }
      return true;
    });
  }, [rawLiveExceptions, negativeStockPartPlants]);

  const transferPartPlants = useMemo(() => {
    const set = new Set<string>();
    const items = itemsQuery.data?.items ?? [];
    for (const entry of items) {
      const data = (entry.data ?? {}) as Record<string, unknown>;
      const partId = String(data.id ?? entry.id ?? "").trim();
      const plantMrp =
        data.plant_mrp && typeof data.plant_mrp === "object"
          ? (data.plant_mrp as Record<string, Record<string, unknown>>)
          : null;
      if (!partId || !plantMrp) continue;
      for (const [plantId, cfg] of Object.entries(plantMrp)) {
        const spec = String(cfg?.special_procurement ?? "").trim().toLowerCase();
        if (spec === "40" || spec === "sto_transfer40" || spec.includes("transfer")) {
          set.add(`${plantId}::${partId}`);
        }
      }
    }
    return set;
  }, [itemsQuery.data]);

  const transferPloIdsByPartPlant = useMemo(() => {
    const allIds = new Set<string>();
    const byKey = new Map<string, string[]>();
    for (const r of allMd04Rows) {
      if (r.mrpElement === "PlannedOrder" && r.plannedOrderKind === "transfer" && r.docRef) {
        allIds.add(r.docRef);
        const key = `${r.plant}::${r.partId}`;
        const list = byKey.get(key) ?? [];
        if (!list.includes(r.docRef)) list.push(r.docRef);
        byKey.set(key, list);
      }
    }
    return { allIds, byKey };
  }, [allMd04Rows]);

  const liveMd07Cockpit = useMemo(() => {
    if (!isLiveServerConnected) return null;
    const base = extractLiveMd07Cockpit(md07Query.data);
    if (!base) return null;
    const adjustedRows = base.rows.map((row) => {
      const partPlantKey = `${row.plantId}::${row.partId}`;
      const isTransferSpec = transferPartPlants.has(partPlantKey);
      const stoSet = new Set<string>(row.convertibleStoOrderIds);
      for (const id of transferPloIdsByPartPlant.byKey.get(partPlantKey) ?? []) {
        stoSet.add(id);
      }
      const remainingPrIds: string[] = [];
      for (const id of row.convertiblePrOrderIds) {
        if (stoSet.has(id) || transferPloIdsByPartPlant.allIds.has(id) || isTransferSpec) {
          stoSet.add(id);
        } else {
          remainingPrIds.push(id);
        }
      }
      const convertibleStoOrderIds = Array.from(stoSet);
      const transferOrderCount = Math.max(row.transferOrderCount, convertibleStoOrderIds.length);
      const baseWithSto = {
        ...row,
        convertiblePrOrderIds: remainingPrIds,
        convertibleStoOrderIds,
        transferOrderCount,
      };
      if (!negativeStockPartPlants.has(partPlantKey)) return baseWithSto;
      const nextGroups: Record<number, number> = { ...row.exceptionGroupCounts };
      if (nextGroups[8]) {
        nextGroups[7] = (nextGroups[7] ?? 0) + nextGroups[8];
        delete nextGroups[8];
      }
      if (nextGroups[5]) {
        delete nextGroups[5];
      }
      return {
        ...baseWithSto,
        actionPriority: "critical" as const,
        exceptionGroupCounts: nextGroups,
      };
    });
    const totalConvertibleWo = adjustedRows.reduce((acc, r) => acc + r.convertibleWoOrderIds.length, 0);
    const totalConvertiblePr = adjustedRows.reduce((acc, r) => acc + r.convertiblePrOrderIds.length, 0);
    const totalConvertibleSto = adjustedRows.reduce(
      (acc, r) => acc + Math.max(r.convertibleStoOrderIds.length, r.transferOrderCount),
      0,
    );
    return {
      ...base,
      rows: adjustedRows,
      criticalCount: adjustedRows.filter((r) => r.actionPriority === "critical").length,
      warningCount: adjustedRows.filter((r) => r.actionPriority === "warning").length,
      healthyCount: adjustedRows.filter((r) => r.actionPriority === "healthy").length,
      totalConvertibleWo,
      totalConvertiblePr,
      totalConvertibleSto,
    };
  }, [md07Query.data, isLiveServerConnected, negativeStockPartPlants, transferPartPlants, transferPloIdsByPartPlant]);

  const plannedOrderById = useMemo(() => {
    const map = new Map<string, PlannedOrderSummary>(md04Extracted?.plannedOrderById);
    for (const r of allMd04Rows) {
      const id = r.docRef.trim();
      if (!id || r.mrpElement !== "PlannedOrder") continue;
      const existing = map.get(id);
      const rowQty = Math.abs(r.deltaQty);
      map.set(id, {
        id,
        kind: existing?.kind ?? r.plannedOrderKind,
        qty: existing?.qty ?? (rowQty > 0 ? rowQty : undefined),
        firmed: Boolean(existing?.firmed || r.firmed),
        sourcePlant: existing?.sourcePlant ?? r.sourcePlant,
      });
    }
    for (const row of liveMd07Cockpit?.rows ?? []) {
      const singleQty =
        row.plannedOrdersCount === 1 && row.totalPlannedOrderQty > 0
          ? row.totalPlannedOrderQty
          : undefined;
      const applyKind = (ids: string[], kind: PlannedOrderKindNorm, overrideExisting: boolean) => {
        for (const rawId of ids) {
          const id = rawId.trim();
          if (!id) continue;
          const existing = map.get(id);
          map.set(id, {
            id,
            kind: overrideExisting ? kind : (existing?.kind ?? kind),
            qty: existing?.qty ?? (ids.length === 1 ? singleQty : undefined),
            firmed: existing?.firmed ?? (row.firmedOrdersCount > 0 && row.plannedOrdersCount === 1),
            sourcePlant: existing?.sourcePlant,
          });
        }
      };
      applyKind(row.convertibleStoOrderIds, "transfer", true);
      applyKind(row.convertibleWoOrderIds, "make", false);
      applyKind(row.convertiblePrOrderIds, "buy", false);
    }
    return map;
  }, [md04Extracted, allMd04Rows, liveMd07Cockpit]);

  const triageByKey = useMemo(() => {
    const map = new Map<string, { status: string; updatedAt: string }>();
    for (const rec of triageQuery.data?.triage ?? []) {
      const entry = { status: rec.status, updatedAt: rec.updated_at ?? "" };
      map.set(rec.exception_key, entry);
      const lower = rec.exception_key.toLowerCase();
      if (!map.has(lower)) {
        map.set(lower, entry);
      }
    }
    return map;
  }, [triageQuery.data]);

  const resolveTriageStatus = (exc: LiveMrpExceptionRow): string => {
    const pickLatest = (candidates: string[]) => {
      let best: { status: string; updatedAt: string } | undefined;
      for (const candidate of candidates) {
        if (!candidate) continue;
        const hit = triageByKey.get(candidate);
        if (!hit) continue;
        if (!best || (hit.updatedAt && (!best.updatedAt || hit.updatedAt > best.updatedAt))) {
          best = hit;
        }
      }
      return best;
    };

    const scopedMatch = pickLatest([
      exc.triageKey,
      exc.triageKey.toLowerCase(),
      exc.key,
      exc.key.toLowerCase(),
    ]);
    if (scopedMatch) return scopedMatch.status;

    const codeRef = exc.kind.trim()
      ? `${exc.kind.trim()}:${exc.referenceId.trim()}`
      : exc.referenceId.trim();
    const fallbackMatch = pickLatest([
      codeRef,
      codeRef.toLowerCase(),
      exc.referenceId,
    ]);
    return fallbackMatch?.status ?? "open";
  };

  const offlineMd07Rows = useMemo<PlanningMd04Row[]>(
    () => mapDemoMd04(DEMO_MD04_ROWS.filter((r) => r.exception !== null)),
    [],
  );

  const md07BadgeCount = isLiveServerConnected
    ? liveMd07Cockpit
      ? liveMd07Cockpit.criticalCount + liveMd07Cockpit.warningCount
      : liveExceptions.length
    : offlineMd07Rows.length;

  const ganttRows = useMemo<Cm25WorkCenterRow[]>(() => {
    if (!isLiveServerConnected) return mapDemoCm25(DEMO_CM25_GANTT, previewRushOverrides);
    return extractLiveCm25Board(
      cm25Query.data as Record<string, unknown> | undefined,
      breakdownsQuery.data?.breakdowns,
      (md04Query.data ?? md07Query.data)?.pm_outages,
    );
  }, [isLiveServerConnected, cm25Query.data, breakdownsQuery.data, md04Query.data, md07Query.data, previewRushOverrides]);

  // Seed sensible defaults for What-If & Breakdown dropdowns from live data
  const livePartIds = useMemo(() => {
    const s = new Set<string>();
    for (const r of allMd04Rows) if (r.partId) s.add(r.partId);
    for (const r of liveMd07Cockpit?.rows ?? []) if (r.partId) s.add(r.partId);
    return Array.from(s).sort();
  }, [allMd04Rows, liveMd07Cockpit]);

  const liveWorkCenterIds = useMemo(
    () => ganttRows.map((w) => w.workCenterId),
    [ganttRows],
  );

  const dispatchWorkCenterOptions = useMemo(() => {
    if (!dispatchTarget) return [] as Cm25WorkCenterRow[];
    const targetPlant = dispatchTarget.plantId.trim().toLowerCase();
    const samePlant = ganttRows.filter((row) => {
      if (!targetPlant || targetPlant === "plant") return true;
      return row.plant.trim().toLowerCase() === targetPlant;
    });
    if (!samePlant.some((row) => row.workCenterId === dispatchTarget.currentWc)) {
      const currentRow = ganttRows.find((row) => row.workCenterId === dispatchTarget.currentWc);
      if (currentRow) return [currentRow, ...samePlant];
    }
    return samePlant;
  }, [dispatchTarget, ganttRows]);

  useEffect(() => {
    if (!whatIfPartId && livePartIds.length > 0) setWhatIfPartId(livePartIds[0]);
  }, [livePartIds, whatIfPartId]);

  useEffect(() => {
    if (!whatIfWorkCenterId && liveWorkCenterIds.length > 0) {
      setWhatIfWorkCenterId(liveWorkCenterIds[0]);
    }
    if (!bdWorkCenter && liveWorkCenterIds.length > 0) {
      setBdWorkCenter(liveWorkCenterIds[0]);
    }
  }, [liveWorkCenterIds, whatIfWorkCenterId, bdWorkCenter]);

  // HANA plant list and live explosion rows
  const hanaAvailablePlants = useMemo<string[]>(() => {
    const set = new Set<string>(hanaMeta.plants);
    const liveMrp = hanaMrpQuery.data;
    if (liveMrp && Array.isArray(liveMrp.explosions)) {
      for (const e of liveMrp.explosions as Array<Record<string, unknown>>) {
        const p = String(e.plant ?? "").trim();
        if (p) set.add(p);
      }
    }
    const liveProc = hanaProcureQuery.data;
    if (liveProc && Array.isArray(liveProc.orders)) {
      for (const o of liveProc.orders as Array<Record<string, unknown>>) {
        const p = String(o.plant ?? "").trim();
        if (p) set.add(p);
      }
    }
    return Array.from(set).sort();
  }, [hanaMeta.plants, hanaMrpQuery.data, hanaProcureQuery.data]);

  const hanaMrpRows = useMemo<HanaMrpExplosionRow[]>(() => {
    if (!isLiveServerConnected) return BKQ_MRP_EXPLOSION_ROWS;
    const live = hanaMrpQuery.data;
    if (live && Array.isArray(live.explosions)) {
      return (live.explosions as Array<Record<string, unknown>>).map((r, idx) => ({
        id: String(r.id ?? `live-mrp-${idx}`),
        demandDate: String(r.demand_date ?? ""),
        plant: String(r.plant ?? ""),
        parentMaterial: String(r.parent_material ?? ""),
        component: String(r.component ?? ""),
        ruleTag: String(r.rule_tag ?? "HANA MRP"),
        reqQty: parseDecimal(String(r.req_qty ?? "0")),
        unit: String(r.unit ?? "EA"),
        plannedOrderOrPr: String(r.planned_order ?? r.pr ?? "PR"),
        vendorOrSource: String(r.vendor ?? r.source ?? "—"),
        sapTable: String(r.sap_table ?? "STPO"),
        sapKey: String(r.sap_key ?? ""),
        note: String(r.note ?? ""),
      }));
    }
    return [];
  }, [hanaMrpQuery.data, isLiveServerConnected]);

  const hanaProcureOrders = useMemo<HanaProcureOrderView[]>(() => {
    if (!isLiveServerConnected) {
      return BKQ_PROCURE_ORDERS.map((po) => ({ ...po }));
    }
    const live = hanaProcureQuery.data;
    if (live && Array.isArray(live.orders)) {
      return (live.orders as Array<Record<string, unknown>>).map((o) => {
        const ccy = String(o.currency ?? "USD");
        const rawTimeline = Array.isArray(o.ekbe_timeline) ? (o.ekbe_timeline as unknown[]) : [];
        return {
          ebeln: String(o.ebeln ?? ""),
          plant: String(o.plant ?? ""),
          company: String(o.company ?? o.company_code ?? ""),
          currency: ccy,
          vendorId: String(o.vendor_id ?? ""),
          vendorName: String(o.vendor_name ?? ""),
          material: String(o.material ?? ""),
          pstyp: String(o.pstyp ?? "Standard"),
          orderedQty: parseDecimal(String(o.ordered_qty ?? "0")),
          unitPrice: formatMoneyValue(o.unit_price, ccy),
          poTotal: formatMoneyValue(o.po_total, ccy),
          netReceivedQty: parseDecimal(String(o.net_received_qty ?? o.received_qty ?? "0")),
          openGrQty: parseDecimal(String(o.open_gr_qty ?? o.open_qty ?? "0")),
          invoicedQty: parseDecimal(String(o.invoiced_qty ?? "0")),
          grIrImbalanceQty: parseDecimal(String(o.gr_ir_imbalance_qty ?? "0")),
          grIrImbalanceValue: formatMoneyValue(o.gr_ir_imbalance_value, ccy),
          eordBlocked: Boolean(o.eord_blocked),
          eordNote: String(o.eord_note ?? ""),
          fixedAlternativeVendor: o.fixed_alternative_vendor
            ? String(o.fixed_alternative_vendor)
            : undefined,
          ekbeTimeline: rawTimeline.map((step) => formatEkbeStep(step, ccy, profileConfig.showHanaTabs)),
          subcontractSummary: formatSubcontractSummary(o.subcontract_summary, ccy, profileConfig.showHanaTabs),
          scalingNote: String(o.scaling_note ?? `${ccy} verified`),
        };
      });
    }
    return [];
  }, [hanaProcureQuery.data, isLiveServerConnected, profileConfig.showHanaTabs]);

  // Dynamic HANA MRP KPI summaries
  const liveHanaMrpStats = useMemo(() => {
    const live = (hanaMrpQuery.data ?? {}) as Record<string, unknown>;
    const phantomCount = Number(live.phantom_planned_order_count ?? 0);
    const blownPhantoms = Array.isArray(live.blown_through_phantoms)
      ? (live.blown_through_phantoms as unknown[]).map(String)
      : [];
    const alpgrAllocs = Array.isArray(live.combined_alt_item_allocations)
      ? (live.combined_alt_item_allocations as Array<Record<string, unknown>>)
      : [];
    const quotaAllocs = Array.isArray(live.quota_allocations)
      ? (live.quota_allocations as Array<Record<string, unknown>>)
      : [];
    const dateExplosions = Array.isArray(live.date_effective_explosions)
      ? (live.date_effective_explosions as Array<Record<string, unknown>>)
      : [];
    const openReqs = Array.isArray(live.open_requisitions ?? live.eban)
      ? ((live.open_requisitions ?? live.eban) as Array<Record<string, unknown>>)
      : [];
    const openPlafs = Array.isArray(live.open_planned_orders ?? live.plaf)
      ? ((live.open_planned_orders ?? live.plaf) as Array<Record<string, unknown>>)
      : [];
    const pirs = Array.isArray(live.pirs ?? live.pbim)
      ? ((live.pirs ?? live.pbim) as Array<Record<string, unknown>>)
      : [];
    const asOfDate = String(live.as_of_date ?? hanaMeta.asOfDate ?? "");
    return {
      phantomCount,
      blownPhantoms,
      alpgrAllocs,
      quotaAllocs,
      dateExplosions,
      openReqs,
      openPlafs,
      pirs,
      asOfDate,
    };
  }, [hanaMrpQuery.data, hanaMeta.asOfDate]);

  const hanaWmPmQm = useMemo(() => {
    const raw = (hanaWmPmQmQuery.data ?? {}) as Record<string, unknown>;
    return {
      warehouseBins: Array.isArray(raw.warehouse_bins ?? raw.lqua)
        ? ((raw.warehouse_bins ?? raw.lqua) as Array<Record<string, unknown>>)
        : [],
      maintenanceOrders: Array.isArray(raw.maintenance_orders ?? raw.afih ?? raw.pm_outages)
        ? ((raw.maintenance_orders ?? raw.afih ?? raw.pm_outages) as Array<Record<string, unknown>>)
        : [],
      equipment: Array.isArray(raw.pm_equipment ?? raw.equipment ?? raw.equi)
        ? ((raw.pm_equipment ?? raw.equipment ?? raw.equi) as Array<Record<string, unknown>>)
        : [],
      qualityNotifications: Array.isArray(raw.quality_notifications ?? raw.qm_notifications ?? raw.qmel)
        ? ((raw.quality_notifications ?? raw.qm_notifications ?? raw.qmel) as Array<Record<string, unknown>>)
        : [],
      inspectionLots: Array.isArray(raw.inspection_lots ?? raw.qals)
        ? ((raw.inspection_lots ?? raw.qals) as Array<Record<string, unknown>>)
        : [],
      openEban: Array.isArray(raw.open_prs ?? raw.open_requisitions ?? raw.eban)
        ? ((raw.open_prs ?? raw.open_requisitions ?? raw.eban) as Array<Record<string, unknown>>)
        : [],
      openPlaf: Array.isArray(raw.planned_orders ?? raw.open_planned_orders ?? raw.plaf)
        ? ((raw.planned_orders ?? raw.open_planned_orders ?? raw.plaf) as Array<Record<string, unknown>>)
        : [],
      openPbim: Array.isArray(raw.forecast_pirs ?? raw.pirs ?? raw.pbim)
        ? ((raw.forecast_pirs ?? raw.pirs ?? raw.pbim) as Array<Record<string, unknown>>)
        : [],
    };
  }, [hanaWmPmQmQuery.data]);

  const invalidatePlanningQueries = async () => {
    await Promise.all([
      queryClient.invalidateQueries({ queryKey: ["mrp-md04", activeTenant] }),
      queryClient.invalidateQueries({ queryKey: ["mrp-md07", activeTenant] }),
      queryClient.invalidateQueries({ queryKey: ["mrp-cm25", activeTenant] }),
      queryClient.invalidateQueries({ queryKey: ["ledger-stock", activeTenant] }),
      queryClient.invalidateQueries({ queryKey: ["ops-multi-plant-stock", activeTenant] }),
      queryClient.invalidateQueries({ queryKey: ["master", activeTenant, "work-orders"] }),
      queryClient.invalidateQueries({ queryKey: ["master", activeTenant, "purchase-orders"] }),
      queryClient.invalidateQueries({ queryKey: ["master", activeTenant, "planned-orders"] }),
      queryClient.invalidateQueries({ queryKey: ["master-work-orders", activeTenant] }),
      queryClient.invalidateQueries({ queryKey: ["ops-work-orders", activeTenant] }),
      queryClient.invalidateQueries({ queryKey: ["breakdowns", activeTenant] }),
      queryClient.invalidateQueries({ queryKey: ["mrp-exception-triage", activeTenant] }),
      queryClient.invalidateQueries({ queryKey: ["overview", activeTenant] }),
    ]);
  };

  const handleExpediteMd04Transfer = async (row: Md04OtherPlantRow) => {
    if (!canExpediteTransfer) return;
    const recQty = parseDecimal(row.recommended_expedite_qty);
    const netAvail = parseDecimal(row.net_available_qty);
    const transferQty = recQty > 0 ? recQty : netAvail;
    if (transferQty <= 0) {
      pushToast({ tone: "warn", title: `No transferable stock available at ${row.plant_id}` });
      return;
    }
    const key = `${row.part_id}|${row.plant_id}|${row.active_plant_id}`;
    const dispatchNow = caps.can_post_stock;
    setExpeditingTransferKey(key);
    try {
      const res = await bomcadApi.expediteTransfer(activeTenant, {
        company: activeCompany,
        from_plant_id: row.plant_id,
        to_plant_id: row.active_plant_id,
        part_id: row.part_id,
        qty: String(transferQty),
        required_date: planningDate || todayIsoDate(),
        priority: "expedite",
        dispatch_now: dispatchNow,
        notes: `Planning rescue transfer from ${row.plant_id} to ${row.active_plant_id}`,
      });
      await invalidatePlanningQueries();
      const stoId = String(res.transfer_id ?? res.sto_id ?? "STO-EXP");
      const wasDispatched = res.dispatched !== undefined ? Boolean(res.dispatched) : dispatchNow;
      pushToast({
        tone: "ok",
        title: wasDispatched
          ? `Dispatched Expedite Transfer ${stoId}`
          : `Queued Expedite Transfer ${stoId}`,
        detail: wasDispatched
          ? `${transferQty} of ${row.part_id} shipped${showSapCodes ? " (SAP 641)" : ""} from ${row.plant_id} to ${row.active_plant_id}.`
          : `Expedited transfer created and queued for warehouse shipment (${transferQty} of ${row.part_id}, ${row.plant_id} → ${row.active_plant_id}).`,
      });
    } catch (err) {
      reportApiError(`Expedite transfer ${row.part_id}`, err);
    } finally {
      setExpeditingTransferKey(null);
    }
  };

  const handleToggleCm25Rush = async (bar: Cm25Bar) => {
    const woId = bar.workOrderId;
    if (!woId) return;
    const currentlyRush = Boolean(
      bar.isRush || bar.priorityRank === 0 || bar.priority?.toLowerCase() === "rush",
    );
    const nextRush = !currentlyRush;
    const nextPriority = nextRush ? "rush" : "normal";

    if (!isLiveServerConnected) {
      setPreviewRushOverrides((prev) => ({ ...prev, [woId]: nextRush }));
      pushToast({
        tone: "ok",
        title: nextRush ? `Promoted ${woId} to Rush` : `Cleared Rush priority on ${woId}`,
        detail: nextRush
          ? "Pinned to the top of the dispatch queue."
          : "Returned to normal schedule sequence.",
      });
      return;
    }

    setTogglingRushWoId(woId);
    try {
      try {
        await bomcadApi.updateWorkOrderComponents(activeTenant, woId, {
          company: activeCompany,
          is_rush: nextRush,
          priority: nextPriority,
        });
      } catch {
        const list = await bomcadApi.listMaster<Record<string, unknown>>(activeTenant, "work-orders", {
          company: activeCompany,
          include_archived: false,
        });
        const matched = list.items.find(
          (it) => it.id === woId || String(it.data?.id ?? "") === woId,
        );
        if (!matched) {
          throw new Error(`Work order ${woId} not found.`);
        }
        await bomcadApi.updateMaster(activeTenant, "work-orders", matched.id, matched.version, {
          ...matched.data,
          is_rush: nextRush,
          priority: nextPriority,
        });
      }
      await invalidatePlanningQueries();
      pushToast({
        tone: "ok",
        title: nextRush ? `Promoted ${woId} to Rush` : `Cleared Rush priority on ${woId}`,
        detail: nextRush
          ? showSapCodes
            ? "Work order moved to top of CM25 dispatch queue and MRP schedules refreshed."
            : "Work order moved to the top of the dispatch queue and planning schedules refreshed."
          : "Work order returned to normal priority.",
      });
    } catch (err) {
      reportApiError(`Toggle Rush on ${woId}`, err);
    } finally {
      setTogglingRushWoId(null);
    }
  };

  // Actions
  const handleRunMrp = async (modeOverride?: "regenerative" | "netch") => {
    const runMode = modeOverride ?? mrpRunMode;
    if (modeOverride && modeOverride !== mrpRunMode) {
      setMrpRunMode(modeOverride);
    }
    if (!isLiveServerConnected) {
      pushToast({
        tone: "info",
        title: `Preview MRP (${runMode}) refreshed`,
        detail: "Connect to your workspace to run MRP.",
      });
      return;
    }
    setRunningMrp(true);
    try {
      const res = await bomcadApi.runMrp(activeTenant, {
        mode: runMode,
        company: activeCompany,
        plant: plantFilter || undefined,
        planning_date: planningDate || undefined,
      });
      await invalidatePlanningQueries();
      const plannedCount = Number(
        res.planned_orders_count ??
          (Array.isArray((res.mrp as Record<string, unknown> | undefined)?.planned_orders)
            ? ((res.mrp as Record<string, unknown>).planned_orders as unknown[]).length
            : 0),
      );
      const excCount = Number(
        res.exceptions_count ??
          (Array.isArray((res.mrp as Record<string, unknown> | undefined)?.exceptions)
            ? ((res.mrp as Record<string, unknown>).exceptions as unknown[]).length
            : 0),
      );
      pushToast({
        tone: "ok",
        title: `MRP (${runMode === "netch" ? "net-change" : "regenerative"}) completed`,
        detail: `${countOf(plannedCount, "planned order")} · ${countOf(excCount, "exception")} evaluated.`,
      });
    } catch (err) {
      reportApiError("Run MRP", err);
    } finally {
      setRunningMrp(false);
    }
  };

  const resolveConvertTarget = (
    row: PlanningMd04Row,
    override?: "wo" | "pr" | "po" | "sto",
  ): { target: "wo" | "pr" | "po" | "sto"; isSubcontract: boolean; label: string } => {
    if (override) {
      const isSub = override === "po" && row.plannedOrderKind === "subcontract";
      return {
        target: override,
        isSubcontract: isSub,
        label:
          override === "wo"
            ? "Work Order"
            : override === "pr"
              ? "Purchase Requisition"
              : override === "sto"
                ? "Stock Transfer Order"
                : isSub
                  ? "Subcontract PO"
                  : "Purchase Order",
      };
    }
    switch (row.plannedOrderKind) {
      case "buy":
        return { target: "pr", isSubcontract: false, label: "Purchase Requisition" };
      case "subcontract":
        return { target: "po", isSubcontract: true, label: "Subcontract PO" };
      case "transfer":
        return { target: "sto", isSubcontract: false, label: "Stock Transfer Order" };
      case "make":
      default:
        return { target: "wo", isSubcontract: false, label: "Work Order" };
    }
  };

  const handleConvertPlannedOrder = async (
    row: PlanningMd04Row,
    overrideTarget?: "wo" | "pr" | "po" | "sto",
  ) => {
    const resolved = resolveConvertTarget(row, overrideTarget);
    if (isLiveServerConnected) {
      try {
        const res = await bomcadApi.convertPlannedOrder(activeTenant, row.docRef, {
          company: activeCompany,
          plant: row.plant || plantFilter || undefined,
          planning_date: effectivePlanDate,
          target: resolved.target,
          ...(resolved.target === "po" && !canApprovePo ? { status: "draft" } : {}),
          is_subcontract: resolved.isSubcontract || undefined,
          vendor_id: row.vendorId || undefined,
          part_id: row.partId,
          qty: String(Math.abs(row.deltaQty)),
          due_date: row.date || undefined,
        });
        setConvertedOrders((prev) => new Set(prev).add(row.docRef));
        setSelectedPloIds((prev) => {
          const next = new Set(prev);
          next.delete(row.docRef);
          return next;
        });
        await invalidatePlanningQueries();
        const createdId = String(res.converted_id ?? "");
        pushToast({
          tone: "ok",
          title: `Converted ${row.docRef} → ${resolved.label}${createdId ? ` (${createdId})` : ""}`,
          detail: `${Math.abs(row.deltaQty)} EA of ${row.partId} released to Plant ${row.plant}.`,
        });
      } catch (err) {
        reportApiError(`Convert ${row.docRef}`, err);
      }
      return;
    }

    setConvertedOrders((prev) => new Set(prev).add(row.docRef));
    pushToast({
      tone: "ok",
      title: `Converted ${row.docRef} → ${resolved.label}`,
      detail: `${Math.abs(row.deltaQty)} EA of ${row.partId} released to Plant ${row.plant}.`,
    });
  };

  const handleToggleFirm = async (row: PlanningMd04Row) => {
    if (!isLiveServerConnected) {
      pushToast({ tone: "info", title: `Firming ${row.docRef} requires an active workspace connection` });
      return;
    }
    try {
      if (row.firmed) {
        await bomcadApi.unfirmPlannedOrder(activeTenant, row.docRef, {
          company: activeCompany,
          planning_date: effectivePlanDate,
        });
        pushToast({ tone: "ok", title: `Unfirmed ${row.docRef}` });
      } else {
        await bomcadApi.firmPlannedOrder(activeTenant, row.docRef, {
          company: activeCompany,
          plant: row.plant || plantFilter || undefined,
          planning_date: effectivePlanDate,
          part_id: row.partId,
          qty: String(Math.abs(row.deltaQty)),
          due_date: row.date || undefined,
        });
        pushToast({ tone: "ok", title: `Firmed ${row.docRef}` });
      }
      await invalidatePlanningQueries();
    } catch (err) {
      reportApiError(`${row.firmed ? "Unfirm" : "Firm"} ${row.docRef}`, err);
    }
  };

  const openSplitPlannedOrderModal = (row: PlanningMd04Row) => {
    const total = Math.abs(row.deltaQty);
    const half = Math.max(1, Math.floor(total / 2));
    setSplittingRow(row);
    setSplitQty(String(half));
    setSplitSecondDueDate(row.date || addDaysIso(planningDate || todayIsoDate(), 5));
  };

  const handleSplitPlannedOrder = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!splittingRow) return;
    const total = Math.abs(splittingRow.deltaQty);
    const splitNum = parseDecimal(splitQty);
    if (splitNum <= 0 || splitNum >= total) {
      pushToast({
        tone: "error",
        title: `Split quantity must be greater than 0 and less than ${total}`,
      });
      return;
    }

    setSubmittingSplit(true);
    try {
      if (isLiveServerConnected) {
        const res = await bomcadApi.splitPlannedOrder(activeTenant, splittingRow.docRef, {
          company: activeCompany,
          plant: splittingRow.plant || plantFilter || undefined,
          planning_date: planningDate || undefined,
          split_qty: splitNum.toString(),
          second_due_date: splitSecondDueDate.trim() || undefined,
        });
        await invalidatePlanningQueries();
        const splitId = String(
          res.split_planned_order_id ??
            (res.split_planned_order as Record<string, unknown> | undefined)?.id ??
            `${splittingRow.docRef}-S01`,
        );
        pushToast({
          tone: "ok",
          title: `Split ${splittingRow.docRef} → ${splitId}`,
          detail: `Kept ${total - splitNum} EA on ${splittingRow.docRef} and moved ${splitNum} EA to ${splitId} (due ${splitSecondDueDate || splittingRow.date}).`,
        });
      } else {
        pushToast({
          tone: "ok",
          title: `Split ${splittingRow.docRef} (${total - splitNum} + ${splitNum} EA)`,
          detail: `Preview split scheduled for ${splitSecondDueDate || splittingRow.date}.`,
        });
      }
      setSplittingRow(null);
    } catch (err) {
      reportApiError(`Split ${splittingRow.docRef}`, err);
    } finally {
      setSubmittingSplit(false);
    }
  };

  const handleBatchConvertSelected = async () => {
    const rowsToConvert = md04Rows.filter(
      (r) => r.mrpElement === "PlannedOrder" && selectedPloIds.has(r.docRef) && !convertedOrders.has(r.docRef),
    );
    if (rowsToConvert.length === 0) return;

    const conversions = rowsToConvert.map((r) => {
      const resolved = resolveConvertTarget(r);
      return {
        planned_order_id: r.docRef,
        target: resolved.target,
        ...(resolved.target === "po" && !canApprovePo ? { status: "draft" } : {}),
        ...(resolved.isSubcontract ? { is_subcontract: true } : {}),
      };
    });

    if (!isLiveServerConnected) {
      setConvertedOrders((prev) => {
        const next = new Set(prev);
        for (const r of rowsToConvert) next.add(r.docRef);
        return next;
      });
      setSelectedPloIds(new Set());
      pushToast({ tone: "ok", title: `Batch converted ${countOf(rowsToConvert.length, "planned order")}` });
      return;
    }

    try {
      const batchPayload: BatchConvertPlannedOrdersRequest & {
        company?: string;
        plant?: string;
        planning_date?: string;
      } = {
        company: activeCompany,
        ...(plantFilter ? { plant: plantFilter } : {}),
        planning_date: effectivePlanDate,
        conversions,
      };
      await bomcadApi.batchConvertPlannedOrders(activeTenant, batchPayload);
      setConvertedOrders((prev) => {
        const next = new Set(prev);
        for (const r of rowsToConvert) next.add(r.docRef);
        return next;
      });
      setSelectedPloIds(new Set());
      await invalidatePlanningQueries();
      pushToast({
        tone: "ok",
        title: `Collective conversion completed (${conversions.length} orders)`,
        detail: showSapCodes
          ? "MD14 / CO41 planned orders converted."
          : "Planned orders converted.",
      });
    } catch (err) {
      reportApiError("Batch convert planned orders", err);
    }
  };

  const handleCollectiveMd07Convert = async (ids: string[], target: "wo" | "pr" | "sto") => {
    if (ids.length === 0) return;
    if (!isLiveServerConnected) return;
    try {
      const batchPayload: BatchConvertPlannedOrdersRequest & {
        company?: string;
        plant?: string;
        planning_date?: string;
      } = {
        company: activeCompany,
        ...(plantFilter ? { plant: plantFilter } : {}),
        planning_date: effectivePlanDate,
        conversions: ids.map((id) => ({ planned_order_id: id, target })),
      };
      await bomcadApi.batchConvertPlannedOrders(activeTenant, batchPayload);
      await invalidatePlanningQueries();
      const targetLabel =
        target === "wo"
          ? "work orders"
          : target === "sto"
            ? "stock transfer orders"
            : "purchase requisitions";
      pushToast({
        tone: "ok",
        title: `Converted ${ids.length} planned ${ids.length === 1 ? "order" : "orders"} to ${targetLabel}`,
      });
    } catch (err) {
      reportApiError(`Collective ${target.toUpperCase()} convert`, err);
    }
  };

  const handleTriageException = async (
    exc: LiveMrpExceptionRow,
    status: "open" | "acknowledged" | "deferred" | "resolved",
  ) => {
    if (!isLiveServerConnected) return;
    try {
      await bomcadApi.saveMrpExceptionTriage(activeTenant, {
        exception_key: exc.triageKey,
        status,
        note: `Triaged ${exc.kind} on ${exc.referenceId} (${exc.partId})`,
      });
      await queryClient.invalidateQueries({ queryKey: ["mrp-exception-triage", activeTenant] });
      pushToast({ tone: "ok", title: `Exception ${exc.referenceId} marked ${status}` });
    } catch (err) {
      reportApiError(`Triage exception ${exc.referenceId}`, err);
    }
  };

  const handleExecuteOmdu = async (
    exc: LiveMrpExceptionRow,
    action: OmduActionVerb,
  ) => {
    if (!isLiveServerConnected) return;
    try {
      const targetDate = resolveOmduTargetDate(exc, action, effectivePlanDate);
      const parsedQty = Math.abs(parseDecimal(exc.qty));
      const fallbackProj = extractProjectedStockFromMessage(exc.message);
      const resolvedQty =
        parsedQty > 0 ? parsedQty : fallbackProj !== null && fallbackProj < 0 ? Math.abs(fallbackProj) : 0;
      const resolvedPlant = exc.plant || plantFilter || undefined;
      const payload: ExecuteMrpExceptionRequest & { planning_date?: string } = {
        exception_code: exc.kind,
        reference_id: exc.referenceId,
        action,
        planning_date: effectivePlanDate,
        ...(targetDate ? { target_date: targetDate } : {}),
        ...(exc.partId ? { part_id: exc.partId } : {}),
        ...(resolvedPlant ? { plant: resolvedPlant } : {}),
        ...(action === "create_order" && resolvedQty > 0 ? { quantity: String(resolvedQty) } : {}),
        company: activeCompany,
      };
      const res = (await bomcadApi.executeMrpException(activeTenant, payload)) as Record<string, unknown>;
      const docObj =
        res.document && typeof res.document === "object"
          ? (res.document as Record<string, unknown>)
          : res.planned_order && typeof res.planned_order === "object"
            ? (res.planned_order as Record<string, unknown>)
            : undefined;
      const vendorAck = String(res.vendor_ack_status ?? docObj?.vendor_ack_status ?? "").toLowerCase();
      const updatedStart = String(docObj?.start_date ?? "").trim();
      const updatedDue = String(docObj?.due_date ?? targetDate ?? "").trim();
      await invalidatePlanningQueries();
      if (action === "create_order") {
        const isPloRef = /^PLO-/i.test(exc.referenceId.trim());
        const createdId = String(res.created_order_id ?? res.created_id ?? res.order_id ?? docObj?.id ?? "");
        setOmduStatusByRef((prev) => ({
          ...prev,
          [exc.triageKey]: isPloRef ? "converted" : "order_created",
        }));
        pushToast({
          tone: "ok",
          title: isPloRef
            ? createdId && createdId !== exc.referenceId
              ? `Converted ${exc.referenceId} → ${createdId}`
              : `Converted ${exc.referenceId}`
            : createdId
              ? `Created order ${createdId}`
              : `Created replenishment order for ${exc.partId}`,
          detail: `${exc.partId}${resolvedPlant ? ` (${resolvedPlant})` : ""} scheduled for ${targetDate ?? effectivePlanDate}.`,
        });
      } else if (action === "expedite" && (vendorAck === "expedite_requested" || exc.referenceId.toUpperCase().startsWith("PO-"))) {
        const statusKey = vendorAck || "expedite_requested";
        setOmduStatusByRef((prev) => ({ ...prev, [exc.triageKey]: statusKey }));
        pushToast({
          tone: "info",
          title: `${formatStatusLabel(statusKey)} · ${exc.referenceId}`,
          detail: `Expedite request logged for ${exc.partId} — awaiting vendor confirmation.`,
        });
      } else {
        setOmduStatusByRef((prev) => ({ ...prev, [exc.triageKey]: action === "cancel" ? "cancelled" : "rescheduled" }));
        const scheduleDetail =
          action !== "cancel" && updatedStart && updatedDue
            ? `${exc.partId} moved to ${formatShortDate(updatedStart)} – ${formatShortDate(updatedDue)}.`
            : action !== "cancel" && updatedDue
              ? `${exc.partId} rescheduled to ${formatShortDate(updatedDue)}.`
              : `${exc.partId} updated cleanly.`;
        pushToast({
          tone: "ok",
          title: `${formatEnumLabel(action)} applied to ${exc.referenceId}`,
          detail: scheduleDetail,
        });
      }
    } catch (err) {
      reportApiError(`${formatEnumLabel(action)} ${exc.referenceId}`, err);
    }
  };

  const handleReportBreakdown = async (e: React.FormEvent) => {
    e.preventDefault();
    const wcId = bdWorkCenter.trim();
    const desc = bdDescription.trim();
    if (!wcId || !desc) {
      pushToast({ tone: "error", title: "Work center ID and failure description are required" });
      return;
    }
    if (!isLiveServerConnected) {
      pushToast({ tone: "info", title: `Recorded a breakdown on ${wcId}` });
      setBreakdownDrawerOpen(false);
      return;
    }
    setSubmittingBreakdown(true);
    try {
      const res = await bomcadApi.postMaintenanceBreakdown(activeTenant, {
        company: activeCompany,
        plant: plantFilter || availablePlants[0] || undefined,
        work_center_id: wcId,
        equipment_id: bdEquipmentId.trim() || wcId,
        description: desc,
        failure_mode: bdFailureMode.trim() || "Unplanned Breakdown",
        reported_date: bdStartDate || undefined,
        estimated_repair_end: bdEndDate || bdStartDate || undefined,
        duration_hours: bdDurationHrs || "8",
        waiting_for_parts: bdWaitingParts,
      });
      await invalidatePlanningQueries();
      setBreakdownDrawerOpen(false);
      setBdDescription("");
      pushToast({
        tone: "ok",
        title: `Maintenance breakdown logged (${String(res.order_id ?? wcId)})`,
        detail: `${wcId} capacity updated in the ${showSapCodes ? "CM25 " : ""}capacity schedule.`,
      });
    } catch (err) {
      reportApiError("Log maintenance breakdown", err);
    } finally {
      setSubmittingBreakdown(false);
    }
  };

  const handleResolveBreakdown = async (outageId: string) => {
    if (!isLiveServerConnected) return;
    try {
      await bomcadApi.resolveBreakdown(activeTenant, outageId, {
        resolved_at: todayIsoDate(),
        note: "Repaired and returned to production service",
      });
      await invalidatePlanningQueries();
      pushToast({
        tone: "ok",
        title: `Maintenance breakdown ${outageId} resolved`,
        detail: `Work center capacity restored in the ${showSapCodes ? "CM25 " : ""}capacity schedule.`,
      });
    } catch (err) {
      reportApiError(`Resolve breakdown ${outageId}`, err);
    }
  };

  const handleDispatchCm25 = async (e: React.FormEvent) => {
    e.preventDefault();
    const chosenWc = dispatchAltWc.trim();
    if (!dispatchTarget || !chosenWc) return;
    if (!dispatchWorkCenterOptions.some((w) => w.workCenterId === chosenWc)) {
      pushToast({
        tone: "error",
        title: `Select a work center in plant ${dispatchTarget.plantId || "for this order"}`,
      });
      return;
    }
    const startDateVal = dispatchStartDate.trim() || dispatchTarget.startDate || undefined;
    const dueDateVal = dispatchDueDate.trim() || dispatchTarget.dueDate || undefined;
    if (startDateVal && dueDateVal && startDateVal > dueDateVal) {
      pushToast({
        tone: "error",
        title: "Due date must be on or after start date",
      });
      return;
    }
    if (!isLiveServerConnected) {
      pushToast({ tone: "info", title: `Dispatched to ${chosenWc}` });
      setDispatchTarget(null);
      return;
    }
    setSubmittingDispatch(true);
    try {
      await bomcadApi.dispatchMrpCm25(activeTenant, {
        company: activeCompany,
        work_order_id: dispatchTarget.workOrderId,
        planned_order_id: dispatchTarget.plannedOrderId,
        work_center_id: chosenWc,
        op_seq: dispatchTarget.opSeq,
        start_date: startDateVal,
        due_date: dueDateVal,
      });
      await invalidatePlanningQueries();
      const movedWc = chosenWc !== dispatchTarget.currentWc;
      const dateSummary = startDateVal && dueDateVal ? ` (${startDateVal} → ${dueDateVal})` : "";
      pushToast({
        tone: "ok",
        title: movedWc ? `Dispatched to work center ${chosenWc}` : `Rescheduled on ${chosenWc}`,
        detail: `${dispatchTarget.workOrderId ?? dispatchTarget.plannedOrderId ?? "Operation"} Op${dispatchTarget.opSeq}${dateSummary} updated.`,
      });
      setDispatchTarget(null);
    } catch (err) {
      reportApiError("Dispatch operation", err);
    } finally {
      setSubmittingDispatch(false);
    }
  };

  const handleRunWhatIf = async () => {
    setSimRunning(true);
    if (isLiveServerConnected) {
      try {
        const targetPart = whatIfPartId.trim() || livePartIds[0] || "PART-001";
        const targetPlant = plantFilter || availablePlants[0] || `${activeCompany}-01`;
        const targetWc = whatIfWorkCenterId.trim() || liveWorkCenterIds[0] || `WC-${targetPlant}-01`;
        const baseDate = planningDate || todayIsoDate();

        // Build WhatIfDelta payloads matching crates/mrp/src/what_if.rs
        const deltas: Array<Record<string, unknown>> = [];
        if (demandDeltaPct > 0) {
          const baselineDemandQty =
            liveMd07Cockpit?.rows
              .filter((r) => r.partId === targetPart)
              .reduce((acc, r) => acc + r.totalDemand, 0) ?? 0;
          const rushQty = Math.max(
            1,
            Math.round((baselineDemandQty > 0 ? baselineDemandQty : 20) * (demandDeltaPct / 100)),
          );
          deltas.push({
            add_rush_order: {
              id: `RUSH-WHATIF-${demandDeltaPct}PCT`,
              part_id: targetPart,
              plant: targetPlant,
              source: "sales_order",
              due_date: addDaysIso(baseDate, 7),
              qty: String(rushQty),
            },
          });
        }
        if (extraOutageHrs > 0) {
          deltas.push({
            work_center_outage: {
              work_center_id: targetWc,
              start_date: baseDate,
              end_date: addDaysIso(baseDate, Math.max(0, Math.ceil(extraOutageHrs / 8) - 1)),
              reduced_capacity_minutes: Math.max(0, 480 - Math.min(480, extraOutageHrs * 60)),
            },
          });
        }
        if (leadTimeSpikeDays > 0) {
          deltas.push({
            supplier_lead_time_spike: {
              part_id: targetPart,
              extra_lead_days: leadTimeSpikeDays,
            },
          });
        }

        const res = await bomcadApi.runWhatIf(activeTenant, {
          scenario_name: `surge-${demandDeltaPct}pct-outage-${extraOutageHrs}h-lt-${leadTimeSpikeDays}d`,
          company: activeCompany,
          plant: plantFilter || undefined,
          planning_date: baseDate,
          include_aps: true,
          deltas,
        });

        const summary = (res.summary && typeof res.summary === "object"
          ? res.summary
          : {}) as Record<string, unknown>;
        const diffObj = (res.diff && typeof res.diff === "object"
          ? res.diff
          : null) as Record<string, unknown> | null;
        const scenarioAps = (res.scenario_aps && typeof res.scenario_aps === "object"
          ? res.scenario_aps
          : null) as Record<string, unknown> | null;

        const baselineOrders = Number(summary.baseline_planned_orders ?? res.baseline_orders ?? 0);
        const scenarioOrders = Number(summary.scenario_planned_orders ?? res.scenario_orders ?? 0);
        const plannedOrdersDelta = Number(
          summary.planned_orders_delta ?? scenarioOrders - baselineOrders,
        );
        const baselineExceptions = Number(summary.baseline_exceptions ?? 0);
        const scenarioExceptions = Number(
          summary.scenario_exceptions ?? res.scenario_exceptions ?? 0,
        );
        const spendDeltaRaw = summary.estimated_spend_delta;
        const spendDeltaStr =
          spendDeltaRaw !== undefined ? formatMoneyValue(spendDeltaRaw, "USD") : undefined;

        // Extract APS peak utilization from scenario results
        let peakUtil: number | null = null;
        if (scenarioAps) {
          const loads =
            (Array.isArray(scenarioAps.work_center_loads)
              ? scenarioAps.work_center_loads
              : Array.isArray(scenarioAps.work_centers)
                ? scenarioAps.work_centers
                : []) as Array<Record<string, unknown>>;
          for (const load of loads) {
            const u = parseDecimal(
              String(load.peak_utilization_pct ?? load.utilization_pct ?? load.load_pct ?? "0"),
            );
            if (peakUtil === null || u > peakUtil) peakUtil = Math.round(u);
          }
          if (peakUtil === null && scenarioAps.peak_utilization_pct !== undefined) {
            peakUtil = Math.round(parseDecimal(String(scenarioAps.peak_utilization_pct)));
          }
        }

        const lateOrdersDelta =
          diffObj && diffObj.late_orders_delta !== undefined
            ? Number(diffObj.late_orders_delta)
            : Math.max(0, plannedOrdersDelta);

        const recParts = [
          `Evaluated ${deltas.length} scenario change${deltas.length === 1 ? "" : "s"} without modifying workspace records.`,
          `Planned orders: ${baselineOrders} → ${scenarioOrders} (${plannedOrdersDelta >= 0 ? `+${plannedOrdersDelta}` : plannedOrdersDelta}).`,
          `Exceptions: ${baselineExceptions} → ${scenarioExceptions}.`,
          spendDeltaStr ? `Estimated spend delta: ${spendDeltaStr}.` : "",
          peakUtil !== null ? `Peak work-center load: ${peakUtil}%.` : "",
        ].filter(Boolean);

        setWhatIfResult({
          newShortages: scenarioExceptions,
          baselineExceptions,
          pushedJobs: Math.max(0, lateOrdersDelta),
          baselineOrders,
          scenarioOrders,
          capacityUtilPct: peakUtil,
          estimatedSpendDelta: spendDeltaStr,
          deltasApplied: deltas.length,
          recommendation: recParts.join(" "),
        });
        pushToast({
          tone: "ok",
          title: "What-If simulation completed",
          detail: `Evaluated ${countOf(deltas.length, "scenario change")} in an isolated planning copy.`,
        });
      } catch (err) {
        reportApiError("What-if simulation", err);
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
      baselineExceptions: 2,
      pushedJobs,
      baselineOrders: 4,
      scenarioOrders: 4 + pushedJobs,
      capacityUtilPct,
      deltasApplied: (demandDeltaPct > 0 ? 1 : 0) + (extraOutageHrs > 0 ? 1 : 0) + (leadTimeSpikeDays > 0 ? 1 : 0),
      recommendation:
        capacityUtilPct > 95
          ? "Haas VF-4SS saturates — authorize weekend shift or subcontract Op10 roughing."
          : "Simulated schedule remains feasible by expediting PO-4418 by 3 days.",
    });
    setSimRunning(false);
    pushToast({
      tone: "info",
      title: "What-If simulation completed",
      detail: "Evaluated in an isolated scenario without changing active plans.",
    });
  };

  const toggleMd07Sort = (key: Md07SortKey) => {
    setMd07Sort((prev) => {
      if (!prev || prev.key !== key) return { key, dir: "asc" };
      if (prev.dir === "asc") return { key, dir: "desc" };
      return null;
    });
  };

  const toggleMd04Sort = (key: Md04SortKey) => {
    setMd04Sort((prev) => {
      if (!prev || prev.key !== key) return { key, dir: "asc" };
      if (prev.dir === "asc") return { key, dir: "desc" };
      return null;
    });
  };

  const rowHasPlannedOrders = (r: Md07CockpitRow) =>
    r.plannedOrdersCount > 0 ||
    r.convertibleWoOrderIds.length > 0 ||
    r.convertiblePrOrderIds.length > 0 ||
    r.convertibleStoOrderIds.length > 0;

  const hiddenPlannedRowsCount = useMemo(() => {
    const rows = liveMd07Cockpit?.rows ?? [];
    return rows.filter(
      (r) =>
        r.actionPriority === "healthy" &&
        Object.keys(r.exceptionGroupCounts).length === 0 &&
        rowHasPlannedOrders(r),
    ).length;
  }, [liveMd07Cockpit]);

  const filteredSortedMd07Rows = useMemo<Md07CockpitRow[]>(() => {
    const base = (liveMd07Cockpit?.rows ?? []).filter(
      (r) =>
        r.actionPriority !== "healthy" ||
        Object.keys(r.exceptionGroupCounts).length > 0 ||
        (showAllMd07PlannedOrders && rowHasPlannedOrders(r)),
    );
    const needle = partFilter.trim().toLowerCase();
    const filtered = needle
      ? base.filter((r) => {
          const excText = Object.keys(r.exceptionGroupCounts)
            .map((g) => EXCEPTION_GROUP_LABELS[Number(g)] ?? "")
            .join(" ");
          return (
            r.partId.toLowerCase().includes(needle) ||
            r.plantId.toLowerCase().includes(needle) ||
            r.mrpController.toLowerCase().includes(needle) ||
            excText.toLowerCase().includes(needle)
          );
        })
      : base;
    if (!md07Sort) return filtered;
    const factor = md07Sort.dir === "asc" ? 1 : -1;
    return [...filtered].sort((a, b) => {
      switch (md07Sort.key) {
        case "actionPriority":
          return (PRIORITY_SORT_RANK[a.actionPriority] - PRIORITY_SORT_RANK[b.actionPriority]) * factor;
        case "plantId":
          return a.plantId.localeCompare(b.plantId) * factor;
        case "partId":
          return a.partId.localeCompare(b.partId) * factor;
        case "mrpController":
          return a.mrpController.localeCompare(b.mrpController) * factor;
        case "onHand":
          return (a.onHand - b.onHand) * factor;
        case "daysOfSupply": {
          const av = a.daysOfSupply !== null ? parseDecimal(a.daysOfSupply) : Number.POSITIVE_INFINITY;
          const bv = b.daysOfSupply !== null ? parseDecimal(b.daysOfSupply) : Number.POSITIVE_INFINITY;
          return (av - bv) * factor;
        }
        case "plannedOrdersCount":
          return (a.plannedOrdersCount - b.plannedOrdersCount) * factor;
      }
    });
  }, [liveMd07Cockpit, partFilter, md07Sort, showAllMd07PlannedOrders]);

  const sortMd04Rows = (input: PlanningMd04Row[]): PlanningMd04Row[] => {
    if (!md04Sort) return input;
    const factor = md04Sort.dir === "asc" ? 1 : -1;
    return [...input].sort((a, b) => {
      switch (md04Sort.key) {
        case "date":
          return a.date.localeCompare(b.date) * factor;
        case "plant":
          return a.plant.localeCompare(b.plant) * factor;
        case "partId":
          return a.partId.localeCompare(b.partId) * factor;
        case "mrpElement":
          return a.mrpElement.localeCompare(b.mrpElement) * factor;
        case "docRef":
          return (
            formatPlanningDocumentLabel(a.docRef).label.localeCompare(
              formatPlanningDocumentLabel(b.docRef).label,
            ) * factor
          );
        case "deltaQty":
          return (a.deltaQty - b.deltaQty) * factor;
        case "projectedAvail":
          return (a.projectedAvail - b.projectedAvail) * factor;
      }
    });
  };

  const renderMd04RowActions = (r: PlanningMd04Row) => {
    const converted = convertedOrders.has(r.docRef);
    if (r.mrpElement === "PlannedOrder" && !converted) {
      const kind = r.plannedOrderKind ?? "make";
      let primary: RowActionItem | undefined;
      const overflow: RowActionItem[] = [];
      if (kind === "make" && (canReleaseProd || canPlan)) {
        primary = {
          label: "Convert → WO",
          onClick: () => void handleConvertPlannedOrder(r, "wo"),
        };
      } else if (kind === "buy") {
        if (canCreateReq) {
          primary = {
            label: "Convert → PR",
            onClick: () => void handleConvertPlannedOrder(r, "pr"),
          };
        }
        if (canCreateDraftPo || canCreatePo || canPlan) {
          const poItem: RowActionItem = {
            label: canApprovePo ? "Convert → PO" : "Convert → Draft PO",
            onClick: () => void handleConvertPlannedOrder(r, "po"),
          };
          if (!primary) primary = poItem;
          else overflow.push(poItem);
        }
      } else if (kind === "subcontract" && (canCreateDraftPo || canCreatePo || canPlan)) {
        primary = {
          label: canApprovePo ? "Convert → Subcon PO" : "Convert → Draft Subcon PO",
          onClick: () => void handleConvertPlannedOrder(r, "po"),
        };
      } else if (kind === "transfer" && canPlan) {
        primary = {
          label: "Convert → STO",
          onClick: () => void handleConvertPlannedOrder(r, "sto"),
        };
      }
      if (isLiveServerConnected && canPlan) {
        overflow.push({
          label: r.firmed ? "Unfirm order" : "Firm order",
          onClick: () => void handleToggleFirm(r),
        });
      }
      if (Math.abs(r.deltaQty) > 1 && canPlan) {
        overflow.push({
          label: "Split lot",
          testId: `split-plo-btn-${r.docRef}`,
          onClick: () => openSplitPlannedOrderModal(r),
        });
      }
      if (isLiveServerConnected && r.docRef && !isInitialStockRef(r.docRef)) {
        overflow.push({
          label: "Trace pegging",
          dividerBefore: overflow.length > 0,
          onClick: () => setPeggingDocId(r.docRef),
        });
      }
      const rescue = (otherPlantsByPart.get(r.partId) ?? []).find(
        (s) => s.active_plant_id === r.plant && parseDecimal(s.recommended_expedite_qty) > 0,
      );
      const rescueKey = rescue ? `${rescue.part_id}|${rescue.plant_id}|${rescue.active_plant_id}` : "";
      const secondary: RowActionItem | undefined =
        rescue && canExpediteTransfer
          ? {
              label:
                expeditingTransferKey === rescueKey
                  ? caps.can_post_stock
                    ? "Dispatching…"
                    : "Queueing…"
                  : caps.can_post_stock
                    ? `Expedite ${rescue.recommended_expedite_qty} from ${rescue.plant_id}`
                    : `Queue ${rescue.recommended_expedite_qty} from ${rescue.plant_id}`,
              disabled: expeditingTransferKey === rescueKey,
              testId: `md04-row-expedite-${r.docRef}`,
              onClick: () => void handleExpediteMd04Transfer(rescue),
            }
          : undefined;
      return (
        <div onClick={(e) => e.stopPropagation()}>
          <RowActionMenu
            primary={primary}
            secondary={secondary}
            overflow={overflow}
            menuLabel={`Actions for ${r.docRef}`}
          />
        </div>
      );
    }
    if (converted) {
      return (
        <span className="status-signal ok">
          <span className="dot" aria-hidden="true" />
          <span>Converted</span>
        </span>
      );
    }
    const rescue = (otherPlantsByPart.get(r.partId) ?? []).find(
      (s) => s.active_plant_id === r.plant && parseDecimal(s.recommended_expedite_qty) > 0,
    );
    if (rescue && canExpediteTransfer && (r.exception || r.projectedAvail < 0)) {
      const rescueKey = `${rescue.part_id}|${rescue.plant_id}|${rescue.active_plant_id}`;
      return (
        <div
          style={{ display: "inline-flex", alignItems: "center", gap: 6, justifyContent: "flex-end" }}
          onClick={(e) => e.stopPropagation()}
        >
          {r.exception && <span className="badge badge-red">{r.exception}</span>}
          <RowActionMenu
            primary={{
              label:
                expeditingTransferKey === rescueKey
                  ? caps.can_post_stock
                    ? "Dispatching…"
                    : "Queueing…"
                  : caps.can_post_stock
                    ? `Expedite from ${rescue.plant_id}`
                    : `Queue from ${rescue.plant_id}`,
              disabled: expeditingTransferKey === rescueKey,
              testId: `md04-row-expedite-${r.docRef}`,
              onClick: () => void handleExpediteMd04Transfer(rescue),
            }}
            menuLabel={`Transfer actions for ${r.partId}`}
          />
        </div>
      );
    }
    return r.exception ? (
      <span className="badge badge-red">{r.exception}</span>
    ) : (
      <span className="status-signal ok">
        <span className="dot" aria-hidden="true" />
        <span>Balanced</span>
      </span>
    );
  };

  const renderMd04Table = (rows: PlanningMd04Row[], onRowClick: (row: PlanningMd04Row) => void) => {
    const sorted = sortMd04Rows(rows);
    const sortArrow = (key: Md04SortKey) =>
      md04Sort?.key === key ? (
        md04Sort.dir === "asc" ? (
          <ArrowUp size={11} />
        ) : (
          <ArrowDown size={11} />
        )
      ) : null;

    return (
      <div className="table-wrap">
        <table className="data-table">
          <thead>
            <tr>
              <th style={{ width: 28 }} />
              <th className="sortable" onClick={() => toggleMd04Sort("date")}>
                <span style={{ display: "inline-flex", alignItems: "center", gap: 4 }}>
                  Date{sortArrow("date")}
                </span>
              </th>
              <th className="sortable" onClick={() => toggleMd04Sort("plant")}>
                <span style={{ display: "inline-flex", alignItems: "center", gap: 4 }}>
                  Plant{sortArrow("plant")}
                </span>
              </th>
              <th className="sortable" onClick={() => toggleMd04Sort("partId")}>
                <span style={{ display: "inline-flex", alignItems: "center", gap: 4 }}>
                  Part{sortArrow("partId")}
                </span>
              </th>
              <th className="sortable" onClick={() => toggleMd04Sort("mrpElement")}>
                <span style={{ display: "inline-flex", alignItems: "center", gap: 4 }}>
                  Element{sortArrow("mrpElement")}
                </span>
              </th>
              <th className="sortable" onClick={() => toggleMd04Sort("docRef")}>
                <span style={{ display: "inline-flex", alignItems: "center", gap: 4 }}>
                  Document{sortArrow("docRef")}
                </span>
              </th>
              <th className="sortable align-right" onClick={() => toggleMd04Sort("deltaQty")}>
                <span style={{ display: "inline-flex", alignItems: "center", gap: 4, justifyContent: "flex-end" }}>
                  Receipt / Req{sortArrow("deltaQty")}
                </span>
              </th>
              <th className="sortable align-right" onClick={() => toggleMd04Sort("projectedAvail")}>
                <span style={{ display: "inline-flex", alignItems: "center", gap: 4, justifyContent: "flex-end" }}>
                  Projected avail{sortArrow("projectedAvail")}
                </span>
              </th>
              <th>Pegged to</th>
              <th className="align-right">Actions</th>
            </tr>
          </thead>
          <tbody>
            {sorted.length === 0 ? (
              <tr>
                <td colSpan={10} style={{ textAlign: "center", padding: "24px 12px", color: "var(--text-muted)", cursor: "default" }}>
                  {plantFilter || partFilter
                    ? "No matching supply or demand records."
                    : "No supply or demand entries yet. Add parts, opening stock, or customer orders, then run MRP to build a schedule."}
                </td>
              </tr>
            ) : (
              sorted.map((r) => {
                const siblings = (otherPlantsByPart.get(r.partId) ?? []).filter(
                  (s) => parseDecimal(s.net_available_qty) > 0,
                );
                const inbound = inboundTransfersByPart.get(r.partId) ?? [];
                const docDisplay = formatPlanningDocumentLabel(r.docRef);
                const canSelect = r.mrpElement === "PlannedOrder" && !convertedOrders.has(r.docRef);
                const checked = selectedPloIds.has(r.docRef);
                return (
                  <tr
                    key={r.id}
                    className={selectedId === r.id ? "selected" : undefined}
                    onClick={() => onRowClick(r)}
                  >
                    <td onClick={(e) => e.stopPropagation()}>
                      {canSelect && (
                        <input
                          type="checkbox"
                          aria-label={`Select ${r.docRef}`}
                          checked={checked}
                          onChange={(e) => {
                            setSelectedPloIds((prev) => {
                              const next = new Set(prev);
                              if (e.target.checked) next.add(r.docRef);
                              else next.delete(r.docRef);
                              return next;
                            });
                          }}
                        />
                      )}
                    </td>
                    <td className="num date-cell" title={r.date || undefined}>
                      {formatShortDate(r.date)}
                    </td>
                    <td className="nowrap">{r.plant}</td>
                    <td>
                      <div className="mono nowrap" style={{ fontWeight: 600 }}>
                        {r.partId}
                      </div>
                      {(siblings.length > 0 || inbound.length > 0) && (
                        <div style={{ display: "flex", gap: 4, flexWrap: "nowrap", marginTop: 2 }}>
                          {siblings.slice(0, 2).map((s) => (
                            <span
                              key={`${s.plant_id}-${s.part_id}`}
                              className={`badge ${parseDecimal(s.recommended_expedite_qty) > 0 ? "badge-teal" : "badge-neutral"} num`}
                              style={{ fontSize: 10 }}
                            >
                              {s.plant_id}: {s.net_available_qty} avail
                            </span>
                          ))}
                          {inbound.slice(0, 1).map((t) => (
                            <span
                              key={t.transfer_id}
                              className="badge badge-blue num"
                              style={{ fontSize: 10 }}
                            >
                              In transit +{t.qty_in_transit} ({t.from_plant_id})
                            </span>
                          ))}
                        </div>
                      )}
                    </td>
                    <td className="nowrap">
                      <div style={{ display: "inline-flex", gap: 4, alignItems: "center", flexWrap: "nowrap" }}>
                        <span className="badge badge-neutral">{r.mrpElement}</span>
                        {r.plannedOrderKind && r.mrpElement === "PlannedOrder" && (
                          <span className="badge badge-blue">{formatEnumLabel(r.plannedOrderKind)}</span>
                        )}
                        {r.firmed && <span className="badge badge-amber">Firmed</span>}
                      </div>
                    </td>
                    <td className={docDisplay.isCode ? "mono nowrap" : "nowrap"}>
                      {docDisplay.label}
                    </td>
                    <td className={`align-right num nowrap ${r.deltaQty < 0 ? "money-neg" : "money-pos"}`}>
                      {r.deltaQty > 0 ? `+${r.deltaQty}` : r.deltaQty}
                    </td>
                    <td
                      className={`align-right num nowrap ${r.projectedAvail < 0 ? "money-neg" : ""}`}
                      style={{ fontWeight: 600 }}
                    >
                      {r.projectedAvail}
                    </td>
                    <td className="nowrap">
                      <div style={{ display: "inline-flex", alignItems: "center", gap: 6 }}>
                        <span>{r.peggedTo}</span>
                        {r.docRef && r.mrpElement !== "Stock" && !isInitialStockRef(r.docRef) && (
                          <button
                            type="button"
                            className="btn btn-ghost"
                            style={{ padding: "2px 6px", fontSize: "11px" }}
                            title={`Trace multi-level pegging for ${docDisplay.label}`}
                            onClick={(e) => {
                              e.stopPropagation();
                              setPeggingDocId(r.docRef);
                            }}
                          >
                            <GitBranch size={11} />
                            <span>Peg</span>
                          </button>
                        )}
                      </div>
                    </td>
                    <td className="align-right">{renderMd04RowActions(r)}</td>
                  </tr>
                );
              })
            )}
          </tbody>
        </table>
      </div>
    );
  };

  const cm25CalendarAxis = useMemo(() => {
    const datedMs: number[] = [];
    for (const wc of ganttRows) {
      for (const bar of wc.bars) {
        if (bar.startDate && /^\d{4}-\d{2}-\d{2}$/.test(bar.startDate)) {
          const s = Date.parse(`${bar.startDate}T00:00:00Z`);
          if (Number.isFinite(s)) datedMs.push(s);
        }
        if (bar.dueDate && /^\d{4}-\d{2}-\d{2}$/.test(bar.dueDate)) {
          const e = Date.parse(`${bar.dueDate}T00:00:00Z`);
          if (Number.isFinite(e)) datedMs.push(e);
        }
      }
    }
    const baseIso = planningDate || todayIsoDate();
    const fallbackStart = Date.parse(`${baseIso}T00:00:00Z`);
    const minMs = datedMs.length > 0 ? Math.min(...datedMs) : fallbackStart;
    const rawMaxMs = datedMs.length > 0 ? Math.max(...datedMs) + 86_400_000 : fallbackStart + 13 * 86_400_000;
    const maxMs = Math.max(rawMaxMs, minMs + 4 * 86_400_000);
    const tickCount = 6;
    const ticks: Array<{ iso: string; label: string }> = [];
    for (let i = 0; i < tickCount; i += 1) {
      const ms = minMs + ((maxMs - minMs) * i) / (tickCount - 1);
      const iso = new Date(ms).toISOString().slice(0, 10);
      ticks.push({ iso, label: formatShortDate(iso) });
    }
    return {
      minIso: new Date(minMs).toISOString().slice(0, 10),
      maxIso: new Date(maxMs).toISOString().slice(0, 10),
      ticks,
    };
  }, [ganttRows, planningDate]);

  // Over-billed summary for live HANA procure header
  const overBilledPos = useMemo(
    () => hanaProcureOrders.filter((po) => po.grIrImbalanceQty > 0),
    [hanaProcureOrders],
  );

  const openEbanRows = hanaWmPmQm.openEban.length > 0 ? hanaWmPmQm.openEban : liveHanaMrpStats.openReqs;
  const openPlafRows = hanaWmPmQm.openPlaf.length > 0 ? hanaWmPmQm.openPlaf : liveHanaMrpStats.openPlafs;
  const openPbimRows = hanaWmPmQm.openPbim.length > 0 ? hanaWmPmQm.openPbim : liveHanaMrpStats.pirs;

  return (
    <>
      <div className="page-header">
        <div className="page-header-left">
          <h1 className="page-title">Planning</h1>
          {subtab !== "hana-mrp" && isLiveServerConnected && liveMd07Cockpit && (
            <div className="inline-metric num" data-testid="planning-summary-strip">
              {[
                liveMd07Cockpit.criticalCount > 0 ? (
                  <span key="crit" style={{ color: "var(--err-ink)" }}>
                    {liveMd07Cockpit.criticalCount} critical
                  </span>
                ) : null,
                liveMd07Cockpit.warningCount > 0 ? (
                  <span key="warn" style={{ color: "var(--warn-ink)" }}>
                    {liveMd07Cockpit.warningCount} warning
                  </span>
                ) : null,
                (() => {
                  const totalSuggested =
                    liveMd07Cockpit.totalConvertibleWo +
                    liveMd07Cockpit.totalConvertiblePr +
                    liveMd07Cockpit.totalConvertibleSto;
                  if (totalSuggested <= 0) return null;
                  return (
                    <span key="conv">
                      {totalSuggested} suggested {totalSuggested === 1 ? "order" : "orders"} ready (
                      {[
                        liveMd07Cockpit.totalConvertibleWo > 0
                          ? `${liveMd07Cockpit.totalConvertibleWo} to build`
                          : "",
                        liveMd07Cockpit.totalConvertiblePr > 0
                          ? `${liveMd07Cockpit.totalConvertiblePr} to buy`
                          : "",
                        liveMd07Cockpit.totalConvertibleSto > 0
                          ? `${liveMd07Cockpit.totalConvertibleSto} to transfer`
                          : "",
                      ]
                        .filter(Boolean)
                        .join(", ")}
                      )
                    </span>
                  );
                })(),
              ]
                .filter(Boolean)
                .flatMap((node, idx) =>
                  idx > 0
                    ? [
                        <span key={`sep-${idx}`} className="metric-sep" aria-hidden="true">
                          ·
                        </span>,
                        node,
                      ]
                    : [node],
                )}
            </div>
          )}
        </div>
        {subtab !== "hana-mrp" && (
          <div className="page-actions" style={{ flexWrap: "wrap" }}>
            <OpenEscalationsChip
              departments={PLANNING_ESCALATION_DEPARTMENTS}
              defaultFilterDepartment="operations"
            />
            <button
              type="button"
              className="btn"
              data-testid="planning-shortage-analyzer-btn"
              onClick={() => setShortageAnalyzerOpen(true)}
            >
              <Sparkles size={13} />
              <span>Shortage analyzer</span>
            </button>
            {subtab === "cm25" && canPlan && (
              <button
                type="button"
                className="btn"
                data-testid="open-breakdown-drawer-btn"
                onClick={() => setBreakdownDrawerOpen(true)}
              >
                <Plus size={13} />
                <span>Log breakdown</span>
              </button>
            )}
            {isLiveServerConnected && canPlan && (
              <>
                <button
                  type="button"
                  className="btn btn-primary"
                  data-testid="run-mrp-btn"
                  disabled={runningMrp}
                  onClick={() => void handleRunMrp()}
                >
                  <RefreshCw size={13} />
                  <span>{runningMrp ? "Running MRP…" : "Run MRP"}</span>
                </button>
                <RowActionMenu
                  menuLabel="MRP run options"
                  overflow={[
                    {
                      label: `Run full regenerative MRP${mrpRunMode === "regenerative" ? " (active)" : ""}`,
                      disabled: runningMrp,
                      onClick: () => void handleRunMrp("regenerative"),
                    },
                    {
                      label: `Run net-change MRP${mrpRunMode === "netch" ? " (active)" : ""}`,
                      disabled: runningMrp,
                      onClick: () => void handleRunMrp("netch"),
                    },
                  ]}
                />
              </>
            )}
          </div>
        )}
      </div>

      <div className="subtabs" role="tablist" style={{ flexWrap: "wrap" }}>
        <button
          type="button"
          role="tab"
          aria-selected={subtab === "md07"}
          className={`subtab${subtab === "md07" ? " active" : ""}`}
          data-testid="planning-tab-md07"
          title={showSapCodes ? "MD07 MRP exceptions" : "Planning exceptions"}
          onClick={() => setSubtab("md07")}
        >
          <AlertTriangle size={13} />
          <span>Exceptions</span>
          {md07BadgeCount > 0 && <span className="tab-count num">{md07BadgeCount}</span>}
        </button>
        <button
          type="button"
          role="tab"
          aria-selected={subtab === "md04"}
          className={`subtab${subtab === "md04" ? " active" : ""}`}
          data-testid="planning-tab-md04"
          title={showSapCodes ? "MD04 stock and requirements pegging" : "Supply & Demand pegging"}
          onClick={() => setSubtab("md04")}
        >
          <Activity size={13} />
          <span>Supply &amp; Demand</span>
        </button>
        <button
          type="button"
          role="tab"
          aria-selected={subtab === "cm25"}
          className={`subtab${subtab === "cm25" ? " active" : ""}`}
          data-testid="planning-tab-cm25"
          title={showSapCodes ? "CM25 work center capacity schedule" : "Work center capacity schedule"}
          onClick={() => setSubtab("cm25")}
        >
          <Wrench size={13} />
          <span>Capacity</span>
        </button>
        <button
          type="button"
          role="tab"
          aria-selected={subtab === "whatif"}
          className={`subtab${subtab === "whatif" ? " active" : ""}`}
          data-testid="planning-tab-whatif"
          title="Scenario simulation"
          onClick={() => setSubtab("whatif")}
        >
          <Play size={13} />
          <span>What-if</span>
        </button>
        {profileConfig.showHanaTabs && (
          <button
            type="button"
            role="tab"
            aria-selected={subtab === "hana-mrp"}
            className={`subtab${subtab === "hana-mrp" ? " active" : ""}`}
            onClick={() => setSubtab("hana-mrp")}
            data-testid="hana-mrp-tab"
          >
            <Database size={13} />
            <span>SAP HANA MRP</span>
          </button>
        )}
      </div>

      {isLiveServerConnected && subtab !== "hana-mrp" && (
        <div className="filter-bar" style={{ justifyContent: "flex-start", gap: 8 }}>
          <select
            id="mrp-plant-filter"
            aria-label="Plant"
            className="select inline-select"
            value={plantFilter}
            onChange={(e) => setPlantFilter(e.target.value)}
            style={{ height: 30, minWidth: 112 }}
          >
            <option value="">All plants</option>
            {availablePlants.map((p) => (
              <option key={p} value={p}>{p}</option>
            ))}
          </select>
          <select
            id="mrp-controller-filter"
            aria-label="Planner"
            className="select inline-select"
            value={controllerFilter}
            onChange={(e) => setControllerFilter(e.target.value)}
            style={{ height: 30, minWidth: 132 }}
          >
            <option value="">All planners</option>
            {availablePlanners.map((c) => (
              <option key={c} value={c}>
                {formatPlannerGroup(c)}
              </option>
            ))}
          </select>
          <label className="table-search" style={{ height: 30, width: 220 }}>
            <Search size={13} style={{ flexShrink: 0 }} />
            <input
              id="mrp-part-filter"
              type="search"
              aria-label="Search parts"
              placeholder="Search parts…"
              value={partFilter}
              onChange={(e) => setPartFilter(e.target.value)}
            />
          </label>
          <label
            className="btn"
            style={{
              position: "relative",
              height: 30,
              minHeight: 30,
              padding: "0 10px",
              gap: 6,
              cursor: "pointer",
              fontWeight: 450,
              color: "var(--ink-secondary)",
            }}
            title={`Planning horizon date (${planningDate})`}
          >
            <Calendar size={13} style={{ color: "var(--ink-muted)" }} />
            <span className="num">As of {formatShortDate(planningDate)}</span>
            <input
              id="mrp-planning-date"
              type="date"
              aria-label="Planning date"
              value={planningDate}
              onChange={(e) => setPlanningDate(e.target.value)}
              style={{
                position: "absolute",
                inset: 0,
                opacity: 0,
                width: "100%",
                height: "100%",
                cursor: "pointer",
              }}
            />
          </label>
          {subtab === "md07" && (
            <button
              type="button"
              className={`filter-chip${showAllMd07PlannedOrders ? " active" : ""}`}
              data-testid="md07-show-all-planned-toggle"
              aria-pressed={showAllMd07PlannedOrders}
              style={{ height: 30 }}
              onClick={() => setShowAllMd07PlannedOrders((prev) => !prev)}
            >
              <span>Show all planned orders</span>
              {hiddenPlannedRowsCount > 0 && (
                <span className="num cell-muted">+{hiddenPlannedRowsCount}</span>
              )}
            </button>
          )}
          {(plantFilter || controllerFilter || partFilter) && (
            <button
              type="button"
              className="btn btn-ghost"
              style={{ height: 30 }}
              onClick={() => {
                setPlantFilter("");
                setControllerFilter("");
                setPartFilter("");
              }}
            >
              Clear
            </button>
          )}
          {subtab === "md04" && selectedPloIds.size > 0 && canPlan && (
            <button
              type="button"
              className="btn btn-primary"
              data-testid="batch-convert-plo-btn"
              style={{ marginLeft: "auto", height: 30 }}
              onClick={() => void handleBatchConvertSelected()}
            >
              <ArrowRightLeft size={12} />
              <span>Batch convert ({selectedPloIds.size})</span>
            </button>
          )}
        </div>
      )}

      {subtab === "cm25" && (
        <div className="card">
          <div className="card-header">
            <h2 className="card-title">Work center capacity schedule</h2>
            <div style={{ display: "flex", gap: 8, flexWrap: "wrap" }}>
              <span className="rush-pill">
                <Flame size={10} />
                <span>Rush</span>
              </span>
              <span className="badge badge-amber">High</span>
              <span className="badge badge-teal">Scheduled job</span>
              <span className="badge badge-red">Maintenance outage</span>
            </div>
          </div>
          <div>
            {ganttRows.length === 0 ? (
              <div className="card-body" style={{ color: "var(--text-muted)", fontSize: "var(--text-sm)" }}>
                No work centers or scheduled operations yet. Add work centers in Master Data and create a work order to level shop capacity.
              </div>
            ) : (
              <>
                <div
                  className="gantt-row"
                  data-testid="cm25-calendar-axis"
                  style={{
                    paddingTop: 6,
                    paddingBottom: 6,
                    background: "var(--bg-subtle, var(--bg-panel))",
                    borderBottom: "1px solid var(--border-hairline)",
                    alignItems: "center",
                  }}
                >
                  <div className="kpi-label" style={{ margin: 0 }}>
                    Work Center
                  </div>
                  <div
                    style={{
                      display: "flex",
                      justifyContent: "space-between",
                      alignItems: "center",
                      fontSize: "var(--text-xs)",
                      color: "var(--text-muted)",
                    }}
                  >
                    {cm25CalendarAxis.ticks.map((t, i) => (
                      <span key={`${t.iso}-${i}`} className="num" title={t.iso}>
                        {t.label}
                      </span>
                    ))}
                  </div>
                  <div className="kpi-label" style={{ margin: 0, textAlign: "right" }}>
                    Peak Load
                  </div>
                </div>
                {ganttRows.map((wc) => {
                const rankOf = (b: Cm25Bar) =>
                  b.priorityRank !== undefined
                    ? b.priorityRank
                    : b.isRush || b.priority?.toLowerCase() === "rush"
                      ? 0
                      : b.priority?.toLowerCase() === "high"
                        ? 1
                        : 2;
                const jobBars = wc.bars
                  .filter((b) => b.kind === "job")
                  .sort((a, b) => {
                    const prDiff = rankOf(a) - rankOf(b);
                    if (prDiff !== 0) return prDiff;
                    const startDiff = (a.startDate || "9999-12-31").localeCompare(b.startDate || "9999-12-31");
                    if (startDiff !== 0) return startDiff;
                    const dueDiff = (a.dueDate || "9999-12-31").localeCompare(b.dueDate || "9999-12-31");
                    if (dueDiff !== 0) return dueDiff;
                    return (a.opSeq ?? 0) - (b.opSeq ?? 0);
                  });
                const outageBars = wc.bars.filter((b) => b.kind === "pm-outage");
                const renderSwimlaneBar = (bar: Cm25Bar) => {
                  const isOutage = bar.kind === "pm-outage";
                  const rank = rankOf(bar);
                  const isRush = !isOutage && rank === 0;
                  const isHigh = !isOutage && rank === 1;
                  const barLeft = Math.max(0, Math.min(90, bar.startPct));
                  const barWidth = Math.max(8, Math.min(100 - barLeft, bar.widthPct));
                  const onInspectBar = () => {
                    setSelectedId(bar.id);
                    inspect({
                      id: bar.id,
                      kind: isOutage
                        ? "Maintenance Breakdown"
                        : isRush
                          ? "Rush Scheduled Operation"
                          : isHigh
                            ? "High-Priority Operation"
                            : "Scheduled Operation",
                      area: "operations",
                      title: bar.label,
                      status: {
                        label: isOutage ? "Machine Down" : isRush ? "RUSH (Rank 0)" : isHigh ? "HIGH (Rank 1)" : "Scheduled",
                        tone: isOutage || isRush ? "red" : isHigh ? "amber" : "teal",
                      },
                      deepLink: `bomcad://${activeTenant}/operations/planning/cm25/${bar.id}`,
                      sections: [
                        {
                          title: "Work Center Capacity",
                          items: [
                            { label: "Work Center", value: wc.workCenterId, mono: true },
                            { label: "Plant", value: wc.plant, mono: true },
                            { label: "Utilization", value: `${wc.utilizationPct}%`, mono: true },
                            ...(!isOutage
                              ? [
                                  {
                                    label: "Priority Rank",
                                    value:
                                      rank === 0 ? "0 · RUSH (Top of Queue)" : rank === 1 ? "1 · HIGH" : `${rank} · Normal`,
                                    tone: (rank === 0 ? "red" : rank === 1 ? "amber" : undefined) as "red" | "amber" | undefined,
                                  },
                                ]
                              : []),
                            ...(bar.startDate ? [{ label: "Start Date", value: bar.startDate, mono: true }] : []),
                            ...(bar.dueDate ? [{ label: "Finish Date", value: bar.dueDate, mono: true }] : []),
                            ...(bar.ctpDate ? [{ label: "CTP Date", value: bar.ctpDate, mono: true }] : []),
                            ...(bar.delayDays !== undefined && bar.delayDays > 0
                              ? [{ label: "Delay", value: `+${countOf(bar.delayDays, "day")}`, mono: true, tone: "red" as const }]
                              : []),
                            { label: "Detail", value: bar.detail },
                          ],
                        },
                      ],
                    });
                  };
                  return (
                    <div
                      key={bar.id}
                      data-testid={`cm25-bar-${bar.id}`}
                      data-priority-rank={isOutage ? undefined : String(rank)}
                      onClick={onInspectBar}
                      title={bar.detail}
                      style={{
                        display: "flex",
                        flexDirection: "column",
                        gap: 4,
                        padding: "5px 8px",
                        borderRadius: "var(--radius-sm)",
                        border:
                          selectedId === bar.id
                            ? "1.5px solid var(--selection-amber)"
                            : isOutage || isRush
                              ? "1px solid var(--status-red)"
                              : isHigh
                                ? "1px solid var(--status-amber, var(--status-orange))"
                                : "1px solid var(--border-hairline)",
                        background: isOutage ? "var(--bg-elevated)" : "var(--bg-card)",
                        cursor: "pointer",
                      }}
                    >
                      <div
                        style={{
                          display: "flex",
                          alignItems: "center",
                          justifyContent: "space-between",
                          gap: 8,
                          flexWrap: "wrap",
                        }}
                      >
                        <div style={{ display: "flex", alignItems: "center", gap: 6, minWidth: 0, flex: 1, flexWrap: "wrap" }}>
                          {isRush && (
                            <span
                              className="rush-pill"
                              data-testid={`cm25-rush-pill-${bar.id}`}
                              style={{ flexShrink: 0 }}
                            >
                              <Flame size={10} />
                              <span>RUSH</span>
                            </span>
                          )}
                          {isHigh && (
                            <span
                              className="badge badge-amber"
                              data-testid={`cm25-high-pill-${bar.id}`}
                              style={{ flexShrink: 0, fontSize: 10 }}
                            >
                              HIGH
                            </span>
                          )}
                          <span
                            className={`badge ${isOutage ? "badge-red" : "badge-teal"}`}
                            style={{ flexShrink: 0, fontSize: 10 }}
                          >
                            {isOutage ? "Outage" : "Job"}
                          </span>
                          <span
                            className="mono"
                            style={{
                              fontSize: "var(--text-xs)",
                              fontWeight: 650,
                              color: "var(--text-primary)",
                              overflow: "hidden",
                              textOverflow: "ellipsis",
                              whiteSpace: "nowrap",
                            }}
                          >
                            {bar.label}
                          </span>
                          {(bar.startDate || bar.dueDate) && (
                            <span
                              className="num"
                              data-testid={`cm25-bar-dates-${bar.id}`}
                              title={`${bar.startDate || "TBD"} → ${bar.dueDate || "TBD"}`}
                              style={{
                                fontSize: "var(--text-xs)",
                                color: "var(--text-secondary)",
                                whiteSpace: "nowrap",
                              }}
                            >
                              {bar.startDate ? formatShortDate(bar.startDate) : "TBD"} →{" "}
                              {bar.dueDate ? formatShortDate(bar.dueDate) : "TBD"}
                            </span>
                          )}
                          {!isOutage && bar.delayDays !== undefined && bar.delayDays > 0 && (
                            <span className="badge badge-red num" style={{ fontSize: 10 }}>
                              +{bar.delayDays}d late
                            </span>
                          )}
                        </div>
                        <div style={{ display: "inline-flex", gap: 6, flexShrink: 0 }}>
                          {canPlan && !isOutage && bar.workOrderId && (
                            <button
                              type="button"
                              className={`btn ${isRush ? "btn-danger" : ""}`}
                              data-testid={`cm25-toggle-rush-${bar.workOrderId}`}
                              disabled={togglingRushWoId === bar.workOrderId}
                              style={{ padding: "2px 8px", fontSize: "var(--text-xs)" }}
                              title={
                                isRush
                                  ? "Clear Rush priority and return to normal queue"
                                  : "Promote to Rush (P0) at top of work center queue"
                              }
                              onClick={(e) => {
                                e.stopPropagation();
                                void handleToggleCm25Rush(bar);
                              }}
                            >
                              <Flame size={11} />
                              <span>
                                {togglingRushWoId === bar.workOrderId
                                  ? "Updating…"
                                  : isRush
                                    ? "Clear Rush"
                                    : "Rush"}
                              </span>
                            </button>
                          )}
                          {canPlan && isLiveServerConnected && isOutage && bar.outageId && (
                            <button
                              type="button"
                              className="btn"
                              style={{ padding: "2px 8px", fontSize: "var(--text-xs)" }}
                              onClick={(e) => {
                                e.stopPropagation();
                                void handleResolveBreakdown(bar.outageId!);
                              }}
                            >
                              Resolve
                            </button>
                          )}
                          {canPlan && isLiveServerConnected && !isOutage && (bar.workOrderId || bar.plannedOrderId) && (
                            <button
                              type="button"
                              className="btn"
                              style={{ padding: "2px 8px", fontSize: "var(--text-xs)" }}
                              onClick={(e) => {
                                e.stopPropagation();
                                const targetPlant = (bar.plant || wc.plant || "").trim();
                                const toIsoDay = (v?: string) =>
                                  v && /^\d{4}-\d{2}-\d{2}/.test(v) ? v.slice(0, 10) : "";
                                const initialStart = toIsoDay(bar.startDate) || planningDate || todayIsoDate();
                                const initialDue = toIsoDay(bar.dueDate) || initialStart;
                                setDispatchTarget({
                                  workOrderId: bar.workOrderId,
                                  plannedOrderId: bar.plannedOrderId,
                                  opSeq: bar.opSeq ?? 10,
                                  currentWc: wc.workCenterId,
                                  plantId: targetPlant,
                                  startDate: initialStart,
                                  dueDate: initialDue,
                                });
                                setDispatchAltWc(wc.workCenterId);
                                setDispatchStartDate(initialStart);
                                setDispatchDueDate(initialDue);
                              }}
                            >
                              Dispatch / Reschedule
                            </button>
                          )}
                        </div>
                      </div>
                      <div
                        className="gantt-track"
                        style={{ height: 12 }}
                        aria-label={`${wc.name} ${bar.label} timeline`}
                      >
                        <div
                          className={`gantt-bar ${bar.kind}${selectedId === bar.id ? " selected" : ""}`}
                          style={{
                            left: `${barLeft}%`,
                            width: `${barWidth}%`,
                            top: 1,
                            bottom: 1,
                            padding: 0,
                            ...(isRush
                              ? { background: "var(--status-red)" }
                              : isHigh
                                ? { background: "var(--status-orange)" }
                                : {}),
                          }}
                        />
                      </div>
                    </div>
                  );
                };

                return (
                  <div className="gantt-row" key={wc.workCenterId} style={{ alignItems: "start" }}>
                    <div style={{ paddingTop: 4 }}>
                      <div style={{ display: "flex", alignItems: "center", gap: 6, flexWrap: "wrap" }}>
                        <span className="mono" style={{ fontWeight: 700, fontSize: "var(--text-xs)" }}>
                          {wc.workCenterId}
                        </span>
                        {wc.isBottleneck && <span className="badge badge-red">Bottleneck</span>}
                      </div>
                      <div style={{ fontSize: "var(--text-xs)", color: "var(--text-secondary)" }}>
                        {wc.name} ({wc.plant})
                      </div>
                    </div>
                    <div
                      style={{ display: "flex", flexDirection: "column", gap: 6, minWidth: 0 }}
                      aria-label={`${wc.name} schedule`}
                    >
                      {jobBars.length > 0 && (
                        <div style={{ display: "flex", flexDirection: "column", gap: 5 }}>
                          {jobBars.map(renderSwimlaneBar)}
                        </div>
                      )}
                      {outageBars.length > 0 && (
                        <div
                          style={{
                            display: "flex",
                            flexDirection: "column",
                            gap: 5,
                            paddingTop: jobBars.length > 0 ? 5 : 0,
                            borderTop: jobBars.length > 0 ? "1px dashed var(--border-hairline)" : undefined,
                          }}
                        >
                          {outageBars.map(renderSwimlaneBar)}
                        </div>
                      )}
                      {wc.bars.length === 0 && (
                        <div style={{ fontSize: "var(--text-xs)", color: "var(--text-muted)", padding: "4px 0" }}>
                          No scheduled operations or breakdowns
                        </div>
                      )}
                    </div>
                    <div
                      className="num"
                      data-testid={`cm25-util-${wc.workCenterId}`}
                      style={{
                        textAlign: "right",
                        fontWeight: 650,
                        paddingTop: 4,
                        color: wc.utilizationPct >= 95 ? "var(--status-red)" : undefined,
                      }}
                    >
                      <div>{wc.utilizationPct}%</div>
                      {wc.avgUtilizationPct !== undefined && wc.avgUtilizationPct !== wc.utilizationPct && (
                        <div style={{ fontSize: 10, fontWeight: 500, color: "var(--text-muted)" }}>
                          avg {wc.avgUtilizationPct}%
                        </div>
                      )}
                    </div>
                  </div>
                );
              })}
              </>
            )}
          </div>
        </div>
      )}

      {subtab === "md04" && (
        <div style={{ display: "flex", flexDirection: "column", gap: "var(--gap-md)" }}>
          {!isLiveServerConnected && selectedPloIds.size > 0 && canPlan && (
            <div className="filter-bar" style={{ justifyContent: "flex-end" }}>
              <button
                type="button"
                className="btn btn-primary"
                data-testid="batch-convert-plo-btn"
                onClick={() => void handleBatchConvertSelected()}
              >
                <ArrowRightLeft size={12} />
                <span>Batch convert ({selectedPloIds.size})</span>
              </button>
            </div>
          )}
          {renderMd04Table(md04Rows, (row) => {
            setSelectedId(row.id);
            const docLabel = formatPlanningDocumentLabel(row.docRef).label;
            inspect({
              id: docLabel,
              kind: row.mrpElement,
              area: "operations",
              title: `${row.partId} (${row.plant})`,
              status: {
                label: row.exception ?? "Balanced",
                tone: row.exception ? "red" : "green",
              },
              deepLink: `bomcad://${activeTenant}/operations/planning/md04/${row.docRef}`,
              sections: [
                {
                  title: "Supply & demand",
                  items: [
                    { label: "Requirement date", value: formatShortDate(row.date, true) },
                    { label: "Delta qty", value: String(row.deltaQty) },
                    { label: "Projected avail", value: String(row.projectedAvail) },
                    { label: "Pegged to", value: row.peggedTo },
                    ...(row.plannedOrderKind
                      ? [{ label: "Planned order kind", value: formatEnumLabel(row.plannedOrderKind) }]
                      : []),
                    ...(row.sourcePlant ? [{ label: "Source plant", value: row.sourcePlant }] : []),
                  ],
                },
              ],
            });
          })}

          {(filteredMd04OtherPlants.length > 0 || filteredMd04InboundTransfers.length > 0) && (
            <div className="card" data-testid="md04-multi-plant-panel">
              <div className="card-header" style={{ flexWrap: "wrap", gap: 8 }}>
                <h2 className="card-title">
                  <Truck size={14} />
                  <span>Sibling plant stock &amp; inbound transfers</span>
                </h2>
                <div style={{ display: "flex", gap: 6, flexWrap: "wrap" }}>
                  <span className="badge badge-teal num">
                    {countOf(filteredMd04OtherPlants.filter((r) => parseDecimal(r.recommended_expedite_qty) > 0).length, "rescue recommendation")}
                  </span>
                  <span className="badge badge-blue num">
                    {countOf(filteredMd04InboundTransfers.length, "active inbound STO")}
                  </span>
                </div>
              </div>

              {filteredMd04OtherPlants.length > 0 && (
                <div className="table-wrap">
                  <table className="data-table stack-on-phone">
                    <thead>
                      <tr>
                        <th>Part</th>
                        <th>Active plant shortage</th>
                        <th>Sibling plant</th>
                        <th className="align-right">Unrestricted / Net avail</th>
                        <th className="align-right">Recommended rescue</th>
                        <th className="align-right">Action</th>
                      </tr>
                    </thead>
                    <tbody>
                      {filteredMd04OtherPlants.map((row) => {
                        const netAvail = parseDecimal(row.net_available_qty);
                        const recQty = parseDecimal(row.recommended_expedite_qty);
                        const shortage = parseDecimal(row.active_plant_shortage_qty);
                        const transferKey = `${row.part_id}|${row.plant_id}|${row.active_plant_id}`;
                        const isBusy = expeditingTransferKey === transferKey;
                        return (
                          <tr
                            key={`${row.part_id}-${row.plant_id}-${row.active_plant_id}`}
                            data-testid={`md04-sibling-row-${row.part_id}-${row.plant_id}`}
                          >
                            <td className="mono nowrap" style={{ fontWeight: 650 }}>{row.part_id}</td>
                            <td data-label="Active plant shortage">
                              <div style={{ display: "flex", alignItems: "center", gap: 6, flexWrap: "wrap" }}>
                                <span>{row.active_plant_id}</span>
                                {shortage > 0 ? (
                                  <span className="badge badge-red num">Short {row.active_plant_shortage_qty}</span>
                                ) : (
                                  <span className="badge badge-green">Balanced</span>
                                )}
                              </div>
                            </td>
                            <td data-label="Sibling plant">
                              <div style={{ fontWeight: 600 }}>{row.plant_name}</div>
                              <div style={{ fontSize: "var(--text-xs)", color: "var(--text-muted)" }}>
                                {row.plant_id}
                              </div>
                            </td>
                            <td data-label="Unrestricted / Net avail" className="align-right num">
                              <div>{row.net_available_qty} avail</div>
                              <div style={{ fontSize: "var(--text-xs)", color: "var(--text-muted)" }}>
                                {row.unrestricted_qty} shelf · {row.in_transit_in_qty} in transit
                              </div>
                            </td>
                            <td data-label="Recommended rescue" className="align-right num">
                              {recQty > 0 ? (
                                <span className={`badge ${row.can_cover_shortage ? "badge-green" : "badge-amber"} num`}>
                                  {row.recommended_expedite_qty} {row.can_cover_shortage ? "(Covers full)" : "(Partial)"}
                                </span>
                              ) : (
                                <span style={{ color: "var(--text-muted)" }}>—</span>
                              )}
                            </td>
                            <td className="align-right" onClick={(e) => e.stopPropagation()}>
                              <RowActionMenu
                                primary={
                                  canExpediteTransfer && netAvail > 0
                                    ? {
                                        label: isBusy
                                          ? caps.can_post_stock
                                            ? "Dispatching…"
                                            : "Queueing…"
                                          : caps.can_post_stock
                                            ? "Expedite transfer"
                                            : "Queue expedite transfer",
                                        disabled: isBusy,
                                        testId: `md04-expedite-transfer-${row.part_id}-${row.plant_id}`,
                                        onClick: () => void handleExpediteMd04Transfer(row),
                                      }
                                    : undefined
                                }
                                menuLabel={`Transfer actions for ${row.part_id} from ${row.plant_id}`}
                              />
                            </td>
                          </tr>
                        );
                      })}
                    </tbody>
                  </table>
                </div>
              )}

              {filteredMd04InboundTransfers.length > 0 && (
                <div
                  data-testid="md04-inbound-transfers"
                  style={{ borderTop: "1px solid var(--border-hairline)" }}
                >
                  <div
                    style={{
                      padding: "8px 14px",
                      fontSize: "var(--text-xs)",
                      fontWeight: 650,
                      color: "var(--text-muted)",
                      background: "var(--bg-panel)",
                    }}
                  >
                    ACTIVE INBOUND TRANSFERS ({filteredMd04InboundTransfers.length})
                  </div>
                  <div className="table-wrap">
                    <table className="data-table stack-on-phone">
                      <thead>
                        <tr>
                          <th>STO #</th>
                          <th>Part</th>
                          <th>Route</th>
                          <th className="align-right">In transit / Ordered</th>
                          <th>Due</th>
                          <th>Status</th>
                        </tr>
                      </thead>
                      <tbody>
                        {filteredMd04InboundTransfers.map((t) => (
                          <tr key={t.transfer_id} data-testid={`md04-inbound-sto-${t.transfer_id}`}>
                            <td className="mono nowrap" style={{ fontWeight: 650 }}>{t.transfer_id}</td>
                            <td data-label="Part" className="mono nowrap">{t.part_id}</td>
                            <td data-label="Route" className="nowrap">{t.from_plant_id} → {t.to_plant_id}</td>
                            <td data-label="In transit / Ordered" className="align-right num nowrap">
                              {t.qty_in_transit} / {t.qty_ordered}
                            </td>
                            <td data-label="Due" className="num date-cell" title={t.due_date || undefined}>
                              {formatShortDate(t.due_date)}
                            </td>
                            <td data-label="Status">
                              <div style={{ display: "inline-flex", gap: 4, alignItems: "center", flexWrap: "wrap" }}>
                                <span className="badge badge-blue">{formatStatusLabel(t.status)}</span>
                                {t.priority && t.priority !== "normal" && (
                                  <span className="badge badge-orange">{formatEnumLabel(t.priority)}</span>
                                )}
                              </div>
                            </td>
                          </tr>
                        ))}
                      </tbody>
                    </table>
                  </div>
                </div>
              )}
            </div>
          )}
        </div>
      )}

      {subtab === "md07" && (
        <div style={{ display: "flex", flexDirection: "column", gap: "var(--gap-lg)" }}>
          {isLiveServerConnected && liveMd07Cockpit ? (
            <>
              <div className="table-wrap">
                <table className="data-table stack-on-phone" style={{ width: "100%", tableLayout: "fixed" }}>
                  <colgroup>
                    <col style={{ width: 82 }} />
                    <col style={{ width: 54 }} />
                    <col style={{ width: 158 }} />
                    <col style={{ width: 92 }} />
                    <col style={{ width: 84 }} />
                    <col style={{ width: 102 }} />
                    <col style={{ width: 124 }} />
                    <col />
                    <col style={{ width: 104 }} />
                  </colgroup>
                  <thead>
                    <tr>
                      <th className="sortable" onClick={() => toggleMd07Sort("actionPriority")}>
                        <span style={{ display: "inline-flex", alignItems: "center", gap: 4 }}>
                          Priority
                          {md07Sort?.key === "actionPriority" &&
                            (md07Sort.dir === "asc" ? <ArrowUp size={11} /> : <ArrowDown size={11} />)}
                        </span>
                      </th>
                      <th className="sortable" onClick={() => toggleMd07Sort("plantId")}>
                        <span style={{ display: "inline-flex", alignItems: "center", gap: 4 }}>
                          Plant
                          {md07Sort?.key === "plantId" &&
                            (md07Sort.dir === "asc" ? <ArrowUp size={11} /> : <ArrowDown size={11} />)}
                        </span>
                      </th>
                      <th className="sortable" onClick={() => toggleMd07Sort("partId")}>
                        <span style={{ display: "inline-flex", alignItems: "center", gap: 4 }}>
                          Part
                          {md07Sort?.key === "partId" &&
                            (md07Sort.dir === "asc" ? <ArrowUp size={11} /> : <ArrowDown size={11} />)}
                        </span>
                      </th>
                      <th className="sortable" onClick={() => toggleMd07Sort("mrpController")}>
                        <span style={{ display: "inline-flex", alignItems: "center", gap: 4 }}>
                          Planner
                          {md07Sort?.key === "mrpController" &&
                            (md07Sort.dir === "asc" ? <ArrowUp size={11} /> : <ArrowDown size={11} />)}
                        </span>
                      </th>
                      <th
                        className="sortable align-right"
                        title="On hand / Safety stock"
                        onClick={() => toggleMd07Sort("onHand")}
                      >
                        <span style={{ display: "inline-flex", alignItems: "center", gap: 4, justifyContent: "flex-end" }}>
                          On hand
                          {md07Sort?.key === "onHand" &&
                            (md07Sort.dir === "asc" ? <ArrowUp size={11} /> : <ArrowDown size={11} />)}
                        </span>
                      </th>
                      <th
                        className="sortable align-right"
                        title={
                          showSapCodes
                            ? "Stock days of supply / Receipt days of supply (RDS1 / RDS2)"
                            : "Stock days of supply / Receipt days of supply"
                        }
                        onClick={() => toggleMd07Sort("daysOfSupply")}
                      >
                        <span style={{ display: "inline-flex", alignItems: "center", gap: 4, justifyContent: "flex-end" }}>
                          Supply
                          {md07Sort?.key === "daysOfSupply" &&
                            (md07Sort.dir === "asc" ? <ArrowUp size={11} /> : <ArrowDown size={11} />)}
                        </span>
                      </th>
                      <th className="sortable align-right" onClick={() => toggleMd07Sort("plannedOrdersCount")}>
                        <span style={{ display: "inline-flex", alignItems: "center", gap: 4, justifyContent: "flex-end" }}>
                          Planned
                          {md07Sort?.key === "plannedOrdersCount" &&
                            (md07Sort.dir === "asc" ? <ArrowUp size={11} /> : <ArrowDown size={11} />)}
                        </span>
                      </th>
                      <th>Exceptions</th>
                      <th className="align-right">Actions</th>
                    </tr>
                  </thead>
                  <tbody>
                    {filteredSortedMd07Rows.length === 0 ? (
                      <tr>
                        <td
                          colSpan={9}
                          style={{ textAlign: "center", padding: "24px 12px", color: "var(--text-muted)", cursor: "default" }}
                        >
                          {plantFilter || controllerFilter || partFilter
                            ? showAllMd07PlannedOrders
                              ? "No matching parts with exceptions or planned orders."
                              : "No matching planning exceptions."
                            : showAllMd07PlannedOrders
                              ? "No parts with exceptions or planned orders yet. Run MRP after adding parts, stock, or customer orders."
                              : "No planning exceptions right now. Run MRP after adding parts, stock, or customer orders to flag shortages and schedule conflicts."}
                        </td>
                      </tr>
                    ) : (
                      filteredSortedMd07Rows.map((row) => {
                        const excEntries = Object.entries(row.exceptionGroupCounts);
                        const partName = partNameById.get(row.partId);
                        const md04Ctx = md04ContextByPartPlant.get(`${row.plantId}::${row.partId}`);
                        const needDateLabel = md04Ctx?.needDate ? `Need ${formatShortDate(md04Ctx.needDate)}` : "";
                        const needPegSummary = [
                          needDateLabel,
                          md04Ctx?.peggedTo ?? "",
                        ]
                          .filter(Boolean)
                          .join(" · ");
                        const overflow: RowActionItem[] = [];
                        if (row.convertibleWoOrderIds.length > 0 && (canReleaseProd || canPlan)) {
                          overflow.push({
                            label:
                              row.convertibleWoOrderIds.length > 1
                                ? `Convert to WO (${row.convertibleWoOrderIds.length})`
                                : "Convert to WO",
                            title: showSapCodes
                              ? "Convert planned orders to work orders (CO41)"
                              : "Convert planned orders to work orders",
                            onClick: () => void handleCollectiveMd07Convert(row.convertibleWoOrderIds, "wo"),
                          });
                        }
                        if (row.convertiblePrOrderIds.length > 0 && canCreateReq) {
                          overflow.push({
                            label:
                              row.convertiblePrOrderIds.length > 1
                                ? `Convert to PR (${row.convertiblePrOrderIds.length})`
                                : "Convert to PR",
                            title: showSapCodes
                              ? "Convert planned orders to purchase requisitions (MD14)"
                              : "Convert planned orders to purchase requisitions",
                            onClick: () => void handleCollectiveMd07Convert(row.convertiblePrOrderIds, "pr"),
                          });
                        }
                        if (row.convertibleStoOrderIds.length > 0 && canPlan) {
                          overflow.push({
                            label:
                              row.convertibleStoOrderIds.length > 1
                                ? `Convert to STO (${row.convertibleStoOrderIds.length})`
                                : "Convert to STO",
                            title: "Convert planned stock transfers to stock transfer orders",
                            onClick: () => void handleCollectiveMd07Convert(row.convertibleStoOrderIds, "sto"),
                          });
                        }

                        return (
                          <tr
                            key={row.id}
                            className={selectedId === row.id ? "selected" : undefined}
                            onClick={() => {
                              setSelectedId(row.id);
                              inspect({
                                id: `${row.plantId}:${row.partId}`,
                                kind: "Material coverage",
                                area: "operations",
                                title: `${row.partId} @ ${row.plantId}`,
                                status: {
                                  label:
                                    row.actionPriority === "critical"
                                      ? "Critical"
                                      : row.actionPriority === "warning"
                                        ? "Warning"
                                        : "Covered",
                                  tone:
                                    row.actionPriority === "critical"
                                      ? "red"
                                      : row.actionPriority === "warning"
                                        ? "orange"
                                        : "green",
                                },
                                deepLink: `bomcad://${activeTenant}/operations/planning/md07/${row.plantId}/${row.partId}`,
                                sections: [
                                  {
                                    title: "Coverage & exceptions",
                                    items: [
                                      ...(partName ? [{ label: "Description", value: partName }] : []),
                                      { label: "Planner", value: formatPlannerGroup(row.mrpController) },
                                      { label: "On hand / Safety", value: `${row.onHand} / ${row.safetyStock}` },
                                      { label: "Total demand", value: String(row.totalDemand) },
                                      {
                                        label: "Planned",
                                        value: formatPlannedOrders(row.plannedOrdersCount, row.totalPlannedOrderQty),
                                      },
                                      ...(md04Ctx?.needDate
                                        ? [{ label: "Earliest need", value: formatShortDate(md04Ctx.needDate, true) }]
                                        : []),
                                      ...(md04Ctx?.peggedTo
                                        ? [{ label: "Pegged demand", value: md04Ctx.peggedTo }]
                                        : []),
                                      {
                                        label: "Days of supply",
                                        value: formatSupplyDays(row.daysOfSupply, row.receiptDaysOfSupply),
                                      },
                                    ],
                                  },
                                ],
                              });
                            }}
                          >
                            <td className="nowrap">
                              <span
                                className={`status-signal ${
                                  row.actionPriority === "critical"
                                    ? "err"
                                    : row.actionPriority === "warning"
                                      ? "warn"
                                      : "ok"
                                }`}
                              >
                                <span className="dot" aria-hidden="true" />
                                <span>
                                  {row.actionPriority === "critical"
                                    ? "Critical"
                                    : row.actionPriority === "warning"
                                      ? "Warning"
                                      : "Covered"}
                                </span>
                              </span>
                            </td>
                            <td className="nowrap" data-label="Plant">
                              {row.plantId}
                            </td>
                            <td
                              className="lead-on-phone"
                              style={{ minWidth: 0 }}
                              title={partName ? `${row.partId} — ${partName}` : row.partId}
                            >
                              <div
                                className="mono"
                                style={{
                                  fontWeight: 500,
                                  overflow: "hidden",
                                  textOverflow: "ellipsis",
                                  whiteSpace: "nowrap",
                                }}
                              >
                                {row.partId}
                              </div>
                              {partName && (
                                <div
                                  className="cell-muted"
                                  style={{
                                    fontSize: 11,
                                    overflow: "hidden",
                                    textOverflow: "ellipsis",
                                    whiteSpace: "nowrap",
                                  }}
                                >
                                  {partName}
                                </div>
                              )}
                            </td>
                            <td className="nowrap cell-secondary" data-label="Planner" title={row.mrpController}>
                              {formatPlannerGroup(row.mrpController)}
                            </td>
                            <td className="align-right num" data-label="On hand">
                              <div className="nowrap">{row.onHand} ea</div>
                              <div className="cell-muted nowrap" style={{ fontSize: 11 }}>
                                Safety {row.safetyStock}
                              </div>
                            </td>
                            <td className="align-right num" data-label="Supply">
                              {row.daysOfSupply === null && row.receiptDaysOfSupply === null ? (
                                <span className="cell-muted">—</span>
                              ) : (
                                <>
                                  <div className="nowrap">
                                    {row.daysOfSupply !== null ? `${row.daysOfSupply}d cover` : "—"}
                                  </div>
                                  {row.receiptDaysOfSupply !== null &&
                                    row.receiptDaysOfSupply !== row.daysOfSupply && (
                                      <div className="cell-muted nowrap" style={{ fontSize: 11 }}>
                                        {row.receiptDaysOfSupply}d w/ receipts
                                      </div>
                                    )}
                                </>
                              )}
                            </td>
                            <td
                              className="align-right num"
                              data-label="Planned"
                              style={{ minWidth: 0 }}
                              title={needPegSummary || undefined}
                            >
                              <div className="nowrap">
                                {formatPlannedOrders(row.plannedOrdersCount, row.totalPlannedOrderQty)}
                              </div>
                              {needDateLabel && (
                                <div
                                  className="cell-muted"
                                  style={{
                                    fontSize: 11,
                                    overflow: "hidden",
                                    textOverflow: "ellipsis",
                                    whiteSpace: "nowrap",
                                  }}
                                >
                                  {needDateLabel}
                                </div>
                              )}
                            </td>
                            <td>
                              {excEntries.length === 0 ? (
                                row.actionPriority === "critical" ? (
                                  <span className="status-signal err">
                                    <span className="dot" aria-hidden="true" />
                                    <span>Action required</span>
                                  </span>
                                ) : (
                                  <span className="cell-muted">None</span>
                                )
                              ) : (
                                <div style={{ display: "flex", alignItems: "center", gap: 4, flexWrap: "wrap" }}>
                                  {excEntries.map(([g, cnt]) => {
                                    const gNum = Number(g);
                                    const isSevere = gNum === 2 || gNum === 3 || gNum === 7;
                                    const isWarn = gNum === 8;
                                    return (
                                      <span
                                        key={g}
                                        className="num"
                                        style={{
                                          display: "inline-flex",
                                          alignItems: "center",
                                          padding: "1px 6px",
                                          borderRadius: 4,
                                          fontSize: 11,
                                          fontWeight: 500,
                                          whiteSpace: "nowrap",
                                          background: isSevere
                                            ? "var(--status-red-bg)"
                                            : isWarn
                                              ? "rgba(217, 119, 6, 0.13)"
                                              : "var(--bg-subtle)",
                                          color: isSevere
                                            ? "var(--err-ink)"
                                            : isWarn
                                              ? "var(--warn-ink)"
                                              : "var(--ink-secondary)",
                                          border:
                                            isSevere || isWarn
                                              ? "1px solid transparent"
                                              : "1px solid var(--line-default)",
                                        }}
                                      >
                                        {EXCEPTION_GROUP_LABELS[gNum] ?? `Group ${g}`} · {cnt}
                                      </span>
                                    );
                                  })}
                                </div>
                              )}
                            </td>
                            <td className="align-right" onClick={(e) => e.stopPropagation()}>
                              <RowActionMenu
                                primary={{
                                  label: "Inspect",
                                  title: showSapCodes
                                    ? "Open supply & demand pegging (MD04)"
                                    : "Open supply & demand pegging",
                                  onClick: () => {
                                    setPlantFilter(row.plantId);
                                    setPartFilter(row.partId);
                                    setSubtab("md04");
                                  },
                                }}
                                overflow={overflow}
                                reserveOverflowSlot
                                menuLabel={`Actions for ${row.partId}`}
                              />
                            </td>
                          </tr>
                        );
                      })
                    )}
                  </tbody>
                </table>
              </div>

              {liveExceptions.length > 0 && (
                <section style={{ display: "flex", flexDirection: "column", gap: 8 }}>
                  <div style={{ display: "flex", alignItems: "baseline", gap: 8 }}>
                    <h2 className="card-title">Rescheduling actions</h2>
                    <span className="cell-muted num">{liveExceptions.length}</span>
                  </div>
                  <div className="table-wrap">
                    <table className="data-table stack-on-phone" style={{ width: "100%", tableLayout: "fixed" }}>
                      <colgroup>
                        <col style={{ width: 146 }} />
                        <col style={{ width: 196 }} />
                        <col />
                        <col style={{ width: 118 }} />
                        <col style={{ width: 48 }} />
                        <col style={{ width: 106 }} />
                        <col style={{ width: 184 }} />
                      </colgroup>
                      <thead>
                        <tr>
                          <th>Part / Plant</th>
                          <th>Document</th>
                          <th>Exception</th>
                          <th title="Scheduled / Recommended date">Date</th>
                          <th className="align-right">Qty</th>
                          <th>Status</th>
                          <th className="align-right">Action</th>
                        </tr>
                      </thead>
                      <tbody>
                        {liveExceptions.map((exc) => {
                          const triageStatus = resolveTriageStatus(exc);
                          const omduState = omduStatusByRef[exc.triageKey] ?? omduStatusByRef[exc.referenceId];
                          const trimmedRef = exc.referenceId.trim();
                          const docDisplay = formatPlanningDocumentLabel(trimmedRef);
                          const matchedPlo = plannedOrderById.get(trimmedRef);
                          const isTransferPartPlant = transferPartPlants.has(`${exc.plant}::${exc.partId}`);
                          const triageMeta = resolveExceptionTriageMeta(
                            exc,
                            matchedPlo,
                            isTransferPartPlant,
                          );
                          const humanMessage = formatPlanningExceptionMessage(exc);
                          const partName = partNameById.get(exc.partId);
                          const docPeg = peggedByDocRef.get(exc.referenceId);
                          const isPloRef = /^PLO-/i.test(trimmedRef) || Boolean(matchedPlo);
                          const isPoRef = /^PO-/i.test(trimmedRef);
                          const basePoRef = trimmedRef.replace(/-L\d+$/i, "").toUpperCase();
                          const isDraftPoRef = isPoRef && poStatusById.get(basePoRef) === "draft";
                          const isBucketRef = /^BUCKET-/i.test(trimmedRef) || isInitialStockRef(trimmedRef);
                          const canRescheduleExc = isPoRef
                            ? canPlan || canApprovePo || canCreatePo
                            : canPlan || canReleaseProd;
                          const canCancelDraftPo =
                            canApprovePo ||
                            canCreatePo ||
                            canCreateDraftPo ||
                            (canPlan && (!isLiveServerConnected || caps.can_write_draft || caps.can_edit_planning_params));
                          const canCancelExc = isPoRef
                            ? isDraftPoRef
                              ? canCancelDraftPo
                              : canApprovePo || canCreatePo
                            : canPlan || canReleaseProd;
                          const canPrimaryVerb =
                            triageMeta.primaryVerb === "cancel" ? canCancelExc : canRescheduleExc;
                          const fallbackTracePrimary = !canPrimaryVerb && isPoRef && triageMeta.primaryVerb === "cancel";
                          const displayTargetDate = resolveOmduTargetDate(
                            exc,
                            triageMeta.primaryVerb,
                            effectivePlanDate,
                          );
                          const excIsoDate = extractIsoDate(exc.date);
                          const recIsoDate = extractIsoDate(exc.recommendedDate);
                          const isPushOutExc = Boolean(recIsoDate && excIsoDate && recIsoDate > excIsoDate);
                          const overflowActions: RowActionItem[] = [
                            ...(!isBucketRef && !isPushOutExc && canRescheduleExc && triageMeta.primaryVerb !== "expedite" && triageMeta.primaryVerb !== "create_order"
                              ? [
                                  {
                                    label: "Expedite",
                                    onClick: () => void handleExecuteOmdu(exc, "expedite"),
                                  },
                                ]
                              : []),
                            ...(!isBucketRef && canRescheduleExc && triageMeta.primaryVerb !== "defer" && triageMeta.primaryVerb !== "create_order"
                              ? [
                                  {
                                    label: "Defer",
                                    onClick: () => void handleExecuteOmdu(exc, "defer"),
                                  },
                                ]
                              : []),
                            ...(!fallbackTracePrimary && !isBucketRef
                              ? [
                                  {
                                    label: "Trace pegging",
                                    onClick: () => setPeggingDocId(exc.referenceId),
                                  },
                                ]
                              : []),
                            ...(!isBucketRef && canCancelExc && triageMeta.primaryVerb !== "cancel" && triageMeta.primaryVerb !== "create_order"
                              ? [
                                  {
                                    label: "Cancel order",
                                    tone: "danger" as const,
                                    dividerBefore: true,
                                    testId: `omdu-cancel-${exc.referenceId}`,
                                    onClick: () => void handleExecuteOmdu(exc, "cancel"),
                                  },
                                ]
                              : []),
                          ];
                          const plantSubtitle = [exc.plant, partName ?? ""].filter(Boolean).join(" · ");
                          return (
                            <tr key={exc.key}>
                              <td
                                style={{ minWidth: 0 }}
                                title={partName ? `${exc.partId} — ${partName}` : exc.partId}
                              >
                                <div
                                  className="mono"
                                  style={{
                                    fontWeight: 500,
                                    overflow: "hidden",
                                    textOverflow: "ellipsis",
                                    whiteSpace: "nowrap",
                                  }}
                                >
                                  {exc.partId}
                                </div>
                                {plantSubtitle && (
                                  <div
                                    className="cell-muted"
                                    style={{
                                      fontSize: 11,
                                      overflow: "hidden",
                                      textOverflow: "ellipsis",
                                      whiteSpace: "nowrap",
                                    }}
                                  >
                                    {plantSubtitle}
                                  </div>
                                )}
                              </td>
                              <td data-label="Document" style={{ minWidth: 0 }}>
                                <div
                                  className={docDisplay.isCode ? "mono" : "num"}
                                  style={{
                                    fontSize: docDisplay.isCode ? "var(--text-xs)" : undefined,
                                    lineHeight: docDisplay.isCode ? 1.35 : undefined,
                                    ...(docDisplay.isCode
                                      ? { overflowWrap: "anywhere" as const }
                                      : {
                                          overflow: "hidden",
                                          textOverflow: "ellipsis",
                                          whiteSpace: "nowrap" as const,
                                        }),
                                    color: "var(--ink-primary)",
                                  }}
                                  title={exc.referenceId}
                                >
                                  {docDisplay.label}
                                </div>
                                {docPeg && (
                                  <div
                                    className="cell-muted"
                                    style={{
                                      fontSize: 11,
                                      overflow: "hidden",
                                      textOverflow: "ellipsis",
                                      whiteSpace: "nowrap",
                                    }}
                                    title={`Pegged to ${docPeg}`}
                                  >
                                    {formatPeggedDemandLabel(docPeg)}
                                  </div>
                                )}
                                {omduState && (
                                  <span
                                    className={`badge ${omduState === "expedite_requested" ? "badge-amber" : "badge-green"}`}
                                    data-testid={`omdu-status-${exc.referenceId}`}
                                    style={{ marginTop: 2 }}
                                  >
                                    {formatStatusLabel(omduState)}
                                  </span>
                                )}
                              </td>
                              <td style={{ minWidth: 0 }}>
                                <span className={`badge ${triageMeta.badgeClass}`}>
                                  {triageMeta.badgeLabel}
                                </span>
                                <div style={{ fontSize: "var(--text-xs)", color: "var(--text-secondary)", marginTop: 2 }}>
                                  {humanMessage}
                                </div>
                              </td>
                              <td className="num date-cell" data-label="Date">
                                {formatShortDate(exc.date)}
                                {displayTargetDate && displayTargetDate !== exc.date
                                  ? ` → ${formatShortDate(displayTargetDate)}`
                                  : ""}
                              </td>
                              <td className="align-right num nowrap" data-label="Qty">
                                {exc.qty}
                              </td>
                              <td data-label="Status">
                                <select
                                  className="select inline-select"
                                  aria-label={`Triage ${exc.referenceId}`}
                                  disabled={!canPlan}
                                  value={triageStatus}
                                  style={{ height: 28, width: "100%" }}
                                  onChange={(e) =>
                                    void handleTriageException(
                                      exc,
                                      e.target.value as "open" | "acknowledged" | "deferred" | "resolved",
                                    )
                                  }
                                >
                                  <option value="open">Open</option>
                                  <option value="acknowledged">Acknowledged</option>
                                  <option value="deferred">Deferred</option>
                                  <option value="resolved">Resolved</option>
                                </select>
                              </td>
                              <td className="align-right">
                                <div style={{ display: "flex", justifyContent: "flex-end" }}>
                                  <RowActionMenu
                                  primary={
                                    canPrimaryVerb
                                      ? {
                                          label: triageMeta.primaryLabel,
                                          title:
                                            isPloRef && triageMeta.primaryVerb === "create_order"
                                              ? `Convert ${trimmedRef}${
                                                  matchedPlo?.qty !== undefined && matchedPlo.qty > 0
                                                    ? ` (${Number(matchedPlo.qty.toFixed(3))} ea)`
                                                    : ""
                                                }`
                                              : undefined,
                                          testId: `omdu-expedite-${exc.referenceId}`,
                                          onClick: () =>
                                            void handleExecuteOmdu(exc, triageMeta.primaryVerb),
                                        }
                                      : fallbackTracePrimary
                                        ? {
                                            label: "Trace pegging",
                                            onClick: () => setPeggingDocId(exc.referenceId),
                                          }
                                        : undefined
                                  }
                                  overflow={overflowActions}
                                  reserveOverflowSlot
                                  menuLabel={`Actions for ${exc.referenceId}`}
                                />
                                </div>
                              </td>
                            </tr>
                          );
                        })}
                      </tbody>
                    </table>
                  </div>
                </section>
              )}
            </>
          ) : (
            renderMd04Table(
              isLiveServerConnected ? md04Rows.filter((r) => r.exception !== null) : offlineMd07Rows,
              (row) => setSelectedId(row.id),
            )
          )}
        </div>
      )}

      {subtab === "whatif" && (
        <div className="card">
          <div className="card-header">
            <h2 className="card-title">What-if simulator</h2>
            <span className="badge badge-teal">Isolated scenario</span>
          </div>
          <div className="card-body" style={{ display: "flex", flexDirection: "column", gap: 14 }}>
            <div className="form-grid">
              {isLiveServerConnected && (
                <>
                  <div className="field">
                    <label htmlFor="whatif-part">Target Part (Rush Order / Lead-Time Spike)</label>
                    <input
                      id="whatif-part"
                      list="whatif-part-options"
                      className="input mono"
                      value={whatIfPartId}
                      onChange={(e) => setWhatIfPartId(e.target.value)}
                      placeholder="e.g. PART-VALVE-01"
                    />
                    <datalist id="whatif-part-options">
                      {livePartIds.map((pid) => (
                        <option key={pid} value={pid} />
                      ))}
                    </datalist>
                  </div>
                  <div className="field">
                    <label htmlFor="whatif-wc">Target Work Center (Outage Scenario)</label>
                    <input
                      id="whatif-wc"
                      list="whatif-wc-options"
                      className="input mono"
                      value={whatIfWorkCenterId}
                      onChange={(e) => setWhatIfWorkCenterId(e.target.value)}
                      placeholder="e.g. WC-CNC-01"
                    />
                    <datalist id="whatif-wc-options">
                      {liveWorkCenterIds.map((wc) => (
                        <option key={wc} value={wc} />
                      ))}
                    </datalist>
                  </div>
                </>
              )}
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
              <div className="field">
                <label htmlFor="whatif-leadtime">Supplier Lead-Time Spike (+{leadTimeSpikeDays} days)</label>
                <input
                  id="whatif-leadtime"
                  type="range"
                  min={0}
                  max={30}
                  step={1}
                  value={leadTimeSpikeDays}
                  onChange={(e) => setLeadTimeSpikeDays(Number(e.target.value))}
                  style={{ accentColor: "var(--status-orange)" }}
                />
              </div>
            </div>
            <div>
              <button
                type="button"
                className="btn btn-primary"
                data-testid="run-whatif-btn"
                onClick={handleRunWhatIf}
                disabled={simRunning}
              >
                <Play size={13} />
                <span>{simRunning ? "Simulating…" : "Run What-If"}</span>
              </button>
            </div>
            {whatIfResult && (
              <>
                <div className="kpi-grid">
                  <div className="kpi-card">
                    <span className="kpi-label">Simulated Shortages</span>
                    <span className="kpi-value" style={{ color: "var(--status-red)" }}>
                      {whatIfResult.newShortages}
                    </span>
                    <span className="kpi-sub num">
                      Baseline: {whatIfResult.baselineExceptions} · {countOf(whatIfResult.deltasApplied, "delta")}
                    </span>
                  </div>
                  <div className="kpi-card">
                    <span className="kpi-label">Jobs Pushed</span>
                    <span className="kpi-value" style={{ color: "var(--status-orange)" }}>
                      {whatIfResult.pushedJobs}
                    </span>
                    <span className="kpi-sub num">
                      Orders: {whatIfResult.baselineOrders} → {whatIfResult.scenarioOrders}
                    </span>
                  </div>
                  <div className="kpi-card">
                    <span className="kpi-label">
                      {isLiveServerConnected ? "Peak Work Center Utilization" : "Peak Haas Utilization"}
                    </span>
                    <span className="kpi-value">
                      {whatIfResult.capacityUtilPct !== null ? `${whatIfResult.capacityUtilPct}%` : "N/A"}
                    </span>
                    {whatIfResult.estimatedSpendDelta && (
                      <span className="kpi-sub num">Spend Δ: {whatIfResult.estimatedSpendDelta}</span>
                    )}
                  </div>
                </div>
                <div className="banner banner-info">{whatIfResult.recommendation}</div>
              </>
            )}
          </div>
        </div>
      )}

      {subtab === "hana-mrp" && profileConfig.showHanaTabs && (
        <div data-testid="hana-mrp-panel" style={{ display: "flex", flexDirection: "column", gap: "var(--gap-md)" }}>
          {/* Dynamic HANA Plant & As-Of Selector in Live Mode */}
          {isLiveServerConnected && (
            <div className="card">
              <div className="card-body" style={{ display: "flex", gap: 10, flexWrap: "wrap", alignItems: "flex-end" }}>
                <div className="field" style={{ minWidth: 150 }}>
                  <label htmlFor="hana-mrp-plant">HANA Plant (WERKS)</label>
                  <select
                    id="hana-mrp-plant"
                    className="input mono"
                    value={hanaPlant}
                    onChange={(e) => setHanaPlant(e.target.value)}
                  >
                    <option value="">All Snapshot Plants</option>
                    {hanaAvailablePlants.map((p) => (
                      <option key={p} value={p}>Plant {p}</option>
                    ))}
                  </select>
                </div>
                <div className="field" style={{ minWidth: 150 }}>
                  <label htmlFor="hana-mrp-asof">As-Of Date</label>
                  <input
                    id="hana-mrp-asof"
                    type="date"
                    className="input mono"
                    value={hanaAsOf}
                    onChange={(e) => setHanaAsOf(e.target.value)}
                  />
                </div>
                <div style={{ display: "flex", gap: 6, alignItems: "center" }}>
                  <span className="badge badge-teal mono">
                    {hanaMeta.sid || "HANA"} · MANDT {hanaMeta.mandt || "—"}
                  </span>
                  {liveHanaMrpStats.asOfDate && (
                    <span className="badge badge-neutral mono">As Of {liveHanaMrpStats.asOfDate}</span>
                  )}
                </div>
              </div>
            </div>
          )}

          {/* KPI strip: live HANA stats when connected, sample snapshot offline */}
          {isLiveServerConnected ? (
            <div className="kpi-grid">
              <div className="kpi-card">
                <span className="kpi-label">Phantom Planned Orders</span>
                <span className="kpi-value mono num" style={{ color: "var(--status-green)" }}>
                  {liveHanaMrpStats.phantomCount} Phantom Orders
                </span>
                <span className="kpi-sub">
                  {liveHanaMrpStats.blownPhantoms.length > 0
                    ? `${liveHanaMrpStats.blownPhantoms.join(", ")} (SOBSL 50) blown through`
                    : "No phantom blow-through parts in current filter"}
                </span>
              </div>
              <div className="kpi-card">
                <span className="kpi-label">ALPGR Alternate Item Splits</span>
                <span className="kpi-value mono num">
                  {countOf(liveHanaMrpStats.alpgrAllocs.length, "Split Line")}
                </span>
                <span className="kpi-sub">
                  {liveHanaMrpStats.alpgrAllocs.length > 0
                    ? liveHanaMrpStats.alpgrAllocs
                        .slice(0, 3)
                        .map((a) => `${String(a.part_id ?? "")}: ${String(a.allocated_qty ?? "0")}`)
                        .join(" · ")
                    : "EWAHR usage probability netting active"}
                </span>
              </div>
              <div className="kpi-card">
                <span className="kpi-label">EQUK / EQUP Quota Splits</span>
                <span className="kpi-value mono num">
                  {countOf(liveHanaMrpStats.quotaAllocs.length, "Quota Arrangement")}
                </span>
                <span className="kpi-sub">
                  {liveHanaMrpStats.quotaAllocs.length > 0
                    ? liveHanaMrpStats.quotaAllocs
                        .slice(0, 2)
                        .map((q) => `${String(q.part_id ?? "")} (${String(q.requested_qty ?? "0")})`)
                        .join(" · ")
                    : "No active quota arrangements in filter"}
                </span>
              </div>
              <div className="kpi-card">
                <span className="kpi-label">Date-Effective BOM Explosions</span>
                <span className="kpi-value mono num">
                  {countOf(hanaMrpRows.length, "Requirement Row")}
                </span>
                <span className="kpi-sub">
                  {countOf(liveHanaMrpStats.dateExplosions.length, "parent demand explosion")} evaluated
                </span>
              </div>
            </div>
          ) : (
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
                <span className="kpi-sub">70% Heidenhain / 30% Renishaw</span>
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
          )}

          {/* HANA MD04 Multi-Level Date-Effective Explosion Table */}
          <div className="card">
            <div className="card-header">
              <h2 className="card-title">
                <Activity size={14} />
                <span>
                  {isLiveServerConnected
                    ? `HANA MD04 Date-Effective Explosion${hanaPlant ? ` (Plant ${hanaPlant})` : ""}`
                    : "HANA MD04 Explosion — BK-ACT-4000 (Plant 2010 · Demands 2026-06-22 & 2026-07-15)"}
                </span>
              </h2>
              <span className="badge badge-teal mono">
                {isLiveServerConnected
                  ? `As Of ${liveHanaMrpStats.asOfDate || "Snapshot"} · MANDT ${hanaMeta.mandt || "—"}`
                  : "As Of 2026-06-15 · MANDT 100"}
              </span>
            </div>
            {hanaMrpRows.length === 0 ? (
              <div className="card-body" style={{ color: "var(--text-muted)", fontSize: "var(--text-sm)" }}>
                {hanaMrpQuery.isLoading
                  ? "Loading live HANA MRP explosion…"
                  : "No date-effective BOM explosions returned for this plant filter."}
              </div>
            ) : (
              <div className="table-wrap">
                <table className="data-table stack-on-phone">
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
                            hanaLineageRef: isLiveServerConnected
                              ? { entity: "material", id: row.component }
                              : undefined,
                            sapLineage: {
                              sourceTable: row.sapTable,
                              sapKey: row.sapKey,
                              mandt: isLiveServerConnected ? hanaMeta.mandt || "—" : "100",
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
                        <td className="mono date-cell">{row.demandDate}</td>
                        <td data-label="Component" className="mono" style={{ fontWeight: 700 }}>{row.component}</td>
                        <td data-label="Parent / Level" className="mono" style={{ fontSize: "var(--text-xs)" }}>{row.parentMaterial}</td>
                        <td data-label="SAP MRP Rule">
                          <span
                            className={`badge ${
                              row.ruleTag.includes("CERAMIC") || row.ruleTag.includes("ECO") || row.ruleTag.includes("5000000412")
                                ? "badge-blue"
                                : row.ruleTag.includes("ALPGR")
                                  ? "badge-teal"
                                  : row.ruleTag.includes("Quota") || row.ruleTag.includes("EQUK")
                                    ? "badge-amber"
                                    : "badge-green"
                            }`}
                          >
                            {row.ruleTag}
                          </span>
                        </td>
                        <td data-label="Net Req" className="align-right mono num" style={{ fontWeight: 700 }}>
                          {row.reqQty} {row.unit}
                        </td>
                        <td data-label="PR / Source Allocation">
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
            )}
          </div>

          {/* EKBE PO Execution History, EORD Blocked Vendor & 541/543 Subcontract Panel */}
          <div className="card" data-testid="hana-procure-panel">
            <div className="card-header">
              <h2 className="card-title">
                <PackageCheck size={14} />
                <span>
                  Procurement History
                  {profileConfig.showHanaTabs ? " (EKBE · EORD · 541/543)" : ""}
                </span>
              </h2>
              {isLiveServerConnected ? (
                overBilledPos.length > 0 ? (
                  <span className="badge badge-red mono">
                    {overBilledPos.length} Over-Billed PO ({overBilledPos[0].ebeln}: +{overBilledPos[0].grIrImbalanceQty} EA · {overBilledPos[0].grIrImbalanceValue})
                  </span>
                ) : (
                  <span className="badge badge-green mono">
                    {countOf(hanaProcureOrders.length, "PO")} · GR/IR Balanced
                  </span>
                )
              ) : (
                <span className="badge badge-red mono">PO 4500088104: +10 EA (¥125,000) Over-Billed</span>
              )}
            </div>
            <div className="card-body" style={{ display: "flex", flexDirection: "column", gap: 12 }}>
              {hanaProcureOrders.length === 0 ? (
                <div style={{ color: "var(--text-muted)", fontSize: "var(--text-sm)" }}>
                  {hanaProcureQuery.isLoading
                    ? "Loading live HANA procurement orders…"
                    : "No procurement orders imported in this HANA snapshot."}
                </div>
              ) : (
                hanaProcureOrders.map((po) => (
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
                            : po.grIrImbalanceQty > 0
                              ? `GR/IR Imbalance +${po.grIrImbalanceQty} EA`
                              : "Subcontract / EKBE Reconciled",
                          tone: po.eordBlocked || po.grIrImbalanceQty > 0 ? "red" : "green",
                        },
                        deepLink: `bomcad://${activeTenant}/operations/planning/po/${po.ebeln}`,
                        hanaLineageRef: isLiveServerConnected
                          ? { entity: "purchase_order", id: po.ebeln }
                          : undefined,
                        sapLineage: {
                          sourceTable: "EKKO / EKPO / EKBE / EORD",
                          sapKey: `${po.company} / Plant ${po.plant} / PO ${po.ebeln}`,
                          mandt: isLiveServerConnected ? hanaMeta.mandt || "—" : "100",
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
                              ...(po.subcontractSummary
                                ? [{ label: "541/543 Subcontract", value: po.subcontractSummary }]
                                : []),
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
                        <span
                          className="kpi-value"
                          style={{
                            fontSize: "var(--text-sm)",
                            color: po.eordBlocked ? "var(--status-red)" : "var(--status-green)",
                          }}
                        >
                          {po.eordBlocked
                            ? `Routed → ${po.fixedAlternativeVendor ?? "Alternate Vendor"}`
                            : po.subcontractSummary
                              ? "Subcontract 541/543 Reconciled"
                              : "EORD Active"}
                        </span>
                        <span className="kpi-sub">{po.subcontractSummary ?? po.eordNote}</span>
                      </div>
                    </div>

                    <div style={{ display: "flex", gap: 6, flexWrap: "wrap" }}>
                      {po.ekbeTimeline.map((step, sIdx) => (
                        <span key={`${po.ebeln}-ekbe-${sIdx}`} className="badge badge-neutral mono">
                          {step}
                        </span>
                      ))}
                    </div>
                  </div>
                ))
              )}
            </div>
          </div>

          {/* Live HANA WM Bins (LQUA), PM Equipment Outages (EQUI/AFIH) & Open EBAN/PLAF/PBIM */}
          {isLiveServerConnected && (
            <div className="grid-2" data-testid="hana-wm-pm-qm-panel">
              <div className="card">
                <div className="card-header">
                  <h2 className="card-title">WM Warehouse Bins (LQUA)</h2>
                  <span className="badge badge-teal mono">{countOf(hanaWmPmQm.warehouseBins.length, "bin")}</span>
                </div>
                {hanaWmPmQm.warehouseBins.length === 0 ? (
                  <div className="card-body" style={{ color: "var(--text-muted)", fontSize: "var(--text-sm)" }}>
                    No LQUA warehouse bin quants in this snapshot.
                  </div>
                ) : (
                  <div className="table-wrap">
                    <table className="data-table stack-on-phone">
                      <thead>
                        <tr>
                          <th>Warehouse / Bin</th>
                          <th>Material</th>
                          <th>Plant / SLoc</th>
                          <th className="align-right">Available Qty</th>
                        </tr>
                      </thead>
                      <tbody>
                        {hanaWmPmQm.warehouseBins.slice(0, 25).map((bin, idx) => (
                          <tr key={`lqua-${idx}`}>
                            <td className="mono" style={{ fontWeight: 650 }}>
                              {String(bin.lgnum ?? "")} / {String(bin.lgpla ?? bin.bin ?? "")}
                            </td>
                            <td data-label="Material" className="mono">{String(bin.matnr ?? bin.material ?? "")}</td>
                            <td data-label="Plant / SLoc" className="mono">
                              {String(bin.werks ?? bin.plant ?? "")} / {String(bin.lgort ?? bin.sloc ?? "")}
                            </td>
                            <td data-label="Available Qty" className="align-right mono num">
                              {String(bin.verme ?? bin.qty ?? "0")} {String(bin.meins ?? bin.uom ?? "EA")}
                            </td>
                          </tr>
                        ))}
                      </tbody>
                    </table>
                  </div>
                )}
              </div>

              <div className="card">
                <div className="card-header">
                  <h2 className="card-title">PM Equipment Outages (EQUI / AFIH) &amp; QM</h2>
                  <span className="badge badge-orange mono">
                    {hanaWmPmQm.maintenanceOrders.length} PM · {hanaWmPmQm.qualityNotifications.length} QM
                  </span>
                </div>
                {hanaWmPmQm.maintenanceOrders.length === 0 && hanaWmPmQm.equipment.length === 0 ? (
                  <div className="card-body" style={{ color: "var(--text-muted)", fontSize: "var(--text-sm)" }}>
                    No EQUI/AFIH maintenance outages recorded in this snapshot.
                  </div>
                ) : (
                  <div className="table-wrap">
                    <table className="data-table stack-on-phone">
                      <thead>
                        <tr>
                          <th>Order / Equip</th>
                          <th>Plant / WC</th>
                          <th>Description</th>
                          <th>Status</th>
                        </tr>
                      </thead>
                      <tbody>
                        {hanaWmPmQm.maintenanceOrders.slice(0, 20).map((mo, idx) => (
                          <tr key={`afih-${idx}`}>
                            <td className="mono" style={{ fontWeight: 650 }}>
                              {String(mo.aufnr ?? mo.order_id ?? mo.equnr ?? `PM-${idx + 1}`)}
                            </td>
                            <td data-label="Plant / WC" className="mono">
                              {String(mo.iwerk ?? mo.plant ?? "")} / {String(mo.arbpl ?? mo.work_center_id ?? "—")}
                            </td>
                            <td data-label="Description">{String(mo.ktext ?? mo.description ?? mo.eqktx ?? "Maintenance Order")}</td>
                            <td data-label="Status">
                              <span className="badge badge-red mono">
                                {String(mo.status ?? mo.ilart ?? "ACTIVE")}
                              </span>
                            </td>
                          </tr>
                        ))}
                      </tbody>
                    </table>
                  </div>
                )}
              </div>

              {(openEbanRows.length > 0 || openPlafRows.length > 0 || openPbimRows.length > 0) && (
                <div className="card" style={{ gridColumn: "1 / -1" }}>
                  <div className="card-header">
                    <h2 className="card-title">Open SAP Planning Documents (EBAN / PLAF / PBIM)</h2>
                    <span className="badge badge-neutral mono">
                      {openEbanRows.length} EBAN · {openPlafRows.length} PLAF · {openPbimRows.length} PBIM
                    </span>
                  </div>
                  <div className="table-wrap">
                    <table className="data-table">
                      <thead>
                        <tr>
                          <th>SAP Table</th>
                          <th>Document</th>
                          <th>Material</th>
                          <th>Plant</th>
                          <th className="align-right">Qty</th>
                          <th>Date</th>
                        </tr>
                      </thead>
                      <tbody>
                        {openEbanRows.slice(0, 15).map((r, i) => (
                          <tr key={`eban-${i}`}>
                            <td><span className="badge badge-teal mono">EBAN</span></td>
                            <td className="mono">{String(r.banfn ?? r.id ?? "")}</td>
                            <td className="mono">{String(r.matnr ?? r.part_id ?? "")}</td>
                            <td className="mono">{String(r.werks ?? r.plant ?? "")}</td>
                            <td className="align-right mono num">{String(r.menge ?? r.qty ?? "0")}</td>
                            <td className="mono">{String(r.lfdat ?? r.due_date ?? "")}</td>
                          </tr>
                        ))}
                        {openPlafRows.slice(0, 15).map((r, i) => (
                          <tr key={`plaf-${i}`}>
                            <td><span className="badge badge-blue mono">PLAF</span></td>
                            <td className="mono">{String(r.plnum ?? r.id ?? "")}</td>
                            <td className="mono">{String(r.matnr ?? r.part_id ?? "")}</td>
                            <td className="mono">{String(r.plwrk ?? r.plant ?? "")}</td>
                            <td className="align-right mono num">{String(r.gsmng ?? r.qty ?? "0")}</td>
                            <td className="mono">{String(r.pedtr ?? r.due_date ?? "")}</td>
                          </tr>
                        ))}
                        {openPbimRows.slice(0, 15).map((r, i) => (
                          <tr key={`pbim-${i}`}>
                            <td><span className="badge badge-amber mono">PBIM</span></td>
                            <td className="mono">{String(r.bdzei ?? r.id ?? "PIR")}</td>
                            <td className="mono">{String(r.matnr ?? r.part_id ?? "")}</td>
                            <td className="mono">{String(r.werks ?? r.plant ?? "")}</td>
                            <td className="align-right mono num">{String(r.plnmg ?? r.qty ?? "0")}</td>
                            <td className="mono">{String(r.pdatu ?? r.due_date ?? "")}</td>
                          </tr>
                        ))}
                      </tbody>
                    </table>
                  </div>
                </div>
              )}
            </div>
          )}
        </div>
      )}

      {/* Shortage & Expedite Analyzer Modal (`POST /analyzers/shortage`) */}
      <MrpShortageAnalyzerModal
        open={shortageAnalyzerOpen}
        onClose={() => setShortageAnalyzerOpen(false)}
        activeTenant={activeTenant}
        activeCompany={activeCompany}
        defaultPlant={plantFilter}
        defaultPlanningDate={planningDate}
        availablePlants={availablePlants}
        livePartIds={livePartIds}
        isLiveServerConnected={isLiveServerConnected}
        onAfterRun={async () => {
          await Promise.all([
            invalidatePlanningQueries(),
            queryClient.invalidateQueries({ queryKey: ["proposals", activeTenant] }),
            queryClient.invalidateQueries({ queryKey: ["proposals-badge", activeTenant] }),
          ]);
        }}
        navigate={navigate}
        pushToast={pushToast}
        reportApiError={reportApiError}
      />

      {/* Multi-Level Pegging Drawer (`GET /mrp/pegging/{doc_id}`) */}
      <DrawerModal
        open={Boolean(peggingDocId)}
        onClose={() => setPeggingDocId(null)}
        title={`Multi-Level Pegging Trace · ${peggingDocId ?? ""}`}
        subtitle="Traces supply receipts & planned orders upstream to impacted Sales Orders / WBS demands."
        width="lg"
        testId="mrp-pegging-drawer"
      >
        {isLiveServerConnected ? (
          peggingQuery.isLoading ? (
            <div style={{ color: "var(--text-muted)", fontSize: "var(--text-sm)" }}>
              Loading supply and demand pegging…
            </div>
          ) : peggingQuery.error ? (
            <div className="banner banner-error">
              Could not load pegging for {peggingDocId}: {(peggingQuery.error as Error).message}
            </div>
          ) : (
            <div style={{ display: "flex", flexDirection: "column", gap: 14 }}>
              <div>
                <h3 style={{ margin: "0 0 8px", fontSize: "var(--text-sm)" }}>
                  Root Impacted Demands ({peggingQuery.data?.root_demands?.length ?? 0})
                </h3>
                {(peggingQuery.data?.root_demands ?? []).length === 0 ? (
                  <div style={{ fontSize: "var(--text-xs)", color: "var(--text-muted)" }}>
                    No upstream independent demands linked to {peggingDocId}.
                  </div>
                ) : (
                  <div className="table-wrap">
                    <table className="data-table stack-on-phone">
                      <thead>
                        <tr>
                          <th>Root Demand</th>
                          <th>Part</th>
                          <th>Due Date</th>
                          <th className="align-right">Pegged Qty</th>
                        </tr>
                      </thead>
                      <tbody>
                        {(peggingQuery.data?.root_demands ?? []).map((rd, idx) => (
                          <tr key={`rd-${idx}`}>
                            <td className="mono" style={{ fontWeight: 700 }}>
                              {String(rd.root_demand_id ?? rd.demand_id ?? rd.id ?? "")}
                            </td>
                            <td data-label="Part" className="mono">{String(rd.root_part_id ?? rd.part_id ?? "")}</td>
                            <td data-label="Due Date" className="mono">{String(rd.root_due_date ?? rd.due_date ?? "")}</td>
                            <td data-label="Pegged Qty" className="align-right mono num">{String(rd.pegged_qty ?? rd.quantity ?? "0")}</td>
                          </tr>
                        ))}
                      </tbody>
                    </table>
                  </div>
                )}
              </div>

              <div>
                <h3 style={{ margin: "0 0 8px", fontSize: "var(--text-sm)" }}>
                  Pegging Links ({peggingQuery.data?.links?.length ?? 0})
                </h3>
                {(peggingQuery.data?.links ?? []).length === 0 ? (
                  <div style={{ fontSize: "var(--text-xs)", color: "var(--text-muted)" }}>
                    No direct pegging links returned.
                  </div>
                ) : (
                  <div className="table-wrap">
                    <table className="data-table stack-on-phone">
                      <thead>
                        <tr>
                          <th>Level</th>
                          <th>Supply / Planned Order</th>
                          <th>Parent Order</th>
                          <th>Root Demand</th>
                          <th className="align-right">Qty</th>
                        </tr>
                      </thead>
                      <tbody>
                        {(peggingQuery.data?.links ?? []).map((link, idx) => (
                          <tr key={`peg-${idx}`}>
                            <td className="mono num">L{String(link.level ?? 0)}</td>
                            <td data-label="Supply / Planned Order" className="mono" style={{ fontWeight: 650 }}>
                              {formatPlanningDocumentLabel(
                                String(link.planned_order_id ?? link.supply_doc_id ?? link.supply_ref ?? ""),
                              ).label}
                            </td>
                            <td data-label="Parent Order" className="mono">
                              {link.parent_planned_order_id
                                ? formatPlanningDocumentLabel(String(link.parent_planned_order_id)).label
                                : "—"}
                            </td>
                            <td data-label="Root Demand" className="mono">{String(link.root_demand_id ?? link.demand_id ?? "")}</td>
                            <td data-label="Qty" className="align-right mono num">{String(link.pegged_qty ?? link.quantity ?? "0")}</td>
                          </tr>
                        ))}
                      </tbody>
                    </table>
                  </div>
                )}
              </div>
            </div>
          )
        ) : (
          <div style={{ display: "flex", flexDirection: "column", gap: 10 }}>
            <div className="banner banner-info">
              Preview pegging trace for <strong className="mono">{peggingDocId}</strong>. Connect to your workspace to view full supply and demand pegging.
            </div>
            {md04Rows
              .filter((r) => r.docRef === peggingDocId || r.peggedTo === peggingDocId)
              .map((r) => (
                <div key={r.id} className="kpi-card">
                  <span className="kpi-label mono">
                    {r.mrpElement} · {formatPlanningDocumentLabel(r.docRef).label}
                  </span>
                  <span className="kpi-value mono" style={{ fontSize: "var(--text-md)" }}>
                    {r.partId} → {r.peggedTo}
                  </span>
                  <span className="kpi-sub mono">Date {r.date} · Qty {r.deltaQty}</span>
                </div>
              ))}
          </div>
        )}
      </DrawerModal>

      {/* Log PM Breakdown Drawer (`POST /maintenance/breakdowns`) */}
      <DrawerModal
        open={breakdownDrawerOpen}
        onClose={() => setBreakdownDrawerOpen(false)}
        title="Log Maintenance Breakdown"
        subtitle={
          showSapCodes
            ? "Records a machine maintenance outage and recalculates CM25 finite capacity."
            : "Records a machine outage and recalculates work center capacity."
        }
        width="md"
        testId="pm-breakdown-drawer"
        footer={
          <div style={{ display: "flex", gap: 8, justifyContent: "flex-end" }}>
            <button type="button" className="btn" onClick={() => setBreakdownDrawerOpen(false)}>
              Cancel
            </button>
            <button
              type="submit"
              form="pm-breakdown-form"
              className="btn btn-primary"
              disabled={submittingBreakdown}
            >
              <CheckCircle2 size={13} />
              <span>{submittingBreakdown ? "Logging…" : "Log Breakdown"}</span>
            </button>
          </div>
        }
      >
        <form id="pm-breakdown-form" onSubmit={(e) => void handleReportBreakdown(e)} className="form-grid">
          <div className="field">
            <label htmlFor="bd-wc">Work Center ID</label>
            <input
              id="bd-wc"
              list="whatif-wc-options"
              className="input mono"
              required
              value={bdWorkCenter}
              onChange={(e) => setBdWorkCenter(e.target.value)}
              placeholder="e.g. WC-HAAS-VF4"
            />
          </div>
          <div className="field">
            <label htmlFor="bd-equip">Equipment ID (optional)</label>
            <input
              id="bd-equip"
              className="input mono"
              value={bdEquipmentId}
              onChange={(e) => setBdEquipmentId(e.target.value)}
              placeholder="Defaults to Work Center ID"
            />
          </div>
          <div className="field" style={{ gridColumn: "1 / -1" }}>
            <label htmlFor="bd-desc">Failure Description</label>
            <input
              id="bd-desc"
              className="input"
              required
              value={bdDescription}
              onChange={(e) => setBdDescription(e.target.value)}
              placeholder="e.g. Spindle drawbar sensor fault"
            />
          </div>
          <div className="field">
            <label htmlFor="bd-mode">Failure Mode</label>
            <input
              id="bd-mode"
              className="input"
              value={bdFailureMode}
              onChange={(e) => setBdFailureMode(e.target.value)}
            />
          </div>
          <div className="field">
            <label htmlFor="bd-hours">Estimated Downtime (hrs)</label>
            <input
              id="bd-hours"
              type="number"
              min={1}
              step={0.5}
              className="input mono num"
              value={bdDurationHrs}
              onChange={(e) => setBdDurationHrs(e.target.value)}
            />
          </div>
          <div className="field">
            <label htmlFor="bd-start">Reported Date</label>
            <input
              id="bd-start"
              type="date"
              className="input mono"
              value={bdStartDate}
              onChange={(e) => setBdStartDate(e.target.value)}
            />
          </div>
          <div className="field">
            <label htmlFor="bd-end">Estimated Repair End</label>
            <input
              id="bd-end"
              type="date"
              className="input mono"
              value={bdEndDate}
              onChange={(e) => setBdEndDate(e.target.value)}
            />
          </div>
          <div className="field" style={{ gridColumn: "1 / -1" }}>
            <label style={{ display: "inline-flex", alignItems: "center", gap: 8 }}>
              <input
                type="checkbox"
                checked={bdWaitingParts}
                onChange={(e) => setBdWaitingParts(e.target.checked)}
              />
              <span>Waiting for replacement parts</span>
            </label>
          </div>
        </form>
      </DrawerModal>

      {/* CM25 Dispatch & Reschedule Drawer (`POST /mrp/cm25/dispatch`) */}
      <DrawerModal
        open={Boolean(dispatchTarget)}
        onClose={() => setDispatchTarget(null)}
        title="Dispatch / Reschedule Operation"
        subtitle={
          dispatchTarget
            ? `${dispatchTarget.workOrderId ?? dispatchTarget.plannedOrderId ?? ""} · Op${dispatchTarget.opSeq} (currently ${dispatchTarget.currentWc}${dispatchTarget.plantId ? ` · Plant ${dispatchTarget.plantId}` : ""})`
            : undefined
        }
        width="sm"
        testId="cm25-dispatch-drawer"
        footer={
          <div style={{ display: "flex", gap: 8, justifyContent: "flex-end" }}>
            <button type="button" className="btn" onClick={() => setDispatchTarget(null)}>
              Cancel
            </button>
            <button
              type="submit"
              form="cm25-dispatch-form"
              className="btn btn-primary"
              disabled={
                submittingDispatch ||
                !dispatchAltWc.trim() ||
                dispatchWorkCenterOptions.length === 0 ||
                Boolean(dispatchStartDate && dispatchDueDate && dispatchStartDate > dispatchDueDate)
              }
            >
              <ArrowRightLeft size={13} />
              <span>{submittingDispatch ? "Dispatching…" : "Dispatch Operation"}</span>
            </button>
          </div>
        }
      >
        <form id="cm25-dispatch-form" onSubmit={(e) => void handleDispatchCm25(e)} className="form-grid">
          <div className="field" style={{ gridColumn: "1 / -1" }}>
            <label htmlFor="dispatch-alt-wc">
              Target Work Center{dispatchTarget?.plantId ? ` (Plant ${dispatchTarget.plantId})` : ""}
            </label>
            {dispatchWorkCenterOptions.length > 0 ? (
              <select
                id="dispatch-alt-wc"
                data-testid="dispatch-alt-wc-select"
                className="select mono"
                required
                value={dispatchAltWc}
                onChange={(e) => setDispatchAltWc(e.target.value)}
              >
                {dispatchWorkCenterOptions.map((wcOpt) => (
                  <option key={wcOpt.workCenterId} value={wcOpt.workCenterId}>
                    {wcOpt.workCenterId} — {wcOpt.name} ({wcOpt.plant}
                    {wcOpt.workCenterId === dispatchTarget?.currentWc ? " · current" : ""})
                  </option>
                ))}
              </select>
            ) : (
              <div
                data-testid="dispatch-alt-wc-empty"
                style={{ fontSize: "var(--text-xs)", color: "var(--text-muted)", padding: "6px 0" }}
              >
                No work centers are available in plant {dispatchTarget?.plantId || "this plant"}.
              </div>
            )}
            {dispatchWorkCenterOptions.length === 1 && (
              <div style={{ fontSize: "var(--text-xs)", color: "var(--text-muted)", marginTop: 4 }}>
                Only one work center in this plant — adjust Start or Due Date to shift the capacity slot.
              </div>
            )}
          </div>
          <div className="field">
            <label htmlFor="dispatch-start-date">Start Date</label>
            <input
              id="dispatch-start-date"
              data-testid="dispatch-start-date-input"
              type="date"
              className="input mono"
              value={dispatchStartDate}
              onChange={(e) => setDispatchStartDate(e.target.value)}
            />
          </div>
          <div className="field">
            <label htmlFor="dispatch-due-date">Due Date</label>
            <input
              id="dispatch-due-date"
              data-testid="dispatch-due-date-input"
              type="date"
              className="input mono"
              min={dispatchStartDate || undefined}
              value={dispatchDueDate}
              onChange={(e) => setDispatchDueDate(e.target.value)}
            />
          </div>
        </form>
      </DrawerModal>

      {/* Split Planned Order Modal (`POST /mrp/planned-orders/{id}/split`) */}
      <DrawerModal
        open={Boolean(splittingRow)}
        onClose={() => setSplittingRow(null)}
        title={splittingRow ? `Split Planned Order · ${splittingRow.docRef}` : "Split Planned Order"}
        subtitle={
          splittingRow
            ? `${splittingRow.partId} · Total quantity ${Math.abs(splittingRow.deltaQty)} EA (Plant ${splittingRow.plant})`
            : undefined
        }
        variant="modal"
        width="sm"
        testId="split-planned-order-modal"
        footer={
          <div style={{ display: "flex", gap: 8, justifyContent: "flex-end" }}>
            <button type="button" className="btn" onClick={() => setSplittingRow(null)}>
              Cancel
            </button>
            <button
              type="submit"
              form="split-plo-form"
              className="btn btn-primary"
              data-testid="confirm-split-plo-btn"
              disabled={submittingSplit}
            >
              <Split size={13} />
              <span>{submittingSplit ? "Splitting…" : "Split Order"}</span>
            </button>
          </div>
        }
      >
        {splittingRow && (
          <form id="split-plo-form" onSubmit={(e) => void handleSplitPlannedOrder(e)} className="form-grid">
            <div className="field" style={{ gridColumn: "1 / -1" }}>
              <label htmlFor="split-plo-qty">Split Quantity for New Lot (must be &lt; {Math.abs(splittingRow.deltaQty)})</label>
              <input
                id="split-plo-qty"
                className="input mono num"
                required
                value={splitQty}
                onChange={(e) => setSplitQty(e.target.value)}
              />
              <span style={{ fontSize: "var(--text-xs)", color: "var(--text-muted)" }}>
                Remaining on {splittingRow.docRef}:{" "}
                <strong className="mono">
                  {Math.max(0, Math.abs(splittingRow.deltaQty) - parseDecimal(splitQty))} EA
                </strong>
              </span>
            </div>
            <div className="field" style={{ gridColumn: "1 / -1" }}>
              <label htmlFor="split-plo-due">Due Date for Split Lot</label>
              <input
                id="split-plo-due"
                type="date"
                className="input mono"
                value={splitSecondDueDate}
                onChange={(e) => setSplitSecondDueDate(e.target.value)}
              />
            </div>
          </form>
        )}
      </DrawerModal>
    </>
  );
}
