import React, { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import {
  AlertTriangle,
  ArrowRight,
  Award,
  Box,
  Calculator,
  Calendar,
  Check,
  CheckCircle2,
  Download,
  Edit3,
  FileText,
  GitBranch,
  Layers,
  Plus,
  Save,
  Search,
  Send,
  ShieldAlert,
  ShieldCheck,
  ShoppingCart,
  Sliders,
  Tag,
  Trash2,
  Truck,
  Unlock,
  Users,
  Wrench,
  X,
  XCircle,
} from "lucide-react";
import { bomcadApi, formatApiError } from "../../api/client";
import { useQueryErrorToast } from "../../api/useQueryErrorToast";
import { BomcadViewer3D } from "../../components/BomcadViewer3D";
import { DrawerModal } from "../../components/DrawerModal";
import { RowActionMenu } from "../../components/RowActionMenu";
import {
  BKQ_SALES_ORDERS,
  isHanaSandboxTenant,
  type HanaSalesOrder,
  type HanaVbfaHop,
} from "../../data/hanaSandboxData";
import { formatEnumLabel, formatStatusLabel } from "../../lib/enumLabels";
import {
  formatMoney,
  formatShortDate,
  parseDecimal,
  todayIsoDate,
  triggerBlobDownload,
} from "../../lib/format";
import { consumeNavHint, emitNavHints, useNavHintListener } from "../../lib/navHints";
import { useShowSapCodes } from "../../lib/preferences";
import { getProfileConfig } from "../../lib/profiles";
import { useAppState, useCapabilities } from "../../state/AppStateContext";
import type {
  ConfiguratorFamilyInfo,
  ConfigureVariantResponse,
  DestinationId,
  ItemRecord,
  PlantRecord,
  PostalAddress,
  QuoteLineRecord,
  QuotePdfDoc,
  SalesOrderBlocker,
  SalesOrderDiagnosticsResponse,
  SalesOrderLineAvailability,
  SalesOrderLineRecord,
  SalesOrderNoteRecord,
  SalesPriceLookupResponse,
  StatusTone,
} from "../../types/domain";
import {
  SalesOrderModal,
  normalizeOrderUnit,
  type ExtendedCustomerRecord,
  type ExtendedSalesOrderRecord,
  type SalesOrderPrefill,
} from "./SalesOrderModal";
import { SalesAtpModal, type SalesAtpInitialContext } from "./SalesAtpModal";
import { SalesCustomer360Panel } from "./SalesCustomer360Panel";
import { SalesCustomFamilyDrawer } from "./SalesCustomFamilyDrawer";
import { SalesEscalationsPanel } from "./SalesEscalationsPanel";
import { SalesPriceListsDrawer } from "./SalesPriceListsDrawer";

type SalesSubtab = "orders" | "escalations" | "customers" | "quotes" | "configurator" | "hana-sd";
type QuoteBuilderMode = "standard" | "cnc";
type OrdersFilter = "all" | "blocked" | "needs_review" | "ready" | "open" | "closed";
type OrderSortColumn = "default" | "order" | "customer" | "po" | "plant" | "ship_date" | "status" | "total";

interface OrderHubEscalation {
  id: string;
  department: string;
  title: string;
  summary: string;
  status: string;
  priority: string;
  entity_kind?: string;
  entity_id?: string | null;
  customer_id?: string | null;
  assignee_user_id?: string | null;
  assignee_user_name?: string | null;
  assignee_role?: string | null;
  created_by_name?: string;
  created_at?: string;
  sla_hours?: number;
  is_overdue?: boolean;
  hours_remaining?: number;
  comment_count?: number;
  attachment_count?: number;
}

interface ExtendedSalesOrderBlocker extends SalesOrderBlocker {
  owner_name?: string;
  owner_contact?: string | null;
  owner_user_id?: string | null;
  company_contact?:
    | {
        user_id?: string | null;
        email?: string | null;
        name?: string | null;
      }
    | string
    | null;
  target_route?: string | null;
  target_id?: string | null;
}

interface LiveHanaCustomerSalesArea {
  kunnr: string;
  vkorg: string;
  vtweg: string;
  spart: string;
  currency: string;
  incoterms?: string;
  paymentTerms?: string;
  priceGroup?: string;
  deliveryPriority?: string;
  aufsd?: string;
  lifsd?: string;
  faksd?: string;
  partnerFunctions: Array<{ parvw: string; partnerKunn2: string }>;
}

interface QuoteTier {
  qty: number;
  setupAlloc: number;
  materialUnit: number;
  machiningUnit: number;
  outsideUnit: number;
  nreChargeTotal: number;
  unitPrice: number;
  extPrice: number;
  grossMarginPct: number;
  leadDays: number;
}

interface StandardQuoteDraftLine {
  key: string;
  line_no: number;
  item_id: string;
  description: string;
  qty: string;
  unit: string;
  unit_price: string;
}

interface UnifiedQuoteRow {
  id: string;
  source: "sales_quote" | "books_estimate";
  customerId: string;
  customerName: string;
  title: string;
  date: string;
  validUntil?: string;
  mode: "standard_lines" | "mutually_exclusive_qty_breaks";
  status: string;
  totalDisplay: string;
  convertedSoId?: string;
  qtyOptions: Array<{ qty: string; unitPrice: string; totalPrice: string; label?: string }>;
  lines: Array<{
    line_no: number;
    item_id?: string;
    description: string;
    qty: string;
    unit: string;
    unit_price: string;
    configuration_json?: Record<string, unknown> | null;
    configured_sku?: string | null;
    configured_file_id?: string | null;
    is_configured_mto?: boolean;
    configured_bom_json?: Record<string, unknown> | null;
    configured_routing_json?: Record<string, unknown> | null;
  }>;
  notes?: string;
}

interface LiveVbfaHop extends HanaVbfaHop {}

interface LiveVbepScheduleLine {
  posnr: string;
  etenr: string;
  edatu: string;
  wmeng: string;
  bmeng: string;
  shippedQty: string;
  deliveryBlock?: string;
}

interface LiveBillingDoc {
  vbeln: string;
  fkart: string;
  fkdat: string;
  netwr: string;
  currency: string;
  status: string;
}

interface LiveMilestonePlan {
  fplnr: string;
  fpltr: string;
  afdat: string;
  description: string;
  pct: string;
  amount: string;
  status: string;
}

interface LiveHanaPricingStep {
  step: number;
  kschl: string;
  label: string;
  rate: string;
  amount: string;
  currency: string;
  statistical?: boolean;
  isTotal?: boolean;
  inactiveReason?: string;
}

interface LiveHanaOrderLine {
  posnr: string;
  matnr: string;
  description: string;
  orderedQty: number;
  shippedQty: number;
  openQty: number;
  unit: string;
  netValue: string;
  currency: string;
  deliveryBlock?: string;
  rejectionCode?: string;
  rejectionLabel?: string;
  cuobj?: string;
  zzTagNo?: string;
  pricingWaterfall: LiveHanaPricingStep[];
  vprsCost?: string;
  marginAmount?: string;
  marginPct?: string;
}

interface LiveHanaOrderView {
  vbeln: string;
  auart: string;
  company: string;
  vkorg: string;
  currency: string;
  customerId: string;
  customerName: string;
  knumv: string;
  vgbel?: string;
  zzEndUseProject?: string;
  cmgst?: string;
  creditBlocked: boolean;
  creditReleased: boolean;
  creditLimit?: string;
  creditExposure?: string;
  creditOverLimit?: string;
  lifsk?: string;
  faksk?: string;
  orderNetTotal: string;
  vprsCost?: string;
  marginAmount?: string;
  marginPct?: string;
  lines: LiveHanaOrderLine[];
  pricingWaterfall: LiveHanaPricingStep[];
  partners: Array<{
    parvw: string;
    role: string;
    partnerId: string;
    name: string;
    city: string;
    provenance: string;
  }>;
  vbfaFlow: LiveVbfaHop[];
  scheduleLines: LiveVbepScheduleLine[];
  billingDocs: LiveBillingDoc[];
  milestonePlans: LiveMilestonePlan[];
  kmatConfig?: {
    cuobj: string;
    material: string;
    strategy: string;
    zzTagNo: string;
    characteristics: Array<{ name: string; value: string; surcharge?: string }>;
  };
  customerSalesArea?: LiveHanaCustomerSalesArea;
  returnInfo?: {
    originalInvoice: string;
    returnDelivery: string;
    bwart: string;
    stockBucket: string;
    mrpOutboundDemand: number;
    creditMemoId: string;
    creditMemoFaksk: string;
    claimedAmount: string;
    netAfterRestock: string;
    restockCondition: string;
    disputeAmount: string;
    pendingVbrk: string;
  };
}

interface ParsedCharacteristicDef {
  name: string;
  label: string;
  unit?: string;
  required: boolean;
  kind: "enum" | "int_range" | "decimal_range" | "bool";
  enumOptions: string[];
  min?: number;
  max?: number;
  step?: number;
  defaultValue: string | number | boolean;
}

interface ConfiguratorComponentAtpView {
  recommended_plant_id?: string | null;
  earliest_ship_date?: string;
  all_components_available?: boolean;
  total_lead_time_days?: number;
  shop_lead_time_days?: number;
  routing_hours?: string;
  custom_lead_time_delta_days?: number;
  per_plant_summary?: Array<{
    plant_id: string;
    plant_name: string;
    all_components_in_stock: boolean;
    missing_components_count: number;
    bottleneck_lead_time_days: number;
    total_lead_time_days: number;
    estimated_ship_date: string;
  }>;
  per_component?: Array<{
    part_id: string;
    description: string;
    required_qty: string;
    best_plant_id?: string | null;
    total_available: string;
    shortage_qty: string;
    item_lead_time_days: number;
    component_ready: boolean;
    stock_by_plant?: Array<{ plant_id: string; unrestricted: string; available: string }>;
  }>;
}

interface QuoteRevisionEntry {
  quote_id: string;
  revision_number: number;
  title: string;
  quote_date: string;
  valid_until?: string | null;
  lifecycle_status: string;
  grand_total: string;
  parent_quote_id?: string | null;
  superseded_by_quote_id?: string | null;
  sent_at?: string | null;
  accepted_at?: string | null;
  expired_at?: string | null;
}

interface OrderRescueModalState {
  mode: "split" | "swap" | "plant" | "reconfigure";
  order: ExtendedSalesOrderRecord;
  line: SalesOrderLineRecord;
}

// ============================================================================
// Pure Formatting & Mapping Helpers
// ============================================================================

function mapDepartmentToHub(raw?: string | null): "finance" | "engineering" | "operations" | "quality" | "sales" {
  const lower = (raw ?? "").trim().toLowerCase();
  if (lower.includes("fin") || lower.includes("pric") || lower.includes("acct") || lower.includes("credit")) {
    return "finance";
  }
  if (lower.includes("eng") || lower.includes("cad") || lower.includes("eco")) {
    return "engineering";
  }
  if (lower.includes("qual") || lower.includes("ncr") || lower.includes("capa")) {
    return "quality";
  }
  if (lower.includes("sale") || lower.includes("crm")) {
    return "sales";
  }
  return "operations";
}

function splitQuoteBaseAndRevision(quoteId: string): { baseId: string; revNum: number } {
  const match = /^(.*)-R(\d+)$/i.exec(quoteId.trim());
  if (!match) return { baseId: quoteId.trim(), revNum: 1 };
  const parsed = Number.parseInt(match[2], 10);
  return { baseId: match[1], revNum: Number.isFinite(parsed) && parsed > 0 ? parsed : 1 };
}

function formatHubDepartmentLabel(dept?: string | null): string {
  switch ((dept ?? "").toLowerCase()) {
    case "finance":
      return "Finance";
    case "engineering":
      return "Engineering";
    case "operations":
      return "Operations";
    case "quality":
      return "Quality";
    case "sales":
      return "Sales";
    default:
      return formatEnumLabel(dept ?? "operations");
  }
}

function addDaysIso(isoDate: string, days: number): string {
  const d = /^\d{4}-\d{2}-\d{2}$/.test(isoDate) ? new Date(`${isoDate}T00:00:00Z`) : new Date();
  d.setUTCDate(d.getUTCDate() + days);
  return d.toISOString().slice(0, 10);
}

function fmtCcy(raw: unknown, ccy: string, showSign = false): string {
  if (raw === null || raw === undefined) return formatMoney(0, ccy || "USD", showSign);
  if (typeof raw === "object") {
    const obj = raw as Record<string, unknown>;
    const amt = obj.amount ?? 0;
    const c = typeof obj.currency === "string" && obj.currency.trim() ? obj.currency : ccy || "USD";
    return formatMoney(String(amt), c, showSign);
  }
  const s = String(raw).trim();
  if (/^[+-]?[€$¥£]/.test(s)) return s;
  return formatMoney(s, ccy || "USD", showSign);
}

function formatQtyField(raw: unknown): string {
  if (raw === null || raw === undefined) return "0";
  if (typeof raw === "object") {
    const obj = raw as Record<string, unknown>;
    const val = obj.value ?? obj.qty ?? 0;
    const unit = obj.unit ? ` ${String(obj.unit).toUpperCase()}` : "";
    return `${String(val)}${unit}`;
  }
  return String(raw);
}

function formatPostalAddress(addr?: PostalAddress | null): string {
  if (!addr) return "";
  const parts = [
    addr.street,
    addr.street2,
    [addr.city, addr.state, addr.postal_code].filter(Boolean).join(", "),
    addr.country_iso2,
  ]
    .map((p) => (p ?? "").trim())
    .filter(Boolean);
  return parts.join(" · ");
}

function formatNoteTimestamp(iso: string): string {
  if (!iso) return "";
  const d = new Date(iso);
  if (Number.isNaN(d.getTime())) return iso;
  return d.toLocaleString(undefined, {
    month: "short",
    day: "numeric",
    hour: "numeric",
    minute: "2-digit",
  });
}

function computeOrderTotal(order: ExtendedSalesOrderRecord): number {
  return (order.lines ?? []).reduce(
    (sum, l) => sum + parseDecimal(l.qty_ordered) * parseDecimal(l.unit_price),
    0,
  );
}

function computeOpenOrderValue(order: ExtendedSalesOrderRecord): number {
  return (order.lines ?? []).reduce((sum, l) => {
    const openQty = Math.max(0, parseDecimal(l.qty_ordered) - parseDecimal(l.qty_shipped ?? "0"));
    return sum + openQty * parseDecimal(l.unit_price);
  }, 0);
}

function isOrderClosedStatus(status?: string): boolean {
  const s = (status ?? "").trim().toLowerCase();
  return s === "shipped" || s === "invoiced" || s === "closed" || s === "cancelled";
}

function isOrderPartiallyShipped(order?: ExtendedSalesOrderRecord | null): boolean {
  if (!order) return false;
  const s = (order.status ?? "").trim().toLowerCase();
  if (s === "partially_shipped" || s === "partiallyshipped") return true;
  return (order.lines ?? []).some((l) => parseDecimal(l.qty_shipped ?? "0") > 0);
}

const PARTIALLY_SHIPPED_CANCEL_TOOLTIP =
  "Partially shipped orders cannot be cancelled — close remaining open lines or issue an RMA";

function isIsoDateStrictlyBefore(dateStr: string | null | undefined, todayIso: string): boolean {
  const trimmed = (dateStr ?? "").trim();
  if (!/^\d{4}-\d{2}-\d{2}/.test(trimmed)) return false;
  return trimmed.slice(0, 10) < todayIso;
}

function getQuoteAwardBlockReason(
  quote: { status: string; convertedSoId?: string; validUntil?: string },
  todayIso: string,
): string | null {
  const statusLower = quote.status.trim().toLowerCase();
  if (statusLower === "converted" || Boolean(quote.convertedSoId)) {
    return "Quote has already been converted to a Sales Order";
  }
  if (statusLower === "superseded") {
    return "Superseded quote cannot be awarded — use the latest revision";
  }
  if (statusLower === "expired") {
    return "Expired quote cannot be awarded";
  }
  if (statusLower === "declined") {
    return "Declined quote cannot be awarded";
  }
  if (isIsoDateStrictlyBefore(quote.validUntil, todayIso)) {
    return "Expired quote cannot be awarded";
  }
  return null;
}

function formatQuoteStatusDisplay(status: string): string {
  const lower = status.trim().toLowerCase();
  if (lower === "superseded") return "Superseded";
  if (lower === "expired") return "Expired";
  if (lower === "declined") return "Declined";
  return formatStatusLabel(status);
}

function quoteInspectorTone(status: string, alreadyConverted: boolean): StatusTone {
  const lower = status.trim().toLowerCase();
  if (alreadyConverted || lower === "accepted" || lower === "approved") return "green";
  if (lower === "expired") return "amber";
  if (lower === "declined") return "red";
  if (lower === "superseded") return "neutral";
  return "teal";
}

function isEngineeringBlockText(text?: string | null): boolean {
  const trimmed = (text ?? "").trim();
  if (!trimmed) return false;
  return /(?:^|[\s_:"'(/,-])(?:02(?:$|[\s_:"')/,-])|eng|eco|cad|design|drawing|spec|technical)/i.test(
    trimmed,
  );
}

function extractCustomerDeliveryHoldReason(
  customer?: ExtendedCustomerRecord | null,
  blocker?: ExtendedSalesOrderBlocker | null,
): string {
  const custCode = customer?.delivery_block?.trim();
  if (custCode) return custCode;
  const detail = blocker?.detail?.trim() ?? "";
  const quoted = detail.match(/delivery block:\s*"([^"]+)"/i);
  if (quoted?.[1]) return quoted[1];
  return detail;
}

function isCustomerDeliveryEngineeringHold(
  customer?: ExtendedCustomerRecord | null,
  blockers: ExtendedSalesOrderBlocker[] = [],
): boolean {
  if (isEngineeringBlockText(customer?.delivery_block)) return true;
  const customerDeliveryBlockers = blockers.filter(
    (b) => b.code.toUpperCase() === "CUSTOMER_DELIVERY_BLOCK",
  );
  return customerDeliveryBlockers.some(
    (b) =>
      (b.department ?? "").trim().toLowerCase() === "engineering" ||
      isEngineeringBlockText(extractCustomerDeliveryHoldReason(customer, b)),
  );
}

type HoldReleaseScope = "finance" | "engineering" | "mixed";

function classifyOrderHoldReleaseScope(
  order?: ExtendedSalesOrderRecord | null,
  customer?: ExtendedCustomerRecord | null,
  blockers: ExtendedSalesOrderBlocker[] = [],
): HoldReleaseScope {
  if (!order) return "finance";

  const creditLower = (order.credit_status ?? "").trim().toLowerCase();
  const hasCreditHold =
    creditLower === "blocked" ||
    Boolean(customer?.credit_hold && creditLower !== "released") ||
    blockers.some((b) =>
      ["CREDIT_BLOCKED", "CUSTOMER_CREDIT_HOLD", "CREDIT_LIMIT_EXCEEDED"].includes(
        b.code.toUpperCase(),
      ),
    );

  const hasBillingHold =
    Boolean(order.billing_block?.trim()) ||
    Boolean(customer?.billing_block?.trim()) ||
    blockers.some((b) =>
      ["ORDER_BILLING_BLOCK", "CUSTOMER_BILLING_BLOCK"].includes(b.code.toUpperCase()),
    );

  const deliveryBlockText = order.delivery_block?.trim() ?? "";
  const deliveryBlockers = blockers.filter(
    (b) => b.code.toUpperCase() === "ORDER_DELIVERY_BLOCK",
  );
  const hasOrderDeliveryHold = Boolean(deliveryBlockText) || deliveryBlockers.length > 0;
  const orderDeliveryIsEngineering =
    isEngineeringBlockText(deliveryBlockText) ||
    deliveryBlockers.some((b) => (b.department ?? "").trim().toLowerCase() === "engineering");

  const hasCustomerDeliveryHold =
    Boolean(customer?.delivery_block?.trim()) ||
    blockers.some((b) => b.code.toUpperCase() === "CUSTOMER_DELIVERY_BLOCK");
  const customerDeliveryIsEngineering =
    hasCustomerDeliveryHold && isCustomerDeliveryEngineeringHold(customer, blockers);

  const hasEngDeliveryHold =
    (hasOrderDeliveryHold && orderDeliveryIsEngineering) || customerDeliveryIsEngineering;
  const hasFinanceDeliveryHold =
    (hasOrderDeliveryHold && !orderDeliveryIsEngineering) ||
    (hasCustomerDeliveryHold && !customerDeliveryIsEngineering);
  const hasFinanceHold = hasCreditHold || hasBillingHold || hasFinanceDeliveryHold;

  if (hasEngDeliveryHold && hasFinanceHold) return "mixed";
  if (hasEngDeliveryHold) return "engineering";
  return "finance";
}

function holdReleaseCopy(scope: HoldReleaseScope): {
  buttonLabel: string;
  modalTitlePrefix: string;
  modalSubtitle: string;
  readonlyTag: string;
  placeholder: string;
} {
  if (scope === "engineering") {
    return {
      buttonLabel: "Request Engineering Release",
      modalTitlePrefix: "Request Engineering Release",
      modalSubtitle:
        "Engineering delivery holds require Engineering sign-off. Submit a release request to Approvals for review.",
      readonlyTag: "Engineering Approval Required",
      placeholder: "e.g. Drawing sign-off complete; requesting Engineering hold release",
    };
  }
  if (scope === "mixed") {
    return {
      buttonLabel: "Request Hold Release",
      modalTitlePrefix: "Request Hold Release",
      modalSubtitle:
        "This order has both Finance and Engineering holds. Submit a release request to Approvals for sign-off.",
      readonlyTag: "Finance & Engineering Approval Required",
      placeholder: "e.g. Deposit received and drawing approved; requesting hold release",
    };
  }
  return {
    buttonLabel: "Request Finance Release",
    modalTitlePrefix: "Request Finance Release",
    modalSubtitle:
      "Credit limits and order holds are managed by Finance. Submit a release request to Approvals for sign-off.",
    readonlyTag: "Finance Approval Required",
    placeholder: "e.g. Wire deposit received; requesting Finance credit release",
  };
}

function orderHasHeaderBlock(
  order: ExtendedSalesOrderRecord,
  customer?: ExtendedCustomerRecord | null,
): boolean {
  const creditStatus = (order.credit_status ?? "").toLowerCase();
  const creditReleased = creditStatus === "released";
  if (order.delivery_block?.trim()) return true;
  if (order.billing_block?.trim()) return true;
  if (creditStatus === "blocked") return true;
  if (!creditReleased && customer?.credit_hold) return true;
  if (customer?.delivery_block?.trim()) return true;
  if (customer?.billing_block?.trim()) return true;
  return false;
}

function humanOrderStatus(status?: string): { label: string; badge: string; tone: StatusTone } {
  switch ((status ?? "confirmed").toLowerCase()) {
    case "draft":
      return { label: "Draft", badge: "badge-neutral", tone: "neutral" };
    case "confirmed":
      return { label: "Confirmed", badge: "badge-teal", tone: "teal" };
    case "in_production":
      return { label: "In Production", badge: "badge-blue", tone: "blue" };
    case "partially_shipped":
      return { label: "Partially Shipped", badge: "badge-amber", tone: "amber" };
    case "shipped":
      return { label: "Shipped", badge: "badge-green", tone: "green" };
    case "invoiced":
      return { label: "Invoiced", badge: "badge-green", tone: "green" };
    case "closed":
      return { label: "Closed", badge: "badge-neutral", tone: "neutral" };
    case "cancelled":
      return { label: "Cancelled", badge: "badge-red", tone: "red" };
    default:
      return { label: status || "Confirmed", badge: "badge-teal", tone: "teal" };
  }
}

function noteKindMeta(kind?: string): { label: string; badge: string } {
  switch ((kind ?? "note").toLowerCase()) {
    case "escalation":
      return { label: "Escalation", badge: "badge-red" };
    case "workaround":
      return { label: "Workaround", badge: "badge-amber" };
    default:
      return { label: "Note", badge: "badge-neutral" };
  }
}

function parseCharacteristicDef(raw: Record<string, unknown>): ParsedCharacteristicDef {
  const name = String(raw.name ?? "option");
  const label = String(raw.label ?? name);
  const unit = typeof raw.unit === "string" && raw.unit.trim() ? raw.unit.trim() : undefined;
  const required = Boolean(raw.required ?? true);

  const charObj = (raw.characteristic && typeof raw.characteristic === "object"
    ? raw.characteristic
    : {}) as Record<string, unknown>;
  const rawType = String(charObj.type ?? "enum").toLowerCase();
  const domain = charObj.domain;

  let kind: ParsedCharacteristicDef["kind"] = "enum";
  let enumOptions: string[] = [];
  let min: number | undefined;
  let max: number | undefined;
  let step: number | undefined;

  if (rawType === "enum") {
    kind = "enum";
    enumOptions = Array.isArray(domain) ? domain.map((v) => String(v)) : [];
  } else if (rawType === "int_range") {
    kind = "int_range";
    const d = (domain && typeof domain === "object" ? domain : {}) as Record<string, unknown>;
    min = Number(d.min ?? 0);
    max = Number(d.max ?? 100);
    step = Math.max(1, Number(d.step ?? 1));
  } else if (rawType === "decimal_range") {
    kind = "decimal_range";
    const d = (domain && typeof domain === "object" ? domain : {}) as Record<string, unknown>;
    min = parseDecimal(String(d.min ?? "0"));
    max = parseDecimal(String(d.max ?? "100"));
    step = parseDecimal(String(d.step ?? "0.1")) || 0.1;
  } else if (rawType === "bool") {
    kind = "bool";
  }

  let defaultValue: string | number | boolean =
    kind === "bool" ? false : kind === "enum" ? enumOptions[0] ?? "" : min ?? 0;

  if (raw.default !== undefined && raw.default !== null) {
    if (typeof raw.default === "object") {
      const defObj = raw.default as Record<string, unknown>;
      const val = defObj.value;
      if (kind === "bool") defaultValue = Boolean(val);
      else if (kind === "int_range") defaultValue = Number(val ?? min ?? 0);
      else if (kind === "decimal_range") defaultValue = parseDecimal(String(val ?? min ?? 0));
      else defaultValue = String(val ?? enumOptions[0] ?? "");
    } else if (kind === "bool") {
      defaultValue = Boolean(raw.default);
    } else if (kind === "int_range") {
      defaultValue = Number(raw.default);
    } else if (kind === "decimal_range") {
      defaultValue = parseDecimal(String(raw.default));
    } else {
      defaultValue = String(raw.default);
    }
  }

  return { name, label, unit, required, kind, enumOptions, min, max, step, defaultValue };
}

function unwrapCharValue(raw: unknown): string {
  if (raw === null || raw === undefined) return "";
  if (typeof raw === "object" && "value" in (raw as Record<string, unknown>)) {
    return String((raw as Record<string, unknown>).value ?? "");
  }
  return String(raw);
}

function buildInitialSelections(family: ConfiguratorFamilyInfo): Record<string, string | number | boolean> {
  const out: Record<string, string | number | boolean> = {};
  for (const raw of family.characteristics ?? []) {
    const parsed = parseCharacteristicDef(raw);
    out[parsed.name] = parsed.defaultValue;
  }
  return out;
}

// ============================================================================
// Preview fallback sales orders used when no server is connected
// ============================================================================

function buildPreviewSalesOrders(company: string): ExtendedSalesOrderRecord[] {
  const today = todayIsoDate();
  return [
    {
      id: "SO-2026-104",
      company,
      plant_id: "MAIN",
      customer_id: "CUST-AERO-01",
      customer_po: "PO-AERO-8821",
      order_date: addDaysIso(today, -4),
      requested_date: addDaysIso(today, 6),
      currency: "USD",
      payment_terms_days: 30,
      status: "confirmed",
      bill_to: {
        street: "4500 Aviation Pkwy",
        city: "Cedar Rapids",
        state: "IA",
        postal_code: "52404",
        country_iso2: "US",
      },
      ship_to: {
        street: "4500 Aviation Pkwy, Dock B",
        city: "Cedar Rapids",
        state: "IA",
        postal_code: "52404",
        country_iso2: "US",
      },
      partners: {
        sold_to: "AeroDynamics Systems",
        ship_to_name: "AeroDynamics Receiving Dock B",
        bill_to_name: "AeroDynamics Accounts Payable",
        payer_name: "AeroDynamics Treasury",
      },
      lines: [
        {
          line_no: 10,
          item_id: "PRT-MNT-401",
          description: "CNC Machined Housing Bracket (6061-T6)",
          qty_ordered: "12",
          qty_shipped: "0",
          unit: "ea",
          unit_price: "145.00",
          requested_date: addDaysIso(today, 6),
        },
        {
          line_no: 20,
          item_id: "PRT-SHF-405",
          description: "Precision Stainless Drive Shaft",
          qty_ordered: "12",
          qty_shipped: "0",
          unit: "ea",
          unit_price: "88.50",
          requested_date: addDaysIso(today, 6),
        },
      ],
      notes: [
        {
          id: "NOTE-0001",
          created_at: new Date(Date.now() - 86_400_000).toISOString(),
          author: "Sales Desk",
          department: "Sales",
          kind: "note",
          body: "Customer requested certification packet inside shipping carton.",
          resolved: false,
        },
      ],
    },
    {
      id: "SO-2026-112",
      company,
      plant_id: "MAIN",
      customer_id: "CUST-MED-02",
      customer_po: "PO-MED-4410",
      order_date: addDaysIso(today, -2),
      requested_date: addDaysIso(today, 9),
      currency: "USD",
      payment_terms_days: 30,
      status: "confirmed",
      delivery_block: "Engineering Sign-Off Required",
      credit_status: "blocked",
      bill_to: {
        street: "910 Innovation Way",
        city: "Minneapolis",
        state: "MN",
        postal_code: "55414",
        country_iso2: "US",
      },
      ship_to: {
        street: "910 Innovation Way, Bldg 3",
        city: "Minneapolis",
        state: "MN",
        postal_code: "55414",
        country_iso2: "US",
      },
      partners: {
        sold_to: "MedDevice Precision",
        ship_to_name: "MedDevice Cleanroom Receiving",
        bill_to_name: "MedDevice AP",
        payer_name: "MedDevice Precision",
      },
      lines: [
        {
          line_no: 10,
          item_id: "ASM-PUMP-200",
          description: "Precision Pump Manifold Assembly",
          qty_ordered: "20",
          qty_shipped: "0",
          unit: "ea",
          unit_price: "1505.00",
          requested_date: addDaysIso(today, 9),
        },
      ],
      notes: [
        {
          id: "NOTE-0002",
          created_at: new Date(Date.now() - 43_200_000).toISOString(),
          author: "Shari",
          department: "Finance",
          kind: "escalation",
          body: "Awaiting wire payment on Invoice INV-2026-071 before releasing credit hold.",
          resolved: false,
        },
      ],
    },
  ];
}

function synthesizePreviewDiagnostics(
  order: ExtendedSalesOrderRecord,
  customerName: string,
): SalesOrderDiagnosticsResponse {
  const blockers: SalesOrderBlocker[] = [];
  if (order.status === "cancelled") {
    blockers.push({
      code: "ORDER_CANCELLED",
      severity: "error",
      department: "Sales",
      title: "Sales order is cancelled",
      detail: `Order ${order.id} has been cancelled and cannot be shipped.`,
      suggested_action: "Create a new order if the customer still needs these items.",
    });
  }
  if ((order.credit_status ?? "").toLowerCase() === "blocked") {
    blockers.push({
      code: "CREDIT_BLOCKED",
      severity: "error",
      department: "Finance",
      title: "Credit hold active on order",
      detail: `Order ${order.id} is currently on credit hold.`,
      suggested_action: "Have Finance review customer balance and release credit before shipping.",
    });
  }
  if (order.delivery_block?.trim()) {
    const delDept = isEngineeringBlockText(order.delivery_block) ? "Engineering" : "Operations";
    blockers.push({
      code: "ORDER_DELIVERY_BLOCK",
      severity: "error",
      department: delDept,
      title: "Delivery block set on sales order",
      detail: `Order ${order.id} has an active delivery block: "${order.delivery_block}".`,
      suggested_action: `Confirm readiness with ${delDept} and clear the delivery block before shipping.`,
    });
  }
  if (order.billing_block?.trim()) {
    blockers.push({
      code: "ORDER_BILLING_BLOCK",
      severity: "error",
      department: "Finance",
      title: "Billing block set on sales order",
      detail: `Order ${order.id} has an active billing block: "${order.billing_block}".`,
      suggested_action: "Confirm pricing and PO terms with Finance, then clear the billing block.",
    });
  }
  if (!order.ship_to?.street && !order.ship_to?.city) {
    blockers.push({
      code: "MISSING_SHIP_TO",
      severity: "error",
      department: "Sales",
      title: "Shipping address is missing",
      detail: `Order ${order.id} does not have a shipping address yet.`,
      suggested_action: "Click Edit Order to enter a ship-to address.",
    });
  }

  const lineAvailability: SalesOrderLineAvailability[] = (order.lines ?? []).map((l) => {
    const ordered = parseDecimal(l.qty_ordered);
    const shipped = parseDecimal(l.qty_shipped ?? "0");
    const open = Math.max(0, ordered - shipped);
    const avail = open;
    return {
      line_no: l.line_no,
      item_id: l.item_id,
      part_id: l.item_id,
      description: l.description,
      unit: l.unit,
      qty_ordered: l.qty_ordered,
      qty_shipped: l.qty_shipped ?? "0",
      qty_open: String(open),
      on_hand: String(Math.max(open, ordered)),
      available: String(avail),
      shortfall: "0",
      status: "available",
    };
  });

  const errorCount = blockers.filter((b) => b.severity === "error").length;
  const warningCount = blockers.filter((b) => b.severity === "warning").length;
  const orderTotal = computeOrderTotal(order).toFixed(2);

  return {
    company: order.company,
    order,
    customer: {
      id: order.customer_id,
      name: customerName,
      credit_hold: (order.credit_status ?? "").toLowerCase() === "blocked",
      open_ar_estimate: "0.00",
      order_total: orderTotal,
      total_exposure: orderTotal,
    },
    line_availability: lineAvailability,
    blockers,
    can_ship: errorCount === 0,
    error_count: errorCount,
    warning_count: warningCount,
  };
}

// ============================================================================
// SAP HANA SD helpers for per-line pricing waterfalls and credit release simulation
// ============================================================================

function buildLinePricingWaterfall(
  rawLine: Record<string, unknown>,
  ccy: string,
  fallbackNetRaw: unknown,
): {
  pricingWaterfall: LiveHanaPricingStep[];
  vprsCost?: string;
  marginAmount?: string;
  marginPct?: string;
} {
  const wfObj = (rawLine.pricing_waterfall && typeof rawLine.pricing_waterfall === "object"
    ? rawLine.pricing_waterfall
    : null) as Record<string, unknown> | null;
  const rawConds: Array<Record<string, unknown>> = Array.isArray(wfObj?.lines)
    ? (wfObj!.lines as Array<Record<string, unknown>>)
    : Array.isArray(wfObj?.conditions)
      ? (wfObj!.conditions as Array<Record<string, unknown>>)
      : Array.isArray(rawLine.pricing_conditions)
        ? (rawLine.pricing_conditions as Array<Record<string, unknown>>)
        : [];

  const pricingWaterfall: LiveHanaPricingStep[] = rawConds.map((c, idx) => {
    const kschl = String(c.kschl ?? c.condition_type ?? `C${idx + 1}`);
    const stat = Boolean(c.is_statistical ?? c.statistical ?? kschl.toUpperCase() === "VPRS");
    const rateVal = c.rate !== undefined ? String(c.rate) : "";
    const rateUnit = String(c.rate_unit ?? c.currency_or_unit ?? c.unit ?? "");
    const amtRaw = c.condition_value ?? c.amount ?? c.value ?? 0;
    const amtNum =
      typeof amtRaw === "object" && amtRaw !== null
        ? parseDecimal(String((amtRaw as Record<string, unknown>).amount ?? "0"))
        : parseDecimal(String(amtRaw));
    const inactiveRaw = c.inactive_reason ?? c.kinak;
    const inactiveReason =
      typeof inactiveRaw === "string" && inactiveRaw.trim()
        ? inactiveRaw.trim()
        : Boolean(c.is_inactive)
          ? "X"
          : undefined;
    return {
      step: Number(c.step ?? (idx + 1) * 10),
      kschl,
      label: String(c.description ?? c.label ?? kschl),
      rate: rateVal ? `${rateVal}${rateUnit ? ` ${rateUnit}` : ""}` : "—",
      amount: fmtCcy(amtRaw, ccy, amtNum > 0 && kschl !== "PR00" && !stat && !inactiveReason),
      currency: ccy,
      statistical: stat,
      isTotal: kschl.toUpperCase() === "NETWR",
      inactiveReason,
    };
  });

  const netTotalRaw =
    rawLine.pricing_net_total ?? wfObj?.customer_net_value ?? rawLine.net_value ?? fallbackNetRaw ?? "0";
  if (pricingWaterfall.length > 0 && !pricingWaterfall.some((s) => s.kschl === "NETWR")) {
    const insertAt = pricingWaterfall.findIndex((s) => s.statistical);
    const netStep: LiveHanaPricingStep = {
      step: 70,
      kschl: "NETWR",
      label: "Net Value (VBAP.NETWR)",
      rate: "Active Total",
      amount: fmtCcy(netTotalRaw, ccy),
      currency: ccy,
      isTotal: true,
    };
    if (insertAt >= 0) pricingWaterfall.splice(insertAt, 0, netStep);
    else pricingWaterfall.push(netStep);
  } else if (pricingWaterfall.length === 0) {
    pricingWaterfall.push({
      step: 10,
      kschl: "NETWR",
      label: "Line Net Value (VBAP.NETWR)",
      rate: "Active Total",
      amount: fmtCcy(netTotalRaw, ccy),
      currency: ccy,
      isTotal: true,
    });
  }

  const vprsRaw = rawLine.vprs_cost ?? wfObj?.statistical_cost_vprs;
  const marginAmtRaw = rawLine.contribution_margin_amount ?? wfObj?.contribution_margin_amount;
  const marginPctRaw = rawLine.contribution_margin_pct ?? wfObj?.contribution_margin_pct;

  return {
    pricingWaterfall,
    vprsCost: vprsRaw !== undefined && vprsRaw !== null ? fmtCcy(vprsRaw, ccy) : undefined,
    marginAmount:
      marginAmtRaw !== undefined && marginAmtRaw !== null ? fmtCcy(marginAmtRaw, ccy) : undefined,
    marginPct:
      marginPctRaw !== undefined && marginPctRaw !== null
        ? `${parseDecimal(String(marginPctRaw)).toFixed(2)}%`
        : undefined,
  };
}

function mapOfflineBkqOrders(orders: HanaSalesOrder[]): LiveHanaOrderView[] {
  return orders.map((o) => {
    const lines: LiveHanaOrderLine[] = o.lines.map((l, idx) => {
      if (idx === 0) {
        return {
          ...l,
          pricingWaterfall: o.pricingWaterfall,
          vprsCost: o.vprsCost,
          marginAmount: o.marginAmount,
          marginPct: o.marginPct,
        };
      }
      const lineNetNum = parseDecimal(l.netValue.replace(/[€$£¥,\s]/g, ""));
      const unitRate = l.orderedQty > 0 ? lineNetNum / l.orderedQty : lineNetNum;
      const lineWaterfall: LiveHanaPricingStep[] = l.rejectionCode
        ? [
            {
              step: 10,
              kschl: "PR00",
              label: `Base List Price (${l.rejectionLabel ?? "Rejected"})`,
              rate: `${formatMoney(unitRate, l.currency)} / ${l.unit}`,
              amount: l.netValue,
              currency: l.currency,
            },
            {
              step: 70,
              kschl: "NETWR",
              label: "Net Value (VBAP.NETWR — Excluded)",
              rate: `ABGRU ${l.rejectionCode}`,
              amount: formatMoney(0, l.currency),
              currency: l.currency,
              isTotal: true,
            },
          ]
        : [
            {
              step: 10,
              kschl: "PR00",
              label: "Base List Price",
              rate: `${formatMoney(unitRate, l.currency)} / ${l.unit}`,
              amount: l.netValue,
              currency: l.currency,
            },
            {
              step: 70,
              kschl: "NETWR",
              label: "Net Value (VBAP.NETWR)",
              rate: "Active Total",
              amount: l.netValue,
              currency: l.currency,
              isTotal: true,
            },
          ];
      return {
        ...l,
        pricingWaterfall: lineWaterfall,
      };
    });

    return {
      ...o,
      lines,
      creditBlocked: o.cmgst === "B",
      creditReleased: o.cmgst === "A",
      scheduleLines: [],
      billingDocs: [],
      milestonePlans: [],
    };
  });
}

function partnerRoleName(parvw: string): string {
  switch (parvw.toUpperCase()) {
    case "AG":
    case "SP":
      return "Sold-To";
    case "WE":
    case "SH":
      return "Ship-To";
    case "RE":
    case "BP":
      return "Bill-To";
    case "RG":
    case "PY":
      return "Payer";
    default:
      return parvw;
  }
}

function vbtypMeta(vbtyp: string): { docType: string; table: string } {
  switch (vbtyp.toUpperCase()) {
    case "G":
      return { docType: "Contract", table: "VBAK/VBAP" };
    case "C":
      return { docType: "Sales Order", table: "VBAK/VBAP" };
    case "H":
      return { docType: "Return Order", table: "VBAK/VBAP" };
    case "K":
      return { docType: "Credit Memo Req", table: "VBAK/VBAP" };
    case "J":
      return { docType: "Outbound Delivery", table: "LIKP/LIPS" };
    case "T":
      return { docType: "Returns Delivery", table: "LIKP/LIPS" };
    case "R":
      return { docType: "Goods Movement", table: "MATDOC" };
    case "M":
    case "O":
      return { docType: "Billing Document", table: "VBRK/VBRP" };
    case "+":
      return { docType: "Accounting Doc", table: "ACDOCA" };
    default:
      return { docType: `Doc (${vbtyp})`, table: "VBFA" };
  }
}

function extractLiveHanaSalesOrders(raw: Record<string, unknown> | undefined): LiveHanaOrderView[] {
  if (!raw || typeof raw !== "object" || !Array.isArray(raw.orders)) return [];
  const topBillingDocs = Array.isArray(raw.billing_docs)
    ? (raw.billing_docs as Array<Record<string, unknown>>)
    : [];
  const topBillingPlans = Array.isArray(raw.billing_plans)
    ? (raw.billing_plans as Array<Record<string, unknown>>)
    : [];
  const topSalesAreas = Array.isArray(raw.customer_sales_areas)
    ? (raw.customer_sales_areas as Array<Record<string, unknown>>)
    : [];

  return (raw.orders as Array<Record<string, unknown>>).map((o) => {
    const vbeln = String(o.vbeln ?? o.order_id ?? "");
    const auart = String(o.auart ?? "OR");
    const ccy = String(o.currency ?? "USD");
    const companyCode = String(o.company_code ?? o.company ?? "");
    const vkorg = String(o.vkorg ?? companyCode);
    const cmgst =
      o.cmgst !== undefined && o.cmgst !== null
        ? String(o.cmgst)
        : o.credit_status_cmgst
          ? String(o.credit_status_cmgst)
          : undefined;
    const creditBlocked = Boolean(o.credit_blocked ?? cmgst === "B");
    const creditReleased = Boolean(o.credit_released ?? (cmgst === "A" || cmgst === "D"));

    const rawLines = Array.isArray(o.lines) ? (o.lines as Array<Record<string, unknown>>) : [];
    const scheduleLines: LiveVbepScheduleLine[] = [];

    const lines: LiveHanaOrderLine[] = rawLines.map((l) => {
      const posnr = String(l.posnr ?? "000010");
      const abgru = l.abgru ? String(l.abgru) : undefined;
      const isRejected = Boolean(l.is_rejected || abgru);
      const sls = Array.isArray(l.schedule_lines)
        ? (l.schedule_lines as Array<Record<string, unknown>>)
        : [];
      for (const sl of sls) {
        scheduleLines.push({
          posnr,
          etenr: String(sl.etenr ?? "0001"),
          edatu: String(sl.edatu ?? sl.delivery_date ?? ""),
          wmeng: String(sl.wmeng ?? sl.ordered_qty ?? "0"),
          bmeng: String(sl.bmeng ?? sl.confirmed_qty ?? "0"),
          shippedQty: String(sl.shipped_qty ?? "0"),
          deliveryBlock: sl.delivery_block ? String(sl.delivery_block) : undefined,
        });
      }
      const linePricing = buildLinePricingWaterfall(l, ccy, o.active_backlog_total);
      return {
        posnr,
        matnr: String(l.matnr ?? ""),
        description: String(l.description ?? l.matnr ?? ""),
        orderedQty: parseDecimal(String(l.ordered_qty ?? "0")),
        shippedQty: parseDecimal(String(l.shipped_qty ?? "0")),
        openQty: parseDecimal(String(l.open_qty ?? "0")),
        unit: String(l.uom ?? l.unit ?? "EA"),
        netValue: fmtCcy(l.net_value ?? l.pricing_net_total, ccy),
        currency: ccy,
        deliveryBlock: l.delivery_block_lifsk ? `LIFSK ${String(l.delivery_block_lifsk)}` : undefined,
        rejectionCode: isRejected ? abgru ?? "REJ" : undefined,
        rejectionLabel: isRejected
          ? abgru
            ? `ABGRU ${abgru} · Rejected`
            : "Rejected"
          : undefined,
        cuobj: l.cuobj ? String(l.cuobj) : undefined,
        zzTagNo: l.zz_tag_no ? String(l.zz_tag_no) : undefined,
        pricingWaterfall: linePricing.pricingWaterfall,
        vprsCost: linePricing.vprsCost,
        marginAmount: linePricing.marginAmount,
        marginPct: linePricing.marginPct,
      };
    });

    const firstLine = lines[0];
    const netTotalRaw = o.active_backlog_total ?? rawLines[0]?.pricing_net_total ?? "0";

    const rawPartners = Array.isArray(o.partners) ? (o.partners as Array<Record<string, unknown>>) : [];
    const partners = rawPartners.map((p) => {
      const parvw = String(p.parvw ?? p.role ?? "AG");
      return {
        parvw,
        role: String(p.role_label ?? partnerRoleName(parvw)),
        partnerId: String(p.partner_id ?? p.kunnr ?? ""),
        name: String(p.name ?? p.partner_name ?? p.partner_id ?? ""),
        city: String(p.city ?? p.country ?? "—"),
        provenance: String(p.provenance ?? p.address ?? `VBPA ${parvw}`),
      };
    });

    const vbfaFlow: LiveVbfaHop[] = [];
    const graphObj = (o.document_flow_graph && typeof o.document_flow_graph === "object"
      ? o.document_flow_graph
      : null) as Record<string, unknown> | null;
    if (graphObj && Array.isArray(graphObj.nodes) && (graphObj.nodes as unknown[]).length > 0) {
      (graphObj.nodes as Array<Record<string, unknown>>).forEach((n, idx) => {
        const vbtyp = String(n.vbtyp ?? n.doc_category ?? "C");
        const meta = vbtypMeta(vbtyp);
        vbfaFlow.push({
          seq: idx + 1,
          docNumber: String(n.doc_number ?? n.id ?? ""),
          vbtyp,
          docType: String(n.doc_type ?? meta.docType),
          table: String(n.table ?? meta.table),
          status: String(n.status ?? "Linked"),
          detail: String(n.detail ?? n.label ?? `${meta.docType} ${String(n.doc_number ?? "")}`),
        });
      });
    } else if (Array.isArray(o.document_flow) && (o.document_flow as unknown[]).length > 0) {
      const seen = new Set<string>();
      const pushNode = (doc: string, vbtyp: string, detail: string) => {
        if (!doc || seen.has(doc)) return;
        seen.add(doc);
        const meta = vbtypMeta(vbtyp);
        vbfaFlow.push({
          seq: vbfaFlow.length + 1,
          docNumber: doc,
          vbtyp,
          docType: meta.docType,
          table: meta.table,
          status: "Linked",
          detail,
        });
      };
      for (const edge of o.document_flow as Array<Record<string, unknown>>) {
        const prevDoc = String(edge.preceding_doc ?? edge.vbelv ?? "");
        const prevType = String(edge.preceding_type ?? edge.vbtyp_v ?? "C");
        const nextDoc = String(edge.subsequent_doc ?? edge.vbeln ?? "");
        const nextType = String(edge.subsequent_type ?? edge.vbtyp_n ?? "J");
        const qtyStr = edge.qty !== undefined ? `Qty ${String(edge.qty)}` : "VBFA hop";
        pushNode(prevDoc, prevType, `Preceding ${prevType}`);
        pushNode(nextDoc, nextType, qtyStr);
      }
    }
    if (vbfaFlow.length === 0) {
      vbfaFlow.push({
        seq: 1,
        docNumber: vbeln,
        vbtyp: auart === "RE" ? "H" : "C",
        docType: auart === "RE" ? "Return Order" : "Sales Order",
        table: "VBAK/VBAP",
        status: creditBlocked && !creditReleased ? "Credit Blocked" : "Open",
        detail: `${lines.length} line(s) · ${fmtCcy(o.active_backlog_total ?? netTotalRaw, ccy)}`,
      });
    }

    let kmatConfig: LiveHanaOrderView["kmatConfig"];
    const kmatLine = rawLines.find(
      (l) =>
        Boolean(l.variant_config) ||
        (l.variant_characteristics &&
          typeof l.variant_characteristics === "object" &&
          Object.keys(l.variant_characteristics as Record<string, unknown>).length > 0),
    );
    if (kmatLine) {
      const vc = (kmatLine.variant_config ?? {}) as Record<string, unknown>;
      const chars: Array<{ name: string; value: string; surcharge?: string }> = [];
      if (Array.isArray(vc.characteristics)) {
        for (const ch of vc.characteristics as Array<Record<string, unknown>>) {
          chars.push({
            name: String(ch.atnam ?? ch.name ?? ""),
            value: String(ch.value ?? ""),
            surcharge: ch.surcharge ? String(ch.surcharge) : undefined,
          });
        }
      } else if (kmatLine.variant_characteristics && typeof kmatLine.variant_characteristics === "object") {
        for (const [k, v] of Object.entries(kmatLine.variant_characteristics as Record<string, unknown>)) {
          chars.push({ name: k, value: String(v ?? "") });
        }
      }
      if (chars.length > 0) {
        kmatConfig = {
          cuobj: String(vc.cuobj ?? kmatLine.cuobj ?? "—"),
          material: String(kmatLine.matnr ?? ""),
          strategy: "MTO / KMAT",
          zzTagNo: String(kmatLine.zz_tag_no ?? "—"),
          characteristics: chars,
        };
      }
    }

    let returnInfo: LiveHanaOrderView["returnInfo"];
    const retDisp = (o.return_disposition && typeof o.return_disposition === "object"
      ? o.return_disposition
      : null) as Record<string, unknown> | null;
    if (retDisp || Boolean(o.is_return)) {
      const dispute = (retDisp?.credit_memo_dispute ?? retDisp?.dispute ?? {}) as Record<string, unknown>;
      returnInfo = {
        originalInvoice: String(o.reference_doc_vgbel ?? retDisp?.reference_doc ?? "—"),
        returnDelivery: String(retDisp?.return_delivery_id ?? "—"),
        bwart: "651",
        stockBucket: "Customer Returns (MARD.RETME)",
        mrpOutboundDemand: parseDecimal(String(o.outbound_mrp_demand_qty ?? "0")),
        creditMemoId: String(dispute.credit_memo_id ?? dispute.vbeln ?? "Pending CR"),
        creditMemoFaksk: String(dispute.billing_block ?? o.billing_block_faksk ?? "—"),
        claimedAmount: fmtCcy(dispute.claimed_amount ?? o.active_backlog_total, ccy),
        netAfterRestock: fmtCcy(dispute.approved_amount ?? o.active_backlog_total, ccy),
        restockCondition: dispute.restock_pct
          ? `ZRSK Restocking (${String(dispute.restock_pct)}%)`
          : "ZRSK Restocking",
        disputeAmount: fmtCcy(dispute.disputed_amount ?? o.disputed_amount ?? 0, ccy),
        pendingVbrk: String(dispute.pending_vbrk ?? "Pending QA"),
      };
    }

    const orderBillingDocs = Array.isArray(o.billing_docs ?? o.vbrk_billing ?? o.invoices)
      ? ((o.billing_docs ?? o.vbrk_billing ?? o.invoices) as Array<Record<string, unknown>>)
      : [];
    const joinedBillingDocs =
      orderBillingDocs.length > 0
        ? orderBillingDocs
        : topBillingDocs.filter((b) => {
            if (String(b.ref_sales_order ?? b.vgbel ?? b.vbeln_ref ?? "") === vbeln) return true;
            const blines = Array.isArray(b.lines) ? (b.lines as Array<Record<string, unknown>>) : [];
            return blines.some((bl) => String(bl.ref_sales_order ?? bl.aubel ?? bl.vgbel ?? "") === vbeln);
          });
    const billingDocs: LiveBillingDoc[] = joinedBillingDocs.map((b, i) => ({
      vbeln: String(b.vbeln ?? b.billing_doc ?? `VBRK-${i + 1}`),
      fkart: String(b.fkart ?? b.billing_type ?? "F2"),
      fkdat: String(b.fkdat ?? b.billing_date ?? ""),
      netwr: fmtCcy(b.netwr ?? b.net_value ?? b.amount, String(b.waerk ?? b.currency ?? ccy)),
      currency: String(b.waerk ?? b.currency ?? ccy),
      status: String(b.status ?? b.rfbsk ?? "Posted"),
    }));

    const orderMilestones = Array.isArray(o.milestone_billing_plans ?? o.billing_plan ?? o.fplt_milestones)
      ? ((o.milestone_billing_plans ?? o.billing_plan ?? o.fplt_milestones) as Array<Record<string, unknown>>)
      : [];
    const orderPlanIds = new Set(
      [o.fplnr, o.billing_plan_no, ...rawLines.map((l) => l.fplnr ?? l.billing_plan_no)]
        .filter(Boolean)
        .map((x) => String(x)),
    );
    const joinedMilestones: Array<Record<string, unknown>> =
      orderMilestones.length > 0
        ? orderMilestones
        : topBillingPlans
            .filter((p) => {
              const pVbeln = String(p.vbeln ?? p.sales_order ?? p.ref_sales_order ?? "");
              const pId = String(p.fplnr ?? p.plan_id ?? "");
              if (pVbeln && pVbeln === vbeln) return true;
              if (pId && orderPlanIds.has(pId)) return true;
              return !pVbeln && orderPlanIds.size === 0 && topBillingPlans.length > 0;
            })
            .flatMap((p) => {
              const planId = String(p.fplnr ?? p.plan_id ?? "FPLA-1");
              if (Array.isArray(p.milestones)) {
                return (p.milestones as Array<Record<string, unknown>>).map((m) => ({
                  fplnr: planId,
                  ...m,
                }));
              }
              return [p];
            });
    const milestonePlans: LiveMilestonePlan[] = joinedMilestones.map((m, i) => ({
      fplnr: String(m.fplnr ?? m.plan_id ?? `FPLA-${i + 1}`),
      fpltr: String(m.fpltr ?? m.item_no ?? `${i + 1}`),
      afdat: String(m.afdat ?? m.billing_date ?? ""),
      description: String(m.tetxt ?? m.description ?? "Milestone"),
      pct: m.fproz !== undefined ? `${String(m.fproz)}%` : m.pct ? `${String(m.pct)}%` : "—",
      amount: fmtCcy(m.fakwr ?? m.amount, String(m.waers ?? m.currency ?? ccy)),
      status: String(m.faksp ? `Blocked (${String(m.faksp)})` : m.fksta ?? m.status ?? "Scheduled"),
    }));

    const overLimitNum = parseDecimal(String(o.credit_over_limit ?? "0"));

    const rawSalesArea = (o.customer_sales_area && typeof o.customer_sales_area === "object"
      ? (o.customer_sales_area as Record<string, unknown>)
      : topSalesAreas.find(
          (sa) =>
            String(sa.kunnr ?? "").replace(/^0+/, "") ===
              String(o.sold_to_kunnr ?? "").replace(/^0+/, "") &&
            (!sa.vkorg || String(sa.vkorg) === vkorg),
        ) ??
        topSalesAreas.find(
          (sa) =>
            String(sa.kunnr ?? "").replace(/^0+/, "") ===
            String(o.sold_to_kunnr ?? "").replace(/^0+/, ""),
        )) as Record<string, unknown> | undefined;

    const customerSalesArea: LiveHanaCustomerSalesArea | undefined = rawSalesArea
      ? {
          kunnr: String(rawSalesArea.kunnr ?? o.sold_to_kunnr ?? ""),
          vkorg: String(rawSalesArea.vkorg ?? vkorg),
          vtweg: String(rawSalesArea.vtweg ?? "10"),
          spart: String(rawSalesArea.spart ?? "00"),
          currency: String(rawSalesArea.currency ?? ccy),
          incoterms: rawSalesArea.incoterms ? String(rawSalesArea.incoterms) : o.incoterms ? String(o.incoterms) : undefined,
          paymentTerms: rawSalesArea.payment_terms ? String(rawSalesArea.payment_terms) : o.payment_terms ? String(o.payment_terms) : undefined,
          priceGroup: rawSalesArea.price_group ? String(rawSalesArea.price_group) : undefined,
          deliveryPriority: rawSalesArea.delivery_priority ? String(rawSalesArea.delivery_priority) : undefined,
          aufsd: rawSalesArea.aufsd ? String(rawSalesArea.aufsd) : undefined,
          lifsd: rawSalesArea.lifsd ? String(rawSalesArea.lifsd) : o.delivery_block_lifsk ? String(o.delivery_block_lifsk) : undefined,
          faksd: rawSalesArea.faksd ? String(rawSalesArea.faksd) : o.billing_block_faksk ? String(o.billing_block_faksk) : undefined,
          partnerFunctions: Array.isArray(rawSalesArea.partner_functions)
            ? (rawSalesArea.partner_functions as Array<Record<string, unknown>>).map((pf) => ({
                parvw: String(pf.parvw ?? ""),
                partnerKunn2: String(pf.partner_kunn2 ?? pf.partner_id ?? ""),
              }))
            : [],
        }
      : undefined;

    return {
      vbeln,
      auart,
      company: companyCode,
      vkorg,
      currency: ccy,
      customerId: String(o.sold_to_kunnr ?? ""),
      customerName: String(o.sold_to_name ?? o.sold_to_kunnr ?? "Customer"),
      knumv: String(o.knumv ?? "—"),
      vgbel: o.reference_doc_vgbel ? String(o.reference_doc_vgbel) : undefined,
      zzEndUseProject: o.zz_end_use_project ? String(o.zz_end_use_project) : undefined,
      cmgst,
      creditBlocked,
      creditReleased,
      creditLimit: o.credit_limit !== undefined ? fmtCcy(o.credit_limit, ccy) : undefined,
      creditExposure: o.credit_exposure !== undefined ? fmtCcy(o.credit_exposure, ccy) : undefined,
      creditOverLimit: overLimitNum > 0 ? fmtCcy(overLimitNum, ccy, true) : undefined,
      lifsk: o.delivery_block_lifsk ? String(o.delivery_block_lifsk) : undefined,
      faksk: o.billing_block_faksk ? String(o.billing_block_faksk) : undefined,
      orderNetTotal: fmtCcy(o.active_backlog_total ?? netTotalRaw, ccy),
      vprsCost: firstLine?.vprsCost,
      marginAmount: firstLine?.marginAmount,
      marginPct: firstLine?.marginPct,
      lines,
      pricingWaterfall: firstLine?.pricingWaterfall ?? [],
      partners,
      vbfaFlow,
      scheduleLines,
      billingDocs,
      milestonePlans,
      kmatConfig,
      customerSalesArea,
      returnInfo,
    };
  });
}

function resolveLineFulfillmentPlant(
  line: Pick<SalesOrderLineRecord, "configuration_json"> | undefined | null,
  orderPlantId: string,
): string {
  const raw = line?.configuration_json?.fulfillment_plant_id;
  return typeof raw === "string" && raw.trim() ? raw.trim() : orderPlantId;
}

function normalizeSalesRoleKey(raw: string): string {
  return raw
    .trim()
    .replace(/([a-z0-9])([A-Z])/g, "$1_$2")
    .toLowerCase()
    .replace(/[^a-z0-9]+/g, "_")
    .replace(/^_+|_+$/g, "");
}

// ============================================================================
// Main View Component
// ============================================================================

export function SalesCpqView() {
  const {
    activeTenant,
    activeTenantObj,
    activeTenantProfile,
    activeRoles,
    hanaMeta,
    isLiveServerConnected,
    liveAuthenticated,
    theme,
    navigate,
    setFocusedProposalId,
    inspect,
    pushToast,
    reportApiError,
    hanaCreditReleasedOrders,
    simulateHanaOrderReleasePreview,
  } = useAppState();
  const caps = useCapabilities();
  const [showSapCodes] = useShowSapCodes();
  const normalizedUserRoles = useMemo(
    () => activeRoles.map(normalizeSalesRoleKey).filter(Boolean),
    [activeRoles],
  );
  const isAuditor =
    !caps.is_admin &&
    ((normalizedUserRoles.length > 0 && normalizedUserRoles.every((r) => r === "auditor")) ||
      (!caps.is_agent && !caps.can_write_draft));
  const isReadOnlySalesUser =
    caps.is_agent ||
    isAuditor ||
    (!caps.can_write_sales &&
      !caps.can_write_draft &&
      !caps.can_manage_credit_and_blocks &&
      !caps.can_post_stock &&
      !caps.is_admin);
  const canRequestRelease =
    !caps.is_agent &&
    !isAuditor &&
    (caps.can_write_sales || caps.can_write_draft || caps.can_manage_credit_and_blocks || caps.is_admin);
  const canLogEscalation =
    !caps.is_agent &&
    !isAuditor &&
    (caps.can_write_sales ||
      caps.can_write_draft ||
      caps.can_manage_credit_and_blocks ||
      caps.can_edit_engineering_master ||
      caps.can_edit_planning_params ||
      caps.can_manage_procurement ||
      caps.can_post_stock ||
      caps.can_release_production ||
      caps.can_manage_quality ||
      caps.can_manage_finance_master ||
      caps.is_admin);
  const canRequestMarginApproval =
    !caps.is_agent && !isAuditor && (caps.can_write_sales || caps.can_write_draft || caps.is_admin);
  const canRequestEtoException =
    !caps.is_agent &&
    !isAuditor &&
    (caps.can_write_sales || caps.can_write_draft || caps.can_configure_quote || caps.is_admin);
  const canEditOrders =
    !caps.is_agent &&
    (caps.can_write_sales || caps.can_manage_finance_master || caps.is_admin);
  const canPostDeposit = !caps.is_agent && (caps.can_post_journal || caps.is_admin);
  const canManageCustomFamilies =
    !caps.is_agent && (caps.can_edit_engineering_master || caps.is_admin);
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
  const shouldDefaultHana =
    profileConfig.showHanaTabs &&
    (isOfflineBkq || (isLiveServerConnected && hanaMeta.active));

  const [subtab, setSubtab] = useState<SalesSubtab>(() => {
    try {
      const hint = sessionStorage.getItem("bomcad.sales.tab");
      if (hint === "orders") return "orders";
      if (hint === "escalations") return "escalations";
      if (hint === "customers" || hint === "customer360") return "customers";
      if (hint === "quotes" || hint === "price-lists") return "quotes";
      if (hint === "configurator") return "configurator";
      if (hint === "atp") return "orders";
    } catch {
      // ignore storage access issues
    }
    return shouldDefaultHana ? "hana-sd" : "orders";
  });

  // --------------------------------------------------------------------------
  // Tab 1: Front-Line Sales Orders state
  // --------------------------------------------------------------------------
  const [previewOrders, setPreviewOrders] = useState<ExtendedSalesOrderRecord[]>(() =>
    buildPreviewSalesOrders(activeCompany),
  );
  const [selectedSoId, setSelectedSoId] = useState<string | null>(null);
  const [orderDrawerOpen, setOrderDrawerOpen] = useState<boolean>(false);
  const pendingFocusOrderRef = useRef<string | null>(null);
  const [ordersSearch, setOrdersSearch] = useState("");
  const [ordersFilter, setOrdersFilter] = useState<OrdersFilter>("all");
  const [ordersPlantFilter, setOrdersPlantFilter] = useState<string>("all");
  const [ordersDeptFilter, setOrdersDeptFilter] = useState<string>("all");
  const [ordersSort, setOrdersSort] = useState<{ col: OrderSortColumn; dir: "asc" | "desc" }>({
    col: "default",
    dir: "asc",
  });
  const [downloadingAckId, setDownloadingAckId] = useState<string | null>(null);

  // Create / Edit Sales Order Modal
  const [soModalOpen, setSoModalOpen] = useState(false);
  const [editingOrderEntry, setEditingOrderEntry] = useState<{
    id: string;
    version: number;
    data: ExtendedSalesOrderRecord;
  } | null>(null);
  const [soPrefill, setSoPrefill] = useState<SalesOrderPrefill | null>(null);

  // Ship Sales Order Drawer
  const [shipOrderTarget, setShipOrderTarget] = useState<ExtendedSalesOrderRecord | null>(null);
  const [shipSloc, setShipSloc] = useState("");
  const [shipDate, setShipDate] = useState(todayIsoDate);
  const [shipLineQtys, setShipLineQtys] = useState<Record<number, string>>({});
  const [shipLineSlocs, setShipLineSlocs] = useState<Record<number, string>>({});
  const [submittingShip, setSubmittingShip] = useState(false);
  const [shipErrorBanner, setShipErrorBanner] = useState<string | null>(null);

  // Manage Blocks & Release Credit Drawer
  const [blocksTarget, setBlocksTarget] = useState<ExtendedSalesOrderRecord | null>(null);
  const [blockDeliveryInput, setBlockDeliveryInput] = useState("");
  const [blockBillingInput, setBlockBillingInput] = useState("");
  const [blockCreditStatus, setBlockCreditStatus] = useState<"" | "ok" | "blocked" | "released">("");
  const [blockDepartment, setBlockDepartment] = useState("Finance");
  const [blockReason, setBlockReason] = useState("");
  const [submittingBlocks, setSubmittingBlocks] = useState(false);

  // Reschedule Order Drawer
  const [rescheduleTarget, setRescheduleTarget] = useState<ExtendedSalesOrderRecord | null>(null);
  const [rescheduleDate, setRescheduleDate] = useState("");
  const [rescheduleReason, setRescheduleReason] = useState("");
  const [submittingReschedule, setSubmittingReschedule] = useState(false);

  // Cancel Order Drawer
  const [cancelTarget, setCancelTarget] = useState<ExtendedSalesOrderRecord | null>(null);
  const [cancelReason, setCancelReason] = useState("");
  const [submittingCancel, setSubmittingCancel] = useState(false);

  // Order Drawer Escalations Hub composer state
  const [escDept, setEscDept] = useState<"finance" | "engineering" | "operations" | "quality" | "sales">("operations");
  const [escPriority, setEscPriority] = useState<"low" | "normal" | "high" | "urgent">("normal");
  const [escSlaHours, setEscSlaHours] = useState("");
  const [escAssigneeUserId, setEscAssigneeUserId] = useState("");
  const [escTitle, setEscTitle] = useState("");
  const [escSummary, setEscSummary] = useState("");
  const [submittingEscalation, setSubmittingEscalation] = useState(false);
  const [patchingEscId, setPatchingEscId] = useState<string | null>(null);
  const [focusEscalationId, setFocusEscalationId] = useState<string | null>(null);
  const [autoOpenEscalationCreate, setAutoOpenEscalationCreate] = useState(false);
  const [initialEscalationDept, setInitialEscalationDept] = useState<string | null>(null);
  const escFormRef = useRef<HTMLFormElement | null>(null);
  const selectSubtab = useCallback((next: SalesSubtab) => {
    setSubtab(next);
    emitNavHints({ "bomcad.sales.tab": next });
  }, []);
  const openNewEscalationInHub = useCallback(
    (dept?: string | null) => {
      setInitialEscalationDept(dept ?? null);
      setAutoOpenEscalationCreate(true);
      setOrderDrawerOpen(false);
      selectSubtab("escalations");
    },
    [selectSubtab],
  );

  // Staged Approval Banner (VKM3 / PricingApproval 202 Accepted), MTO WO Banner & Request Engineering ECO Drawer
  const [stagedApprovalBanner, setStagedApprovalBanner] = useState<{
    orderId: string;
    proposalId: string;
    proposalIds?: string[];
    message: string;
  } | null>(null);
  const [requestingPricingApproval, setRequestingPricingApproval] = useState(false);
  const [releasingMtoLineKey, setReleasingMtoLineKey] = useState<string | null>(null);
  const [releasedMtoWoBanner, setReleasedMtoWoBanner] = useState<{
    orderId: string;
    lineNo: number;
    woId: string;
    sku: string;
    status: string;
  } | null>(null);
  const [ecoRequestTarget, setEcoRequestTarget] = useState<{
    orderId?: string;
    customerId?: string;
    partId: string;
    beforeFileId?: string;
    title: string;
    reason: string;
  } | null>(null);
  const [ecoPartId, setEcoPartId] = useState("");
  const [ecoFromRev, setEcoFromRev] = useState("A");
  const [ecoToRev, setEcoToRev] = useState("B");
  const [ecoTitle, setEcoTitle] = useState("");
  const [ecoReason, setEcoReason] = useState("");
  const [submittingEco, setSubmittingEco] = useState(false);
  const [createdEcoBanner, setCreatedEcoBanner] = useState<{
    ecoId: string;
    title: string;
    context: "order" | "configurator";
  } | null>(null);

  // Multi-plant availability modal, price lists drawer, custom product family drawer, Customer 360, and quote focus
  const [atpModalOpen, setAtpModalOpen] = useState(false);
  const [atpInitial, setAtpInitial] = useState<SalesAtpInitialContext | null>(null);
  const [priceListsOpen, setPriceListsOpen] = useState(false);
  const [customFamilyOpen, setCustomFamilyOpen] = useState(false);
  const [focusCustomerId, setFocusCustomerId] = useState<string | null>(null);
  const [focusedQuoteId, setFocusedQuoteId] = useState<string | null>(null);

  // Order-rescue workarounds and in-place line reconfigure modal state
  const [rescueModal, setRescueModal] = useState<OrderRescueModalState | null>(null);
  const [rescueShipNowQty, setRescueShipNowQty] = useState("1");
  const [rescueBackorderDate, setRescueBackorderDate] = useState(() => addDaysIso(todayIsoDate(), 14));
  const [rescueSplitNewOrder, setRescueSplitNewOrder] = useState(false);
  const [rescueSwapItemId, setRescueSwapItemId] = useState("");
  const [rescueSwapPrice, setRescueSwapPrice] = useState("");
  const [rescueSwapDesc, setRescueSwapDesc] = useState("");
  const [rescuePlantId, setRescuePlantId] = useState("");
  const [rescueReason, setRescueReason] = useState("");
  const [rescueFamilyId, setRescueFamilyId] = useState("");
  const [rescueSelections, setRescueSelections] = useState<Record<string, string | number | boolean>>({});
  const [rescueReconfigQty, setRescueReconfigQty] = useState("");
  const [submittingRescue, setSubmittingRescue] = useState(false);

  // Quote revision lifecycle and revision editor modal state
  const [quoteLifecycleBusyId, setQuoteLifecycleBusyId] = useState<string | null>(null);
  const [quoteRevisionsModalId, setQuoteRevisionsModalId] = useState<string | null>(null);
  const [reviseQuoteTarget, setReviseQuoteTarget] = useState<UnifiedQuoteRow | null>(null);
  const [revTitle, setRevTitle] = useState("");
  const [revValidUntil, setRevValidUntil] = useState("");
  const [revNotes, setRevNotes] = useState("");
  const [revReason, setRevReason] = useState("");
  const [revLines, setRevLines] = useState<StandardQuoteDraftLine[]>([]);
  const [submittingRevision, setSubmittingRevision] = useState(false);

  // --------------------------------------------------------------------------
  // Tab 2: Quotes state (Standard Multi-Line OR CNC Quantity-Break)
  // --------------------------------------------------------------------------
  const [quoteMode, setQuoteMode] = useState<QuoteBuilderMode>(
    activeTenantProfile === "cnc_job_shop" ? "cnc" : "standard",
  );

  // Standard Multi-Line Quote Builder state
  const [stdQuoteNumber, setStdQuoteNumber] = useState("QTE-2026-201");
  const [stdCustomerId, setStdCustomerId] = useState("");
  const [stdCustomerName, setStdCustomerName] = useState("");
  const [stdTitle, setStdTitle] = useState("");
  const [stdValidUntil, setStdValidUntil] = useState(() => addDaysIso(todayIsoDate(), 30));
  const [stdNotes, setStdNotes] = useState("");
  const [stdLines, setStdLines] = useState<StandardQuoteDraftLine[]>([
    {
      key: "sq-1",
      line_no: 10,
      item_id: "",
      description: "",
      qty: "1",
      unit: "ea",
      unit_price: "0.00",
    },
  ]);
  const [stdLinePriceLookups, setStdLinePriceLookups] = useState<
    Record<string, SalesPriceLookupResponse>
  >({});
  const stdPriceLookupSeqRef = useRef<Record<string, number>>({});
  const [savingStdQuote, setSavingStdQuote] = useState(false);

  // CNC quantity-break quoting state.
  const [quoteNumber, setQuoteNumber] = useState("QTE-2026-088");
  const [customerId, setCustomerId] = useState("");
  const [customer, setCustomer] = useState("");
  const [customerStreet, setCustomerStreet] = useState("");
  const [customerCity, setCustomerCity] = useState("");
  const [customerState, setCustomerState] = useState("");
  const [customerPostal, setCustomerPostal] = useState("");
  const [customerCountry, setCustomerCountry] = useState("");
  const [partId, setPartId] = useState("PRT-MNT-401");
  const [partDescription, setPartDescription] = useState("CNC Machined Housing Bracket");
  const [revision, setRevision] = useState("C");
  const [materialSpec, setMaterialSpec] = useState("6061-T6 Aluminum");
  const [finishSpec, setFinishSpec] = useState("Type III Hard Anodize (MIL-A-8625)");
  const [qtyBreaksInput, setQtyBreaksInput] = useState("10, 25, 50, 100");
  const [setupCost, setSetupCost] = useState(420);
  const [camNreFlat, setCamNreFlat] = useState(150);
  const [materialPerPc, setMaterialPerPc] = useState(24.5);
  const [cycleMinutesPerPc, setCycleMinutesPerPc] = useState(24);
  const [machineRatePerHr, setMachineRatePerHr] = useState(105);
  const [outsideMinLot, setOutsideMinLot] = useState(125);
  const [outsidePerPc, setOutsidePerPc] = useState(4.5);
  const [scrapPct, setScrapPct] = useState(5);
  const [marginPct, setMarginPct] = useState(32);
  const [leadDaysBase, setLeadDaysBase] = useState(7);

  const [liveMatrixTiers, setLiveMatrixTiers] = useState<QuoteTier[] | null>(null);
  const [evaluatingMatrix, setEvaluatingMatrix] = useState(false);
  const [savingQuote, setSavingQuote] = useState(false);

  // Award Quote Drawer
  const [awardQuoteTarget, setAwardQuoteTarget] = useState<{
    id: string;
    title: string;
    source: "sales_quote" | "books_estimate";
    mode: "standard_lines" | "mutually_exclusive_qty_breaks";
    customerId: string;
    status: string;
    validUntil?: string;
    convertedSoId?: string;
    lines: UnifiedQuoteRow["lines"];
    options: Array<{ qty: string; unitPrice: string; totalPrice: string }>;
  } | null>(null);
  const [awardSelectedQty, setAwardSelectedQty] = useState("50");
  const [awardCustomerPo, setAwardCustomerPo] = useState("");
  const [awardCreateWo, setAwardCreateWo] = useState(true);
  const [awardDepositPct, setAwardDepositPct] = useState("0");
  const [submittingAward, setSubmittingAward] = useState(false);

  // --------------------------------------------------------------------------
  // Tab 3: 3D Variant Configurator state
  // --------------------------------------------------------------------------
  const [selectedFamilyId, setSelectedFamilyId] = useState<string>("");
  const [configSelections, setConfigSelections] = useState<Record<string, string | number | boolean>>({});
  const [configQty, setConfigQty] = useState<number>(1);
  const [configCustomerId, setConfigCustomerId] = useState<string>("");
  const [configuringVariant, setConfiguringVariant] = useState(false);
  const [configResult, setConfigResult] = useState<ConfigureVariantResponse | null>(null);
  const [selectedConfigSolid, setSelectedConfigSolid] = useState<string | null>(null);
  const [savingConfigQuote, setSavingConfigQuote] = useState(false);
  const [savedConfigQuote, setSavedConfigQuote] = useState<{ quoteId: string; sku: string } | null>(null);
  const autoConfiguredFamilyRef = useRef<string | null>(null);
  const subtabRef = useRef<SalesSubtab>(subtab);
  const configuratorReqSeqRef = useRef<number>(0);
  const isMountedRef = useRef<boolean>(true);
  subtabRef.current = subtab;

  useEffect(() => {
    isMountedRef.current = true;
    return () => {
      isMountedRef.current = false;
      configuratorReqSeqRef.current += 1;
    };
  }, []);

  useEffect(() => {
    subtabRef.current = subtab;
    if (subtab !== "configurator") {
      configuratorReqSeqRef.current += 1;
      setConfiguringVariant(false);
    }
  }, [subtab]);

  // --------------------------------------------------------------------------
  // SAP SD sandbox tab state
  // --------------------------------------------------------------------------
  const [selectedOrderId, setSelectedOrderId] = useState<string>(BKQ_SALES_ORDERS[0].vbeln);
  const [selectedHanaLinePosnr, setSelectedHanaLinePosnr] = useState<string>(
    BKQ_SALES_ORDERS[0].lines[0]?.posnr ?? "000010",
  );
  const [selectedVbfaDoc, setSelectedVbfaDoc] = useState<string | null>(null);
  const [releasingId, setReleasingId] = useState<string | null>(null);

  // Reactively consume ⌘K navigation hints on mount AND while already on ops.sales
  useNavHintListener(() => {
    const hintTab = consumeNavHint("bomcad.sales.tab");
    const focusOrder = consumeNavHint("bomcad.sales.focusOrderId");
    const focusCust = consumeNavHint("bomcad.sales.focusCustomerId");
    const focusQuote = consumeNavHint("bomcad.sales.focusQuoteId");

    if (hintTab) {
      if (hintTab === "orders") setSubtab("orders");
      else if (hintTab === "escalations") setSubtab("escalations");
      else if (hintTab === "customers" || hintTab === "customer360") setSubtab("customers");
      else if (hintTab === "quotes") setSubtab("quotes");
      else if (hintTab === "price-lists") {
        setPriceListsOpen(true);
      } else if (hintTab === "configurator") {
        setSubtab("configurator");
      } else if (hintTab === "atp") {
        setAtpInitial(null);
        setAtpModalOpen(true);
      }
    }
    if (focusOrder) {
      pendingFocusOrderRef.current = focusOrder;
      setSelectedSoId(focusOrder);
      setOrderDrawerOpen(true);
      setSubtab("orders");
    }
    if (focusCust) {
      setFocusCustomerId(focusCust);
      setSubtab("customers");
    }
    if (focusQuote) {
      setFocusedQuoteId(focusQuote);
      setSubtab("quotes");
    }
  });

  // Reset tenant-scoped defaults ONLY when switching workspace / profile after mount
  const tenantKeyRef = useRef(
    `${activeTenant}|${activeCompany}|${activeTenantProfile}|${String(isLiveServerConnected)}|${String(hanaMeta.active)}|${String(profileConfig.showHanaTabs)}`,
  );
  useEffect(() => {
    const nextKey = `${activeTenant}|${activeCompany}|${activeTenantProfile}|${String(isLiveServerConnected)}|${String(hanaMeta.active)}|${String(profileConfig.showHanaTabs)}`;
    if (tenantKeyRef.current === nextKey) return;
    tenantKeyRef.current = nextKey;
    const wantHana =
      profileConfig.showHanaTabs &&
      ((!isLiveServerConnected && isHanaSandboxTenant(activeTenant)) ||
        (isLiveServerConnected && hanaMeta.active));
    setSubtab(wantHana ? "hana-sd" : "orders");
    setQuoteMode(activeTenantProfile === "cnc_job_shop" ? "cnc" : "standard");
    setLiveMatrixTiers(null);
    pendingFocusOrderRef.current = null;
    setSelectedSoId(null);
    setOrderDrawerOpen(false);
    setOrdersPlantFilter("all");
    setOrdersDeptFilter("all");
    setOrdersSort({ col: "default", dir: "asc" });
    setFocusedQuoteId(null);
    setStdLinePriceLookups({});
    autoConfiguredFamilyRef.current = null;
    setConfigResult(null);
    setStagedApprovalBanner(null);
    setReleasedMtoWoBanner(null);
    setCreatedEcoBanner(null);
    setPreviewOrders(buildPreviewSalesOrders(activeCompany));
    setQtyBreaksInput(isLiveServerConnected ? "1, 10, 50, 250" : "10, 25, 50, 100");
  }, [activeTenant, activeCompany, activeTenantProfile, isLiveServerConnected, hanaMeta.active, profileConfig.showHanaTabs]);

  useEffect(() => {
    if (subtab === "hana-sd" && !profileConfig.showHanaTabs) {
      setSubtab("orders");
    }
  }, [subtab, profileConfig.showHanaTabs]);

  // Escape key closes the slide-over Order Detail Drawer when no nested modal is on top
  useEffect(() => {
    if (!orderDrawerOpen) return;
    const onKeyDown = (e: KeyboardEvent) => {
      if (
        e.key === "Escape" &&
        !soModalOpen &&
        !blocksTarget &&
        !rescheduleTarget &&
        !cancelTarget &&
        !shipOrderTarget &&
        !atpModalOpen &&
        !priceListsOpen &&
        !customFamilyOpen &&
        !ecoRequestTarget &&
        !awardQuoteTarget &&
        !rescueModal &&
        !quoteRevisionsModalId &&
        !reviseQuoteTarget
      ) {
        setOrderDrawerOpen(false);
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [
    orderDrawerOpen,
    soModalOpen,
    blocksTarget,
    rescheduleTarget,
    cancelTarget,
    shipOrderTarget,
    atpModalOpen,
    priceListsOpen,
    customFamilyOpen,
    ecoRequestTarget,
    awardQuoteTarget,
    rescueModal,
    quoteRevisionsModalId,
    reviseQuoteTarget,
  ]);

  // --------------------------------------------------------------------------
  // Live TanStack Queries
  // --------------------------------------------------------------------------
  const salesOrdersQuery = useQuery({
    queryKey: ["master-sales-orders", activeTenant],
    queryFn: () =>
      bomcadApi.listMaster<ExtendedSalesOrderRecord>(activeTenant, "sales-orders", {
        company: activeCompany,
        limit: 250,
      }),
    enabled: liveAuthenticated,
    retry: false,
  });

  const openWorkOrdersQuery = useQuery({
    queryKey: ["master-work-orders", activeTenant],
    queryFn: () =>
      bomcadApi.listMaster<Record<string, unknown>>(activeTenant, "work-orders", {
        company: activeCompany,
        limit: 250,
      }),
    enabled: liveAuthenticated,
    retry: false,
  });

  const stockLedgerQuery = useQuery({
    queryKey: ["ledger-stock", activeTenant, activeCompany],
    queryFn: () => bomcadApi.getStockLedger(activeTenant, { company: activeCompany }),
    enabled: liveAuthenticated,
    retry: false,
  });

  const unrestrictedAvailByPlantPart = useMemo(() => {
    const map = new Map<string, number>();
    const raw = stockLedgerQuery.data;
    if (!raw || !Array.isArray(raw.positions)) return map;
    for (const pos of raw.positions as Array<Record<string, unknown>>) {
      const pid = String(pos.part_id ?? "").trim();
      const plant = String(pos.plant ?? pos.plant_id ?? "").trim();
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
      const av =
        pos.available !== undefined ? parseDecimal(String(pos.available)) : Math.max(0, oh - res);
      if (plant) {
        const k = `${plant}::${pid}`;
        map.set(k, (map.get(k) ?? 0) + Math.max(0, av));
      }
      const anyKey = `*::${pid}`;
      map.set(anyKey, (map.get(anyKey) ?? 0) + Math.max(0, av));
    }
    return map;
  }, [stockLedgerQuery.data]);

  const plantWarehouseIndex = useMemo(() => {
    const byPlant = new Map<string, Map<string, number>>();
    const byPlantPart = new Map<string, Map<string, number>>();
    const allSlocs = new Map<string, number>();
    const raw = stockLedgerQuery.data;
    if (raw && Array.isArray(raw.positions)) {
      for (const pos of raw.positions as Array<Record<string, unknown>>) {
        const plant = String(pos.plant ?? pos.plant_id ?? "").trim();
        const sloc = String(pos.storage_location ?? pos.sloc ?? "").trim();
        const pid = String(pos.part_id ?? "").trim();
        if (!sloc) continue;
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
        const av =
          pos.available !== undefined
            ? Math.max(0, parseDecimal(String(pos.available)))
            : Math.max(0, oh - res);
        allSlocs.set(sloc, (allSlocs.get(sloc) ?? 0) + av);
        if (plant) {
          let plantMap = byPlant.get(plant);
          if (!plantMap) {
            plantMap = new Map<string, number>();
            byPlant.set(plant, plantMap);
          }
          plantMap.set(sloc, (plantMap.get(sloc) ?? 0) + av);
          if (pid) {
            const pk = `${plant}::${pid}`;
            let ppMap = byPlantPart.get(pk);
            if (!ppMap) {
              ppMap = new Map<string, number>();
              byPlantPart.set(pk, ppMap);
            }
            ppMap.set(sloc, (ppMap.get(sloc) ?? 0) + av);
          }
        }
      }
    }
    const sortSlocs = (m: Map<string, number> | undefined): string[] =>
      m
        ? Array.from(m.entries())
            .sort((a, b) => b[1] - a[1] || a[0].localeCompare(b[0]))
            .map(([s]) => s)
        : [];
    const warehousesByPlant = new Map<string, string[]>();
    for (const [plant, m] of byPlant.entries()) {
      warehousesByPlant.set(plant, sortSlocs(m));
    }
    const warehousesByPlantPart = new Map<string, string[]>();
    for (const [key, m] of byPlantPart.entries()) {
      warehousesByPlantPart.set(key, sortSlocs(m));
    }
    return {
      warehousesByPlant,
      warehousesByPlantPart,
      allWarehouses: sortSlocs(allSlocs),
    };
  }, [stockLedgerQuery.data]);

  const defaultWarehouseForLine = useCallback(
    (plantId: string, itemId?: string): string => {
      if (plantId && itemId) {
        const partSlocs = plantWarehouseIndex.warehousesByPlantPart.get(`${plantId}::${itemId}`);
        if (partSlocs && partSlocs.length > 0) return partSlocs[0];
      }
      if (plantId) {
        const plantSlocs = plantWarehouseIndex.warehousesByPlant.get(plantId);
        if (plantSlocs && plantSlocs.length > 0) return plantSlocs[0];
      }
      return plantWarehouseIndex.allWarehouses[0] || "MAIN";
    },
    [plantWarehouseIndex],
  );

  useEffect(() => {
    if (!shipOrderTarget) return;
    setShipLineSlocs((prev) => {
      let changed = false;
      const next = { ...prev };
      for (const l of shipOrderTarget.lines ?? []) {
        const linePlant = resolveLineFulfillmentPlant(l, shipOrderTarget.plant_id);
        const preferred = defaultWarehouseForLine(linePlant, l.item_id);
        const current = (next[l.line_no] ?? "").trim();
        if (!current || (current === "MAIN" && preferred !== "MAIN")) {
          next[l.line_no] = preferred;
          changed = true;
        }
      }
      return changed ? next : prev;
    });
    const headerPreferred = defaultWarehouseForLine(
      shipOrderTarget.plant_id,
      shipOrderTarget.lines?.[0]?.item_id,
    );
    setShipSloc((prev) => (!prev.trim() || (prev === "MAIN" && headerPreferred !== "MAIN") ? headerPreferred : prev));
  }, [shipOrderTarget, defaultWarehouseForLine]);

  const scheduledWoSupplyForLine = (
    itemId: string,
    plantId: string | undefined,
    dueByIso: string | undefined,
  ): { qty: number; orders: Array<{ id: string; qty: number; dueDate: string }> } => {
    const items = openWorkOrdersQuery.data?.items ?? [];
    const orders: Array<{ id: string; qty: number; dueDate: string }> = [];
    let total = 0;
    for (const entry of items) {
      const data = (entry.data ?? {}) as Record<string, unknown>;
      const woItem = String(data.item_id ?? data.part_id ?? "");
      if (woItem !== itemId) continue;
      const status = String(data.status ?? "").toLowerCase();
      if (status === "completed" || status === "closed" || status === "cancelled" || status === "canceled") {
        continue;
      }
      const woPlant = String(data.plant_id ?? data.plant ?? "");
      if (plantId && woPlant && woPlant !== plantId) continue;
      const dueDate = String(data.due_date ?? data.scheduled_end ?? "");
      if (dueByIso && dueDate && dueDate > dueByIso) continue;
      const ordered = parseDecimal(String(data.qty_ordered ?? data.quantity ?? "0"));
      const completed = parseDecimal(String(data.qty_completed ?? "0"));
      const rem = Math.max(0, ordered - completed);
      if (rem > 0) {
        total += rem;
        orders.push({ id: String(data.id ?? entry.id), qty: rem, dueDate });
      }
    }
    orders.sort((a, b) => a.dueDate.localeCompare(b.dueDate));
    return { qty: total, orders };
  };

  const readinessSummaryQuery = useQuery({
    queryKey: ["sales-orders-readiness", activeTenant, activeCompany],
    queryFn: () => bomcadApi.getSalesOrdersReadinessSummary(activeTenant, activeCompany),
    enabled: liveAuthenticated,
    retry: false,
  });

  const openEscalationsBadgeQuery = useQuery({
    queryKey: ["hub-escalations-summary", activeTenant, activeCompany],
    queryFn: async () => {
      const res = await bomcadApi.listHubEscalations(activeTenant, {
        company: activeCompany,
      });
      return res;
    },
    enabled: liveAuthenticated,
    retry: false,
  });

  const orderHubEscalationsQuery = useQuery({
    queryKey: ["hub-escalations-order", activeTenant, activeCompany, selectedSoId],
    queryFn: async () => {
      const res = await bomcadApi.listHubEscalations(activeTenant, {
        company: activeCompany,
        entity_id: selectedSoId!,
      });
      return res;
    },
    enabled: liveAuthenticated && orderDrawerOpen && Boolean(selectedSoId),
    retry: false,
  });

  const tenantMembersQuery = useQuery({
    queryKey: ["tenant-members-sales", activeTenant],
    queryFn: async () => {
      try {
        return await bomcadApi.listTenantMembers(activeTenant);
      } catch {
        return { tenant: activeTenant, members: [] };
      }
    },
    enabled: liveAuthenticated && orderDrawerOpen,
    retry: false,
  });

  const customersQuery = useQuery({
    queryKey: ["master-customers-cpq", activeTenant],
    queryFn: () =>
      bomcadApi.listMaster<ExtendedCustomerRecord>(activeTenant, "customers", {
        company: activeCompany,
        limit: 250,
      }),
    enabled: liveAuthenticated,
    retry: false,
  });

  const itemsQuery = useQuery({
    queryKey: ["master-items-sales", activeTenant],
    queryFn: () =>
      bomcadApi.listMaster<ItemRecord>(activeTenant, "items", {
        company: activeCompany,
        limit: 250,
      }),
    enabled: liveAuthenticated,
    retry: false,
  });

  const plantsQuery = useQuery({
    queryKey: ["master-plants-sales", activeTenant],
    queryFn: () =>
      bomcadApi.listMaster<PlantRecord>(activeTenant, "plants", {
        company: activeCompany,
        limit: 100,
      }),
    enabled: liveAuthenticated,
    retry: false,
  });

  const quotesQuery = useQuery({
    queryKey: ["sales-quotes", activeTenant],
    queryFn: () => bomcadApi.listSalesQuotes(activeTenant, { company: activeCompany }),
    enabled: liveAuthenticated && (subtab === "quotes" || subtab === "orders"),
    retry: false,
  });

  const booksEstimatesQuery = useQuery({
    queryKey: ["books-estimates", activeTenant],
    queryFn: async () => {
      try {
        return await bomcadApi.booksOp<unknown>(activeTenant, "books.estimates.list", {});
      } catch {
        return { estimates: [] };
      }
    },
    enabled: liveAuthenticated && subtab === "quotes",
    retry: false,
  });

  const configuratorFamiliesQuery = useQuery({
    queryKey: ["configurator-families", activeTenant],
    queryFn: () => bomcadApi.getConfiguratorFamilies(activeTenant, activeCompany),
    enabled:
      liveAuthenticated &&
      (subtab === "configurator" || rescueModal?.mode === "reconfigure" || orderDrawerOpen),
    retry: false,
  });

  const quoteRevisionsQuery = useQuery({
    queryKey: ["quote-revisions", activeTenant, quoteRevisionsModalId],
    queryFn: async () =>
      (await bomcadApi.listQuoteRevisions(activeTenant, quoteRevisionsModalId!)) as unknown as {
        base_quote_id?: string;
        latest_revision_id?: string | null;
        active_revision_id?: string | null;
        revisions: QuoteRevisionEntry[];
      },
    enabled: liveAuthenticated && Boolean(quoteRevisionsModalId),
    retry: false,
  });

  const hanaSalesQuery = useQuery({
    queryKey: ["hana-sales-orders", activeTenant],
    queryFn: () => bomcadApi.getHanaSalesOrders(activeTenant),
    enabled: liveAuthenticated && subtab === "hana-sd",
    retry: false,
  });

  useQueryErrorToast(
    "Sales orders",
    salesOrdersQuery.error,
    liveAuthenticated && subtab === "orders",
  );
  useQueryErrorToast(
    "HANA sales orders",
    hanaSalesQuery.error,
    liveAuthenticated && subtab === "hana-sd",
  );
  useQueryErrorToast(
    "3D configurator families",
    configuratorFamiliesQuery.error,
    liveAuthenticated && subtab === "configurator",
  );

  // Derived master data
  const liveCustomers = useMemo(() => customersQuery.data?.items ?? [], [customersQuery.data]);
  const liveItems = useMemo(() => itemsQuery.data?.items ?? [], [itemsQuery.data]);
  const livePlants = useMemo(() => plantsQuery.data?.items ?? [], [plantsQuery.data]);

  const customerMap = useMemo(() => {
    const map = new Map<string, ExtendedCustomerRecord>();
    for (const c of liveCustomers) {
      map.set(c.id, c.data);
      if (c.data.code) map.set(c.data.code, c.data);
    }
    return map;
  }, [liveCustomers]);

  const resolveCustomerName = (cid: string, order?: ExtendedSalesOrderRecord | null): string => {
    const found = customerMap.get(cid);
    if (found?.name) return found.name;
    if (order?.partners?.sold_to) return order.partners.sold_to;
    return cid || "Customer";
  };

  // Sales orders entries from the server when connected, or preview orders when offline
  const salesOrderEntries = useMemo(() => {
    if (!isLiveServerConnected) {
      return previewOrders.map((ord, i) => ({
        id: ord.id,
        version: i + 1,
        archived: false,
        data: ord,
      }));
    }
    return (salesOrdersQuery.data?.items ?? []).filter((e) => !e.archived);
  }, [isLiveServerConnected, previewOrders, salesOrdersQuery.data]);

  // Auto-select first open order (or preserve pending ⌘K focusOrderId until live orders resolve)
  useEffect(() => {
    if (salesOrderEntries.length === 0) {
      if (!salesOrdersQuery.isLoading && !pendingFocusOrderRef.current) {
        setSelectedSoId(null);
      }
      return;
    }
    if (pendingFocusOrderRef.current) {
      const targetId = pendingFocusOrderRef.current;
      pendingFocusOrderRef.current = null;
      const match = salesOrderEntries.find((e) => e.id === targetId);
      if (match) {
        setSelectedSoId(match.id);
        return;
      }
    }
    if (!selectedSoId || !salesOrderEntries.some((e) => e.id === selectedSoId)) {
      const firstOpen = salesOrderEntries.find((e) => !isOrderClosedStatus(e.data.status));
      setSelectedSoId((firstOpen ?? salesOrderEntries[0]).id);
    }
  }, [salesOrderEntries, selectedSoId, salesOrdersQuery.isLoading]);

  const selectedSoEntry = useMemo(
    () => salesOrderEntries.find((e) => e.id === selectedSoId) ?? null,
    [salesOrderEntries, selectedSoId],
  );

  // Live Sales Order Diagnostics query
  const diagnosticsQuery = useQuery({
    queryKey: ["sales-order-diagnostics", activeTenant, selectedSoId],
    queryFn: () =>
      bomcadApi.getSalesOrderDiagnostics(activeTenant, selectedSoId!, activeCompany),
    enabled: liveAuthenticated && subtab === "orders" && Boolean(selectedSoId && selectedSoEntry),
    retry: false,
  });

  const activeDiagnostics = useMemo<SalesOrderDiagnosticsResponse | null>(() => {
    if (!selectedSoEntry) return null;
    if (isLiveServerConnected) {
      return diagnosticsQuery.data ?? null;
    }
    return synthesizePreviewDiagnostics(
      selectedSoEntry.data,
      resolveCustomerName(selectedSoEntry.data.customer_id, selectedSoEntry.data),
    );
  }, [selectedSoEntry, isLiveServerConnected, diagnosticsQuery.data, customerMap]);

  // Effective selected order (prefer freshest order object from diagnostics when available)
  const activeSelectedOrder = useMemo<ExtendedSalesOrderRecord | null>(() => {
    if (!selectedSoEntry) return null;
    if (activeDiagnostics?.order && activeDiagnostics.order.id === selectedSoEntry.id) {
      return {
        ...selectedSoEntry.data,
        ...(activeDiagnostics.order as ExtendedSalesOrderRecord),
      };
    }
    return selectedSoEntry.data;
  }, [selectedSoEntry, activeDiagnostics]);

  // Order KPIs backed directly by readiness-summary when live
  const readinessByOrder = readinessSummaryQuery.data?.by_order ?? {};
  const allHubEscalations = useMemo<OrderHubEscalation[]>(() => {
    const raw = openEscalationsBadgeQuery.data;
    const list = raw && Array.isArray((raw as Record<string, unknown>).escalations)
      ? ((raw as Record<string, unknown>).escalations as OrderHubEscalation[])
      : [];
    return list;
  }, [openEscalationsBadgeQuery.data]);
  const openEscalationsCount = useMemo(
    () => allHubEscalations.filter((t) => t.status !== "resolved" && t.status !== "closed").length,
    [allHubEscalations],
  );
  const overdueEscalationsCount = useMemo(() => {
    const raw = openEscalationsBadgeQuery.data as Record<string, unknown> | undefined;
    if (typeof raw?.overdue_count === "number") return raw.overdue_count;
    return allHubEscalations.filter(
      (t) => t.status !== "resolved" && t.status !== "closed" && Boolean(t.is_overdue),
    ).length;
  }, [openEscalationsBadgeQuery.data, allHubEscalations]);
  const openHubEscCountByOrder = useMemo(() => {
    const counts = new Map<string, number>();
    for (const t of allHubEscalations) {
      if (t.status === "resolved" || t.status === "closed") continue;
      if (t.entity_id) {
        counts.set(t.entity_id, (counts.get(t.entity_id) ?? 0) + 1);
      }
    }
    return counts;
  }, [allHubEscalations]);
  const activeOrderHubEscalations = useMemo<OrderHubEscalation[]>(() => {
    if (!activeSelectedOrder) return [];
    const byId = new Map<string, OrderHubEscalation>();
    const rawOrderRes = orderHubEscalationsQuery.data;
    const orderList =
      rawOrderRes && Array.isArray((rawOrderRes as Record<string, unknown>).escalations)
        ? ((rawOrderRes as Record<string, unknown>).escalations as OrderHubEscalation[])
        : [];
    for (const t of orderList) {
      if (t.entity_id === activeSelectedOrder.id) byId.set(t.id, t);
    }
    for (const t of allHubEscalations) {
      if (t.entity_id === activeSelectedOrder.id && !byId.has(t.id)) {
        byId.set(t.id, t);
      }
    }
    return Array.from(byId.values());
  }, [activeSelectedOrder, orderHubEscalationsQuery.data, allHubEscalations]);

  const orderKpis = useMemo(() => {
    const primaryCurrency = salesOrderEntries[0]?.data?.currency || "USD";
    if (isLiveServerConnected && readinessSummaryQuery.data) {
      const rs = readinessSummaryQuery.data;
      return {
        openCount: rs.open_orders,
        readyCount: rs.ready_to_ship,
        blockedCount: rs.needs_attention,
        openValue: parseDecimal(rs.open_order_value),
        primaryCurrency,
      };
    }

    let openCount = 0;
    let readyCount = 0;
    let blockedCount = 0;
    let openValue = 0;

    for (const entry of salesOrderEntries) {
      const ord = entry.data;
      if (isOrderClosedStatus(ord.status)) continue;
      openCount += 1;
      openValue += computeOpenOrderValue(ord);
      const cust = customerMap.get(ord.customer_id);
      const blocked = orderHasHeaderBlock(ord, cust);
      if (blocked) blockedCount += 1;
      else readyCount += 1;
    }
    return { openCount, readyCount, blockedCount, openValue, primaryCurrency };
  }, [salesOrderEntries, customerMap, isLiveServerConnected, readinessSummaryQuery.data]);

  // Classify order lifecycle state consistently across table rows, chips, and sorting
  const classifyOrderRow = (entry: { id: string; data: ExtendedSalesOrderRecord }) => {
    const ord = entry.data;
    const cust = customerMap.get(ord.customer_id);
    const closed = isOrderClosedStatus(ord.status);
    const rowReadiness = readinessByOrder[ord.id];
    let netShortLines = 0;
    let totalNetShortQty = 0;
    if (!closed && stockLedgerQuery.data && Array.isArray(ord.lines)) {
      for (const line of ord.lines) {
        const orderedQty = parseDecimal(line.qty_ordered);
        const shippedQty = parseDecimal(line.qty_shipped ?? "0");
        const openQty = Math.max(0, orderedQty - shippedQty);
        if (openQty <= 0) continue;
        const linePlant = resolveLineFulfillmentPlant(line, ord.plant_id);
        const availAtPlant =
          unrestrictedAvailByPlantPart.get(`${linePlant}::${line.item_id}`) ??
          unrestrictedAvailByPlantPart.get(`*::${line.item_id}`) ??
          0;
        const woQty = scheduledWoSupplyForLine(
          line.item_id,
          linePlant,
          line.requested_date || ord.requested_date || undefined,
        ).qty;
        const netShort = Math.max(0, openQty - availAtPlant - woQty);
        if (netShort > 0) {
          netShortLines += 1;
          totalNetShortQty += netShort;
        }
      }
    }
    const errorCount = rowReadiness
      ? rowReadiness.error_count
      : (!closed && orderHasHeaderBlock(ord, cust) ? 1 : 0) + netShortLines;
    const warningCount = rowReadiness ? rowReadiness.warning_count : 0;
    const blocked = !closed && (rowReadiness ? !rowReadiness.can_ship || errorCount > 0 : errorCount > 0);
    const statusLower = (ord.status ?? "confirmed").toLowerCase();
    const hasOpenEscalation =
      (openHubEscCountByOrder.get(ord.id) ?? 0) > 0 ||
      (ord.notes ?? []).some(
        (n) => !n.resolved && (n.kind === "escalation" || n.kind === "workaround"),
      );
    const dateInvalid = Boolean(ord.order_date && ord.requested_date && ord.requested_date < ord.order_date);
    const backendBlockerDepts = Array.isArray(rowReadiness?.blocker_departments)
      ? rowReadiness.blocker_departments
      : null;
    const topBlockerDept = backendBlockerDepts
      ? rowReadiness?.top_blocker_department?.trim() || backendBlockerDepts[0]?.trim() || null
      : rowReadiness?.top_blocker_department?.trim() ||
        (ord.credit_status?.toLowerCase() === "blocked" ||
        cust?.credit_hold ||
        ord.billing_block?.trim() ||
        cust?.billing_block?.trim()
          ? "Finance"
          : ord.delivery_block?.toLowerCase().includes("eng")
            ? "Engineering"
            : ord.delivery_block?.trim() || cust?.delivery_block?.trim()
              ? "Operations"
              : dateInvalid
                ? "Sales"
                : null);
    const blockerDepts = new Set<string>();
    if (backendBlockerDepts) {
      for (const d of backendBlockerDepts) {
        const normalized = d.trim().toLowerCase();
        if (normalized) blockerDepts.add(normalized);
      }
      if (topBlockerDept) {
        blockerDepts.add(topBlockerDept.toLowerCase());
      }
    } else {
      if (topBlockerDept) {
        blockerDepts.add(topBlockerDept.toLowerCase());
      }
      if (!closed) {
        if (netShortLines > 0) blockerDepts.add("operations");
        if (
          ord.credit_status?.toLowerCase() === "blocked" ||
          cust?.credit_hold ||
          ord.billing_block?.trim() ||
          cust?.billing_block?.trim()
        ) {
          blockerDepts.add("finance");
        }
        if (ord.delivery_block?.toLowerCase().includes("eng")) {
          blockerDepts.add("engineering");
        } else if (ord.delivery_block?.trim() || cust?.delivery_block?.trim()) {
          blockerDepts.add("operations");
        }
        if (dateInvalid) blockerDepts.add("sales");
      }
    }
    const needsReview =
      !closed &&
      !blocked &&
      (warningCount > 0 ||
        statusLower === "draft" ||
        statusLower === "partially_shipped" ||
        hasOpenEscalation ||
        dateInvalid);
    const ready = !closed && !blocked && (rowReadiness ? rowReadiness.can_ship : true);
    const sortBucket = blocked ? 0 : needsReview ? 1 : ready ? 2 : !closed ? 3 : 4;
    return {
      closed,
      rowReadiness,
      errorCount,
      warningCount,
      blocked,
      needsReview,
      ready,
      statusLower,
      dateInvalid,
      topBlockerDept,
      blockerDepts,
      sortBucket,
      totalNetShortQty,
    };
  };

  // Exact counts for calm filter chips (scoped to active plant and department filters)
  const orderFilterCounts = useMemo(() => {
    let all = 0;
    let blocked = 0;
    let needsReview = 0;
    let ready = 0;
    let closed = 0;
    const deptNeedle = ordersDeptFilter.toLowerCase();
    for (const entry of salesOrderEntries) {
      if (ordersPlantFilter !== "all" && entry.data.plant_id !== ordersPlantFilter) continue;
      const cls = classifyOrderRow(entry);
      if (ordersDeptFilter !== "all") {
        const matchesBlockerDept = cls.blockerDepts.has(deptNeedle);
        const matchesHub = allHubEscalations.some(
          (t) =>
            t.entity_id === entry.data.id &&
            t.status !== "resolved" &&
            t.status !== "closed" &&
            t.department.toLowerCase() === deptNeedle,
        );
        if (!matchesBlockerDept && !matchesHub) continue;
      }
      all += 1;
      if (cls.closed) closed += 1;
      else if (cls.blocked) blocked += 1;
      else if (cls.needsReview) needsReview += 1;
      else if (cls.ready) ready += 1;
    }
    return { all, blocked, needsReview, ready, closed };
  }, [
    salesOrderEntries,
    ordersPlantFilter,
    ordersDeptFilter,
    customerMap,
    readinessByOrder,
    openHubEscCountByOrder,
    allHubEscalations,
    stockLedgerQuery.data,
    openWorkOrdersQuery.data,
    unrestrictedAvailByPlantPart,
  ]);

  const toggleOrdersSort = (col: OrderSortColumn) => {
    setOrdersSort((prev) => {
      if (prev.col !== col) {
        return { col, dir: col === "total" ? "desc" : "asc" };
      }
      if (prev.dir === "asc") return { col, dir: "desc" };
      return { col: "default", dir: "asc" };
    });
  };

  // Filtered and sorted sales orders
  const filteredOrderEntries = useMemo(() => {
    const q = ordersSearch.trim().toLowerCase();
    const deptNeedle = ordersDeptFilter.toLowerCase();
    const matched = salesOrderEntries.filter((entry) => {
      const ord = entry.data;
      if (ordersPlantFilter !== "all" && ord.plant_id !== ordersPlantFilter) return false;
      const custName = resolveCustomerName(ord.customer_id, ord).toLowerCase();
      const cls = classifyOrderRow(entry);

      if (ordersDeptFilter !== "all") {
        const matchesBlockerDept = cls.blockerDepts.has(deptNeedle);
        const matchesHub = allHubEscalations.some(
          (t) =>
            t.entity_id === ord.id &&
            t.status !== "resolved" &&
            t.status !== "closed" &&
            t.department.toLowerCase() === deptNeedle,
        );
        if (!matchesBlockerDept && !matchesHub) return false;
      }

      if (ordersFilter === "open" && cls.closed) return false;
      if (ordersFilter === "blocked" && !cls.blocked) return false;
      if (ordersFilter === "needs_review" && !cls.needsReview) return false;
      if (ordersFilter === "ready" && (cls.closed || cls.blocked || !cls.ready)) return false;
      if (ordersFilter === "closed" && !cls.closed) return false;

      if (!q) return true;
      return (
        ord.id.toLowerCase().includes(q) ||
        ord.customer_id.toLowerCase().includes(q) ||
        custName.includes(q) ||
        (ord.customer_po ?? "").toLowerCase().includes(q) ||
        (ord.plant_id ?? "").toLowerCase().includes(q) ||
        (cls.topBlockerDept ?? "").toLowerCase().includes(q) ||
        Array.from(cls.blockerDepts).some((d) => d.includes(q)) ||
        (cls.rowReadiness?.top_blocker_title ?? "").toLowerCase().includes(q) ||
        (ord.lines ?? []).some(
          (l) =>
            l.item_id.toLowerCase().includes(q) ||
            l.description.toLowerCase().includes(q),
        )
      );
    });

    const mult = ordersSort.dir === "asc" ? 1 : -1;
    return [...matched].sort((a, b) => {
      if (ordersSort.col === "order") {
        return mult * a.data.id.localeCompare(b.data.id, undefined, { numeric: true });
      }
      if (ordersSort.col === "customer") {
        const ca = resolveCustomerName(a.data.customer_id, a.data);
        const cb = resolveCustomerName(b.data.customer_id, b.data);
        return mult * ca.localeCompare(cb) || a.data.id.localeCompare(b.data.id);
      }
      if (ordersSort.col === "po") {
        return mult * (a.data.customer_po ?? "").localeCompare(b.data.customer_po ?? "") || a.data.id.localeCompare(b.data.id);
      }
      if (ordersSort.col === "plant") {
        return mult * (a.data.plant_id ?? "").localeCompare(b.data.plant_id ?? "") || a.data.id.localeCompare(b.data.id);
      }
      if (ordersSort.col === "ship_date") {
        const da = a.data.requested_date || "9999-99-99";
        const db = b.data.requested_date || "9999-99-99";
        return mult * da.localeCompare(db) || a.data.id.localeCompare(b.data.id);
      }
      if (ordersSort.col === "total") {
        const diff = computeOrderTotal(a.data) - computeOrderTotal(b.data);
        if (diff !== 0) return mult * diff;
        return a.data.id.localeCompare(b.data.id);
      }
      if (ordersSort.col === "status") {
        const ca = classifyOrderRow(a);
        const cb = classifyOrderRow(b);
        if (ca.sortBucket !== cb.sortBucket) return mult * (ca.sortBucket - cb.sortBucket);
        if (ca.errorCount !== cb.errorCount) return mult * (cb.errorCount - ca.errorCount);
        return a.data.id.localeCompare(b.data.id);
      }

      const ca = classifyOrderRow(a);
      const cb = classifyOrderRow(b);
      if (ca.sortBucket !== cb.sortBucket) return ca.sortBucket - cb.sortBucket;
      const da = a.data.requested_date || "9999-99-99";
      const db = b.data.requested_date || "9999-99-99";
      if (da !== db) return da.localeCompare(db);
      return a.data.id.localeCompare(b.data.id);
    });
  }, [
    salesOrderEntries,
    ordersSearch,
    ordersFilter,
    ordersPlantFilter,
    ordersDeptFilter,
    ordersSort,
    customerMap,
    readinessByOrder,
    openHubEscCountByOrder,
    allHubEscalations,
    stockLedgerQuery.data,
    openWorkOrdersQuery.data,
    unrestrictedAvailByPlantPart,
  ]);

  // Open slide-over Order & Blocker Drawer
  const openOrderDrawer = (order: ExtendedSalesOrderRecord) => {
    setSelectedSoId(order.id);
    setOrderDrawerOpen(true);
  };

  // Download Sales Order Acknowledgement PDF
  const handleDownloadOrderAckPdf = async (order: ExtendedSalesOrderRecord) => {
    if (!isLiveServerConnected) {
      pushToast({
        tone: "info",
        title: `Order Acknowledgement PDF (${order.id})`,
        detail: "Connect to your workspace to download Sales Order Acknowledgement PDFs.",
      });
      return;
    }
    setDownloadingAckId(order.id);
    try {
      const res = await bomcadApi.downloadSalesOrderAckPdf(activeTenant, order.id);
      triggerBlobDownload(res.blob, res.filename || `${order.id}-acknowledgement.pdf`);
      pushToast({
        tone: "ok",
        title: `Downloaded Order Acknowledgement (${res.filename || `${order.id}.pdf`})`,
      });
    } catch (err) {
      reportApiError(`Download order acknowledgement PDF for ${order.id}`, err);
    } finally {
      setDownloadingAckId(null);
    }
  };

  // Inspect selected sales order in the global properties inspector
  const inspectSalesOrder = (
    order: ExtendedSalesOrderRecord,
    diag?: SalesOrderDiagnosticsResponse | null,
  ) => {
    const custName = resolveCustomerName(order.customer_id, order);
    const cust = customerMap.get(order.customer_id);
    const total = computeOrderTotal(order);
    const statusInfo = humanOrderStatus(order.status);
    const blockers = diag?.blockers ?? [];
    const errorBlockers = blockers.filter((b) => b.severity === "error");
    const hasCreditBlocker =
      (order.credit_status ?? "").toLowerCase() === "blocked" ||
      Boolean(cust?.credit_hold && (order.credit_status ?? "").toLowerCase() !== "released") ||
      blockers.some((b) =>
        ["CREDIT_BLOCKED", "CUSTOMER_CREDIT_HOLD", "CREDIT_LIMIT_EXCEEDED"].includes(
          b.code.toUpperCase(),
        ),
      );
    const effectiveDeliveryBlock =
      order.delivery_block?.trim() ||
      cust?.delivery_block?.trim() ||
      blockers.find((b) =>
        ["ORDER_DELIVERY_BLOCK", "CUSTOMER_DELIVERY_BLOCK"].includes(b.code.toUpperCase()),
      )?.title ||
      null;
    const effectiveBillingBlock =
      order.billing_block?.trim() ||
      cust?.billing_block?.trim() ||
      blockers.find((b) =>
        ["ORDER_BILLING_BLOCK", "CUSTOMER_BILLING_BLOCK"].includes(b.code.toUpperCase()),
      )?.title ||
      null;

    inspect({
      id: order.id,
      kind: "Sales Order",
      area: "operations",
      title: `${custName} — ${formatMoney(total, order.currency)}`,
      subtitle: order.customer_po ? `Customer PO ${order.customer_po}` : undefined,
      status:
        errorBlockers.length > 0
          ? { label: `${errorBlockers.length} Blocker${errorBlockers.length === 1 ? "" : "s"}`, tone: "red" }
          : { label: statusInfo.label, tone: statusInfo.tone },
      deepLink: `bomcad://${activeTenant}/operations/sales/orders/${order.id}`,
      sections: [
        ...(blockers.length > 0
          ? [
              {
                title: `Open Issues (${blockers.length})`,
                items: blockers.map((b) => ({
                  label: `${b.department} · ${b.title}`,
                  value: b.detail,
                  tone: (b.severity === "error" ? "red" : "amber") as StatusTone,
                })),
              },
            ]
          : []),
        {
          title: "Order Summary",
          items: [
            { label: "Customer", value: custName },
            { label: "Order Date", value: formatShortDate(order.order_date), mono: true },
            {
              label: "Requested Ship",
              value: order.requested_date ? formatShortDate(order.requested_date) : "Not set",
              mono: true,
            },
            { label: "Plant", value: order.plant_id, mono: true },
            { label: "Line Items", value: `${(order.lines ?? []).length}`, mono: true },
            { label: "Order Total", value: formatMoney(total, order.currency), mono: true },
            { label: "Payment Terms", value: `Net ${order.payment_terms_days ?? 30} days` },
          ],
        },
        {
          title: "Holds & Readiness",
          items: [
            {
              label: "Credit Status",
              value: hasCreditBlocker
                ? "On Credit Hold"
                : order.credit_status === "released"
                  ? "Finance Released"
                  : "Good standing",
              tone: hasCreditBlocker
                ? "red"
                : order.credit_status === "released"
                  ? "green"
                  : "teal",
            },
            {
              label: "Delivery Block",
              value: effectiveDeliveryBlock ?? "None",
              tone: effectiveDeliveryBlock ? "orange" : errorBlockers.length > 0 ? "neutral" : "green",
            },
            {
              label: "Billing Block",
              value: effectiveBillingBlock ?? "None",
              tone: effectiveBillingBlock ? "amber" : errorBlockers.length > 0 ? "neutral" : "green",
            },
            {
              label: "Notes & Escalations",
              value: `${(order.notes ?? []).length} recorded`,
              mono: true,
            },
          ],
        },
        {
          title: "Addresses",
          items: [
            {
              label: "Ship-To",
              value: formatPostalAddress(order.ship_to) || "Not set",
            },
            {
              label: "Bill-To",
              value: formatPostalAddress(order.bill_to) || "Not set",
            },
          ],
        },
      ],
    });
  };

  const inspectSalesOrderLine = (
    order: ExtendedSalesOrderRecord,
    line: ExtendedSalesOrderRecord["lines"][number],
    avail?: SalesOrderLineAvailability,
  ) => {
    const ext = parseDecimal(line.qty_ordered) * parseDecimal(line.unit_price);
    const statusLabel =
      avail?.status === "available"
        ? "In Stock"
        : avail?.status === "partial"
          ? "Partial Stock"
          : avail?.status === "short"
            ? "Short Stock"
            : "Scheduled";
    const tone: StatusTone =
      avail?.status === "available"
        ? "green"
        : avail?.status === "partial"
          ? "amber"
          : avail?.status === "short"
            ? "red"
            : "teal";

    inspect({
      id: `${order.id}#${line.line_no}`,
      kind: "Sales Order Line",
      area: "operations",
      title: `${line.item_id} — ${line.description}`,
      status: { label: statusLabel, tone },
      deepLink: `bomcad://${activeTenant}/operations/sales/orders/${order.id}/${line.line_no}`,
      sections: [
        {
          title: "Line Pricing & Quantities",
          items: [
            { label: "Part", value: line.item_id, mono: true },
            {
              label: "Fulfillment Plant",
              value: resolveLineFulfillmentPlant(line, order.plant_id),
              mono: true,
            },
            { label: "Ordered", value: `${line.qty_ordered} ${line.unit.toUpperCase()}`, mono: true },
            { label: "Shipped", value: `${line.qty_shipped ?? "0"} ${line.unit.toUpperCase()}`, mono: true },
            { label: "Unit Price", value: formatMoney(line.unit_price, order.currency), mono: true },
            { label: "Line Total", value: formatMoney(ext, order.currency), mono: true },
          ],
        },
        ...(avail
          ? [
              {
                title: "Plant Stock Availability",
                items: [
                  { label: "On Hand", value: `${avail.on_hand} ${avail.unit.toUpperCase()}`, mono: true },
                  { label: "Available to Ship", value: `${avail.available} ${avail.unit.toUpperCase()}`, mono: true },
                  {
                    label: "Shortfall",
                    value: `${avail.shortfall} ${avail.unit.toUpperCase()}`,
                    mono: true,
                    tone: parseDecimal(avail.shortfall) > 0 ? ("red" as const) : ("green" as const),
                  },
                ],
              },
            ]
          : []),
      ],
    });
  };

  // --------------------------------------------------------------------------
  // Tab 1 Order Action Handlers
  // --------------------------------------------------------------------------
  const openShipDrawerFor = (so: ExtendedSalesOrderRecord) => {
    setShipOrderTarget(so);
    setShipErrorBanner(null);
    setShipDate(todayIsoDate());
    const initQtys: Record<number, string> = {};
    const initSlocs: Record<number, string> = {};
    for (const l of so.lines ?? []) {
      const rem = Math.max(0, parseDecimal(l.qty_ordered) - parseDecimal(l.qty_shipped ?? "0"));
      initQtys[l.line_no] = String(rem);
      const linePlant = resolveLineFulfillmentPlant(l, so.plant_id);
      initSlocs[l.line_no] = defaultWarehouseForLine(linePlant, l.item_id);
    }
    setShipLineQtys(initQtys);
    setShipLineSlocs(initSlocs);
    const firstLine = so.lines?.[0];
    setShipSloc(
      (firstLine ? initSlocs[firstLine.line_no] : "") ||
        defaultWarehouseForLine(so.plant_id, firstLine?.item_id),
    );
  };

  const handleShipSalesOrder = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!shipOrderTarget) return;
    setShipErrorBanner(null);

    const linesToShip = (shipOrderTarget.lines ?? [])
      .map((l) => {
        const linePlant = resolveLineFulfillmentPlant(l, shipOrderTarget.plant_id);
        const lineSloc =
          (shipLineSlocs[l.line_no] ?? "").trim() ||
          defaultWarehouseForLine(linePlant, l.item_id) ||
          shipSloc.trim() ||
          "MAIN";
        return {
          line_no: l.line_no,
          quantity_shipped: (shipLineQtys[l.line_no] ?? "0").trim(),
          storage_location: lineSloc,
        };
      })
      .filter((l) => parseDecimal(l.quantity_shipped) > 0);

    if (linesToShip.length === 0) {
      setShipErrorBanner("Enter a shipment quantity greater than zero on at least one line.");
      return;
    }

    if (!isLiveServerConnected) {
      const diag = synthesizePreviewDiagnostics(
        shipOrderTarget,
        resolveCustomerName(shipOrderTarget.customer_id, shipOrderTarget),
      );
      if (!diag.can_ship) {
        const msg = diag.blockers[0]?.detail ?? "Clear active holds on this order before shipping.";
        setShipErrorBanner(msg);
        pushToast({ tone: "error", title: `Cannot ship ${shipOrderTarget.id}`, detail: msg });
        return;
      }
      setPreviewOrders((prev) =>
        prev.map((o) => {
          if (o.id !== shipOrderTarget.id) return o;
          const nextLines = o.lines.map((l) => {
            const shippedNow = linesToShip.find((s) => s.line_no === l.line_no);
            const totalShipped =
              parseDecimal(l.qty_shipped ?? "0") + parseDecimal(shippedNow?.quantity_shipped ?? "0");
            return { ...l, qty_shipped: String(totalShipped) };
          });
          const allDone = nextLines.every(
            (l) => parseDecimal(l.qty_shipped ?? "0") >= parseDecimal(l.qty_ordered),
          );
          return { ...o, lines: nextLines, status: allDone ? "shipped" : "partially_shipped" };
        }),
      );
      pushToast({
        tone: "ok",
        title: `Shipped order ${shipOrderTarget.id}`,
        detail: `${linesToShip.length} line(s) shipped in preview.`,
      });
      setShipOrderTarget(null);
      return;
    }

    setSubmittingShip(true);
    try {
      const defaultHeaderSloc =
        shipSloc.trim() ||
        linesToShip[0]?.storage_location ||
        defaultWarehouseForLine(shipOrderTarget.plant_id) ||
        "MAIN";
      await bomcadApi.shipSalesOrder(activeTenant, shipOrderTarget.id, {
        posting_date: shipDate || todayIsoDate(),
        storage_location: defaultHeaderSloc,
        lines: linesToShip,
      });
      await Promise.all([
        queryClient.invalidateQueries({ queryKey: ["master-sales-orders", activeTenant] }),
        queryClient.invalidateQueries({ queryKey: ["sales-order-diagnostics", activeTenant] }),
        queryClient.invalidateQueries({ queryKey: ["sales-orders-readiness", activeTenant] }),
        queryClient.invalidateQueries({ queryKey: ["sales-escalations", activeTenant] }),
        queryClient.invalidateQueries({ queryKey: ["ledger-stock", activeTenant] }),
        queryClient.invalidateQueries({ queryKey: ["overview", activeTenant] }),
      ]);
      pushToast({
        tone: "ok",
        title: `Shipped order ${shipOrderTarget.id}`,
        detail: `${linesToShip.length} line(s) delivered and inventory updated.`,
      });
      setShipOrderTarget(null);
    } catch (err) {
      const formatted = formatApiError(err);
      setShipErrorBanner(formatted.message);
      reportApiError(`Ship order ${shipOrderTarget.id}`, err);
    } finally {
      setSubmittingShip(false);
    }
  };

  const openBlocksDrawerFor = (so: ExtendedSalesOrderRecord) => {
    setBlocksTarget(so);
    setBlockDeliveryInput(so.delivery_block ?? "");
    setBlockBillingInput(so.billing_block ?? "");
    const cs = (so.credit_status ?? "").toLowerCase();
    setBlockCreditStatus(
      cs === "ok" || cs === "blocked" || cs === "released" ? cs : "",
    );
    const diagForSo = activeDiagnostics?.order?.id === so.id ? activeDiagnostics : null;
    const holdScope = classifyOrderHoldReleaseScope(
      so,
      customerMap.get(so.customer_id),
      (diagForSo?.blockers ?? []) as ExtendedSalesOrderBlocker[],
    );
    setBlockDepartment(holdScope === "engineering" ? "Engineering" : "Finance");
    setBlockReason("");
  };

  const submitBlocksUpdate = async (requestApproval: boolean) => {
    if (!blocksTarget) return;

    const currentCreditLower = (blocksTarget.credit_status ?? "").trim().toLowerCase();
    const isCreditAlreadyReleased = currentCreditLower === "released";
    const hasLiveDeliveryBlock = Boolean(blocksTarget.delivery_block?.trim());
    const hasLiveBillingBlock = Boolean(blocksTarget.billing_block?.trim());
    const cust = customerMap.get(blocksTarget.customer_id);
    const matchingDiag =
      activeDiagnostics?.order?.id === blocksTarget.id ? activeDiagnostics : null;
    const hasActiveCreditIssue =
      currentCreditLower === "blocked" ||
      Boolean(cust?.credit_hold && !isCreditAlreadyReleased) ||
      (matchingDiag?.blockers ?? []).some((b) =>
        ["CREDIT_BLOCKED", "CUSTOMER_CREDIT_HOLD", "CREDIT_LIMIT_EXCEEDED"].includes(
          b.code.toUpperCase(),
        ),
      );
    const hasCustomerDeliveryBlock =
      Boolean(cust?.delivery_block?.trim()) ||
      (matchingDiag?.blockers ?? []).some(
        (b) => b.code.toUpperCase() === "CUSTOMER_DELIVERY_BLOCK",
      );
    const hasCustomerBillingBlock =
      Boolean(cust?.billing_block?.trim()) ||
      (matchingDiag?.blockers ?? []).some(
        (b) => b.code.toUpperCase() === "CUSTOMER_BILLING_BLOCK",
      );
    const hasAccountOnlyBlock =
      (hasCustomerDeliveryBlock || hasCustomerBillingBlock) &&
      !hasActiveCreditIssue &&
      !hasLiveDeliveryBlock &&
      !hasLiveBillingBlock;
    const isFinanceApprover = caps.can_manage_finance_master || caps.is_admin;

    if (requestApproval && hasAccountOnlyBlock) {
      const custName = resolveCustomerName(blocksTarget.customer_id, blocksTarget);
      const blockLabels = [
        hasCustomerDeliveryBlock ? "delivery block" : "",
        hasCustomerBillingBlock ? "billing block" : "",
      ]
        .filter(Boolean)
        .join(" and ");
      const customerDeliveryIsEngineering =
        hasCustomerDeliveryBlock &&
        isCustomerDeliveryEngineeringHold(
          cust,
          (matchingDiag?.blockers ?? []) as ExtendedSalesOrderBlocker[],
        );
      const targetDept =
        !hasCustomerBillingBlock && customerDeliveryIsEngineering ? "engineering" : "finance";
      if (!isLiveServerConnected) {
        pushToast({
          tone: "info",
          title: `Account-level ${blockLabels} on ${custName}`,
          detail: "Resolve customer-level holds in Customer 360 or log an account escalation.",
        });
        setBlocksTarget(null);
        return;
      }
      setSubmittingBlocks(true);
      try {
        const res = await bomcadApi.createHubEscalation(activeTenant, {
          company: activeCompany,
          department: targetDept,
          title: `Release account ${blockLabels} for ${custName}`,
          summary: [
            `Order ${blocksTarget.id} is blocked by a customer account ${blockLabels} (${blocksTarget.customer_id}).`,
            blockReason.trim() ? `Notes: ${blockReason.trim()}` : "",
          ]
            .filter(Boolean)
            .join(" "),
          priority: "high",
          pre_order: false,
          entity_kind: "customer",
          entity_id: blocksTarget.customer_id,
          customer_id: blocksTarget.customer_id,
          customer_name: custName,
        });
        const ticketId = String(
          res.id ?? (res.escalation as Record<string, unknown> | undefined)?.id ?? "",
        );
        await Promise.all([
          queryClient.invalidateQueries({ queryKey: ["hub-escalations-summary", activeTenant] }),
          queryClient.invalidateQueries({ queryKey: ["hub-escalations", activeTenant] }),
          queryClient.invalidateQueries({
            queryKey: ["hub-escalations-order", activeTenant, activeCompany, blocksTarget.id],
          }),
        ]);
        pushToast({
          tone: "ok",
          title: ticketId
            ? `Account Hold Escalation ${ticketId} Logged`
            : `Account hold escalation logged for ${custName}`,
          detail: `Routed to ${formatHubDepartmentLabel(targetDept)} for customer account ${blockLabels} review in Customer 360.`,
        });
        setBlocksTarget(null);
      } catch (err) {
        reportApiError(`Escalate account hold on ${blocksTarget.id}`, err);
      } finally {
        setSubmittingBlocks(false);
      }
      return;
    }

    let nextDeliveryBlock: string | null = blockDeliveryInput.trim()
      ? blockDeliveryInput.trim()
      : null;
    let nextBillingBlock: string | null = blockBillingInput.trim()
      ? blockBillingInput.trim()
      : null;
    let nextCreditStatus: "ok" | "blocked" | "released" | null = blockCreditStatus
      ? blockCreditStatus
      : null;

    if (requestApproval) {
      const wantsClearDelivery = hasLiveDeliveryBlock && nextDeliveryBlock === null;
      const wantsClearBilling = hasLiveBillingBlock && nextBillingBlock === null;
      const wantsGrantCreditRelease =
        nextCreditStatus === "released" && !isCreditAlreadyReleased;
      const wantsClearBlockedCredit =
        currentCreditLower === "blocked" &&
        (nextCreditStatus === "ok" || nextCreditStatus === "released" || nextCreditStatus === null);
      const alreadyClearingSomething =
        wantsClearDelivery || wantsClearBilling || wantsGrantCreditRelease || wantsClearBlockedCredit;

      if (!caps.can_manage_credit_and_blocks || !alreadyClearingSomething) {
        nextDeliveryBlock = null;
        nextBillingBlock = null;
        if (
          !isCreditAlreadyReleased &&
          (hasActiveCreditIssue ||
            (!hasLiveDeliveryBlock &&
              !hasLiveBillingBlock &&
              !hasCustomerDeliveryBlock &&
              !hasCustomerBillingBlock))
        ) {
          nextCreditStatus = "released";
        }
      }
    }

    const payload = {
      company: activeCompany,
      delivery_block: nextDeliveryBlock,
      billing_block: nextBillingBlock,
      credit_status: nextCreditStatus,
      department: blockDepartment,
      reason: blockReason.trim() || undefined,
      request_approval: requestApproval,
    };

    if (!isLiveServerConnected) {
      if (requestApproval) {
        const fakeProp = `PROP-${Date.now().toString().slice(-4)}`;
        const targetQueueLabel = blockDepartment === "Engineering" ? "Engineering" : "Finance";
        const previewMsg = isFinanceApprover
          ? "Approval request staged in preview."
          : `Submitted to ${targetQueueLabel} in Pending Review.`;
        setStagedApprovalBanner({
          orderId: blocksTarget.id,
          proposalId: fakeProp,
          message: previewMsg,
        });
        pushToast({
          tone: "info",
          title: `Staged Approval Request ${fakeProp}`,
          detail: isFinanceApprover
            ? "Routed to Pending Review for Finance / Engineering sign-off."
            : `Submitted to ${targetQueueLabel} in Pending Review.`,
        });
        setBlocksTarget(null);
        return;
      }
      setPreviewOrders((prev) =>
        prev.map((o) => {
          if (o.id !== blocksTarget.id) return o;
          const note: SalesOrderNoteRecord = {
            id: `NOTE-${Date.now()}`,
            created_at: new Date().toISOString(),
            author: "Sales Manager",
            department: blockDepartment,
            kind: "note",
            body: `Updated holds${blockReason.trim() ? ` — ${blockReason.trim()}` : ""}`,
            resolved: false,
          };
          return {
            ...o,
            delivery_block: payload.delivery_block,
            billing_block: payload.billing_block,
            credit_status: payload.credit_status,
            notes: [...(o.notes ?? []), note],
          };
        }),
      );
      pushToast({ tone: "ok", title: `Updated holds on ${blocksTarget.id}` });
      setBlocksTarget(null);
      return;
    }

    setSubmittingBlocks(true);
    try {
      const res = await bomcadApi.updateSalesOrderBlocks(activeTenant, blocksTarget.id, payload);
      await Promise.all([
        queryClient.invalidateQueries({ queryKey: ["master-sales-orders", activeTenant] }),
        queryClient.invalidateQueries({
          queryKey: ["sales-order-diagnostics", activeTenant, blocksTarget.id],
        }),
        queryClient.invalidateQueries({ queryKey: ["sales-orders-readiness", activeTenant] }),
        queryClient.invalidateQueries({ queryKey: ["sales-escalations", activeTenant] }),
        queryClient.invalidateQueries({ queryKey: ["hub-escalations-summary", activeTenant] }),
        queryClient.invalidateQueries({ queryKey: ["proposals", activeTenant] }),
      ]);
      const resObj = (res ?? {}) as unknown as Record<string, unknown>;
      const isStaged = Boolean(resObj.staged_for_approval ?? resObj.approval_required);
      const rawProposalIds = Array.isArray(resObj.proposal_ids)
        ? (resObj.proposal_ids as unknown[]).map((v) => String(v ?? "").trim()).filter(Boolean)
        : Array.isArray(resObj.proposalIds)
          ? (resObj.proposalIds as unknown[]).map((v) => String(v ?? "").trim()).filter(Boolean)
          : [];
      const singleProposalId = String(
        resObj.proposal_id ??
          resObj.staged_proposal_id ??
          (resObj.proposal as Record<string, unknown> | undefined)?.id ??
          "",
      ).trim();
      const allProposalIds = Array.from(
        new Set([...rawProposalIds, ...(singleProposalId ? [singleProposalId] : [])]),
      );
      const proposalId = allProposalIds[0] ?? "";
      if (isStaged && allProposalIds.length > 0) {
        const rawMsg = String(resObj.message ?? "").trim();
        const isEngineeringOnly = rawMsg.toLowerCase().includes("engineering");
        const nonFinanceMsg = isEngineeringOnly
          ? "Submitted to Engineering in Pending Review."
          : "Submitted to Finance in Pending Review.";
        const msg = isFinanceApprover
          ? rawMsg || "Release request routed to Operations → Pending Review for sign-off."
          : nonFinanceMsg;
        setStagedApprovalBanner({
          orderId: blocksTarget.id,
          proposalId,
          proposalIds: allProposalIds,
          message: msg,
        });
        pushToast({
          tone: "info",
          title:
            allProposalIds.length > 1
              ? `${allProposalIds.length} Approval Requests Staged (${allProposalIds.join(", ")})`
              : `Approval Request ${proposalId} Staged`,
          detail: isFinanceApprover
            ? `${msg} Open Pending Review to approve and execute.`
            : nonFinanceMsg,
        });
        setBlocksTarget(null);
      } else if (isStaged) {
        const rawMsg = String(resObj.message ?? "").trim();
        const isEngineeringOnly = rawMsg.toLowerCase().includes("engineering");
        const nonFinanceMsg = isEngineeringOnly
          ? "Submitted to Engineering in Pending Review."
          : "Submitted to Finance in Pending Review.";
        const msg = isFinanceApprover
          ? rawMsg || "Release request routed to Operations → Pending Review for sign-off."
          : nonFinanceMsg;
        setStagedApprovalBanner({
          orderId: blocksTarget.id,
          proposalId: "",
          message: msg,
        });
        pushToast({
          tone: "info",
          title: `Approval Requested for ${blocksTarget.id}`,
          detail: msg,
        });
        setBlocksTarget(null);
      } else if (requestApproval) {
        pushToast({
          tone: "warn",
          title: `No approval request staged for ${blocksTarget.id}`,
          detail:
            "Order holds are already released or cleared. Escalate to Finance in Escalations Hub for customer-level credit limit adjustments.",
        });
      } else {
        setStagedApprovalBanner(null);
        pushToast({
          tone: "ok",
          title: `Updated holds on ${blocksTarget.id}`,
          detail: "Shipment readiness checks have been refreshed.",
        });
        setBlocksTarget(null);
      }
    } catch (err) {
      reportApiError(`Update holds on ${blocksTarget.id}`, err);
    } finally {
      setSubmittingBlocks(false);
    }
  };

  const handleSaveBlocks = async (e: React.FormEvent) => {
    e.preventDefault();
    await submitBlocksUpdate(!caps.can_manage_credit_and_blocks);
  };

  const openRescheduleDrawerFor = (so: ExtendedSalesOrderRecord) => {
    setRescheduleTarget(so);
    setRescheduleDate(so.requested_date ?? addDaysIso(todayIsoDate(), 14));
    setRescheduleReason("");
  };

  const handleRescheduleOrder = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!rescheduleTarget || !rescheduleDate) return;

    if (!isLiveServerConnected) {
      setPreviewOrders((prev) =>
        prev.map((o) =>
          o.id === rescheduleTarget.id
            ? {
                ...o,
                requested_date: rescheduleDate,
                lines: o.lines.map((l) => ({ ...l, requested_date: rescheduleDate })),
              }
            : o,
        ),
      );
      pushToast({
        tone: "ok",
        title: `Rescheduled ${rescheduleTarget.id} to ${rescheduleDate}`,
      });
      setRescheduleTarget(null);
      return;
    }

    setSubmittingReschedule(true);
    try {
      await bomcadApi.rescheduleSalesOrder(activeTenant, rescheduleTarget.id, {
        requested_date: rescheduleDate,
        reason: rescheduleReason.trim() || undefined,
      });
      await Promise.all([
        queryClient.invalidateQueries({ queryKey: ["master-sales-orders", activeTenant] }),
        queryClient.invalidateQueries({
          queryKey: ["sales-order-diagnostics", activeTenant, rescheduleTarget.id],
        }),
        queryClient.invalidateQueries({ queryKey: ["sales-orders-readiness", activeTenant] }),
      ]);
      pushToast({
        tone: "ok",
        title: `Rescheduled ${rescheduleTarget.id}`,
        detail: `New requested ship date: ${rescheduleDate}.`,
      });
      setRescheduleTarget(null);
    } catch (err) {
      reportApiError(`Reschedule order ${rescheduleTarget.id}`, err);
    } finally {
      setSubmittingReschedule(false);
    }
  };

  const handleCancelOrder = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!cancelTarget) return;
    if (isOrderClosedStatus(cancelTarget.status) || isOrderPartiallyShipped(cancelTarget)) {
      pushToast({
        tone: "warn",
        title: `Cannot cancel order ${cancelTarget.id}`,
        detail: isOrderPartiallyShipped(cancelTarget)
          ? PARTIALLY_SHIPPED_CANCEL_TOOLTIP
          : "Order is already closed.",
      });
      setCancelTarget(null);
      return;
    }

    if (!isLiveServerConnected) {
      setPreviewOrders((prev) =>
        prev.map((o) => (o.id === cancelTarget.id ? { ...o, status: "cancelled" } : o)),
      );
      pushToast({ tone: "warn", title: `Cancelled order ${cancelTarget.id}` });
      setCancelTarget(null);
      return;
    }

    setSubmittingCancel(true);
    try {
      await bomcadApi.cancelSalesOrder(activeTenant, cancelTarget.id, {
        reason: cancelReason.trim() || undefined,
      });
      await Promise.all([
        queryClient.invalidateQueries({ queryKey: ["master-sales-orders", activeTenant] }),
        queryClient.invalidateQueries({
          queryKey: ["sales-order-diagnostics", activeTenant, cancelTarget.id],
        }),
        queryClient.invalidateQueries({ queryKey: ["sales-orders-readiness", activeTenant] }),
        queryClient.invalidateQueries({ queryKey: ["sales-escalations", activeTenant] }),
        queryClient.invalidateQueries({ queryKey: ["overview", activeTenant] }),
      ]);
      pushToast({
        tone: "warn",
        title: `Cancelled order ${cancelTarget.id}`,
        detail: cancelReason.trim() || "Order marked as cancelled.",
      });
      setCancelTarget(null);
    } catch (err) {
      reportApiError(`Cancel order ${cancelTarget.id}`, err);
    } finally {
      setSubmittingCancel(false);
    }
  };

  const handleCreateOrderEscalation = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!activeSelectedOrder || !escTitle.trim()) return;

    if (!isLiveServerConnected) {
      pushToast({
        tone: "info",
        title: "Connect to your workspace to log escalations",
      });
      return;
    }

    setSubmittingEscalation(true);
    try {
      const parsedSla = escSlaHours.trim() ? Number.parseInt(escSlaHours.trim(), 10) : undefined;
      const res = await bomcadApi.createHubEscalation(activeTenant, {
        company: activeCompany,
        department: escDept,
        title: escTitle.trim(),
        summary: escSummary.trim(),
        priority: escPriority,
        sla_hours: parsedSla && parsedSla > 0 ? parsedSla : undefined,
        pre_order: false,
        entity_kind: "sales_order",
        entity_id: activeSelectedOrder.id,
        customer_id: activeSelectedOrder.customer_id,
        customer_name: resolveCustomerName(activeSelectedOrder.customer_id, activeSelectedOrder),
        assignee_user_id: escAssigneeUserId || undefined,
      });
      const createdId = String(
        res.id ?? (res.escalation as Record<string, unknown> | undefined)?.id ?? "",
      );
      await Promise.all([
        queryClient.invalidateQueries({ queryKey: ["hub-escalations-summary", activeTenant] }),
        queryClient.invalidateQueries({ queryKey: ["hub-escalations", activeTenant] }),
        queryClient.invalidateQueries({
          queryKey: ["hub-escalations-order", activeTenant, activeCompany, activeSelectedOrder.id],
        }),
      ]);
      setEscTitle("");
      setEscSummary("");
      setEscSlaHours("");
      setEscAssigneeUserId("");
      pushToast({
        tone: "ok",
        title: createdId
          ? `Created Escalation ${createdId}`
          : `Escalation created for ${activeSelectedOrder.id}`,
        detail: `Routed to ${formatHubDepartmentLabel(escDept)} in the Escalations Hub.`,
      });
    } catch (err) {
      reportApiError(`Log escalation for ${activeSelectedOrder.id}`, err);
    } finally {
      setSubmittingEscalation(false);
    }
  };

  const handlePatchOrderEscalationStatus = async (ticketId: string, nextStatus: string) => {
    if (!isLiveServerConnected || !activeSelectedOrder) return;
    setPatchingEscId(ticketId);
    try {
      await bomcadApi.patchHubEscalation(activeTenant, ticketId, {
        company: activeCompany,
        status: nextStatus,
      });
      await Promise.all([
        queryClient.invalidateQueries({ queryKey: ["hub-escalations-summary", activeTenant] }),
        queryClient.invalidateQueries({ queryKey: ["hub-escalations", activeTenant] }),
        queryClient.invalidateQueries({
          queryKey: ["hub-escalations-order", activeTenant, activeCompany, activeSelectedOrder.id],
        }),
        queryClient.invalidateQueries({ queryKey: ["hub-escalation-detail", activeTenant, ticketId] }),
      ]);
      pushToast({
        tone: "ok",
        title: `Updated ${ticketId} to ${formatStatusLabel(nextStatus)}`,
      });
    } catch (err) {
      reportApiError(`Update escalation ${ticketId}`, err);
    } finally {
      setPatchingEscId(null);
    }
  };

  const handlePrefillEscalationFromBlocker = (blocker: ExtendedSalesOrderBlocker) => {
    const code = blocker.code.toUpperCase();
    const mappedDept =
      code === "CUSTOMER_DELIVERY_BLOCK"
        ? isCustomerDeliveryEngineeringHold(
            activeSelectedOrder
              ? customerMap.get(activeSelectedOrder.customer_id)
              : undefined,
            [blocker],
          )
          ? "engineering"
          : "finance"
        : mapDepartmentToHub(blocker.department);
    setEscDept(mappedDept);
    setEscPriority(blocker.severity === "error" ? "high" : "normal");
    setEscTitle(blocker.title);
    setEscSummary(
      [blocker.detail, blocker.suggested_action].map((s) => (s ?? "").trim()).filter(Boolean).join(" "),
    );
    const activeMembers = (tenantMembersQuery.data?.members ?? []).filter(
      (m) => m.is_active !== false,
    );
    const contactObj =
      blocker.company_contact && typeof blocker.company_contact === "object"
        ? blocker.company_contact
        : null;
    const contactUserId = (blocker.owner_user_id ?? contactObj?.user_id ?? "").trim();
    const contactEmail = (
      blocker.owner_contact ??
      (typeof blocker.company_contact === "string" ? blocker.company_contact : contactObj?.email) ??
      ""
    )
      .trim()
      .toLowerCase();
    const contactName = (blocker.owner_name ?? contactObj?.name ?? "").trim().toLowerCase();
    const matchedMember =
      (contactUserId
        ? activeMembers.find((m) => m.user_id === contactUserId)
        : undefined) ??
      (contactEmail
        ? activeMembers.find((m) => (m.email ?? "").trim().toLowerCase() === contactEmail)
        : undefined) ??
      (contactName
        ? activeMembers.find(
            (m) => (m.display_name ?? "").trim().toLowerCase() === contactName,
          )
        : undefined);
    setEscAssigneeUserId(matchedMember?.user_id ?? "");
    window.setTimeout(() => {
      escFormRef.current?.scrollIntoView({ behavior: "smooth", block: "center" });
    }, 40);
  };

  const handleRequestPricingApproval = async (
    order: ExtendedSalesOrderRecord,
    blocker: ExtendedSalesOrderBlocker,
  ) => {
    const reason = `${blocker.title}: ${blocker.detail}`;
    const isFinanceApprover = caps.can_manage_finance_master || caps.is_admin;
    if (!isLiveServerConnected) {
      const fakeProp = `PROP-${Date.now().toString().slice(-4)}`;
      setStagedApprovalBanner({
        orderId: order.id,
        proposalId: fakeProp,
        message: isFinanceApprover
          ? "Margin approval request staged in preview."
          : "Submitted to Finance in Pending Review.",
      });
      pushToast({
        tone: "info",
        title: `Margin Approval Request ${fakeProp} Staged`,
        detail: isFinanceApprover
          ? "Routed to Pending Review for Finance sign-off."
          : "Submitted to Finance in Pending Review.",
      });
      return;
    }
    setRequestingPricingApproval(true);
    try {
      const matchedLine = blocker.target_id
        ? (order.lines ?? []).find(
            (l) =>
              l.item_id.toLowerCase() === blocker.target_id!.toLowerCase() ||
              String(l.line_no) === blocker.target_id,
          )
        : undefined;
      const res = await bomcadApi.requestSalesOrderPricingApproval(activeTenant, order.id, {
        company: activeCompany,
        line_no: matchedLine?.line_no,
        item_id: matchedLine?.item_id ?? blocker.target_id ?? undefined,
        reason,
      });
      await Promise.all([
        queryClient.invalidateQueries({ queryKey: ["master-sales-orders", activeTenant] }),
        queryClient.invalidateQueries({
          queryKey: ["sales-order-diagnostics", activeTenant, order.id],
        }),
        queryClient.invalidateQueries({ queryKey: ["sales-orders-readiness", activeTenant] }),
        queryClient.invalidateQueries({ queryKey: ["sales-escalations", activeTenant] }),
        queryClient.invalidateQueries({ queryKey: ["proposals", activeTenant] }),
      ]);
      const proposalId = String(
        res.proposal_id ?? (res.proposal as Record<string, unknown> | undefined)?.id ?? "",
      );
      const message = isFinanceApprover
        ? res.message ||
          "Margin-floor approval request routed to Operations → Pending Review for Finance sign-off."
        : "Submitted to Finance in Pending Review.";
      setStagedApprovalBanner({
        orderId: order.id,
        proposalId,
        message,
      });
      pushToast({
        tone: "info",
        title: proposalId
          ? `Margin Approval ${proposalId} Staged`
          : `Margin Approval Requested for ${order.id}`,
        detail: isFinanceApprover
          ? `${message} Open Pending Review to approve and execute.`
          : "Submitted to Finance in Pending Review.",
      });
    } catch (err) {
      reportApiError(`Request margin approval for ${order.id}`, err);
    } finally {
      setRequestingPricingApproval(false);
    }
  };

  const handleReleaseMtoWorkOrder = async (
    order: ExtendedSalesOrderRecord,
    line: ExtendedSalesOrderRecord["lines"][number],
  ) => {
    if (!isLiveServerConnected) {
      pushToast({
        tone: "info",
        title: "Connect to your workspace to release an MTO Work Order",
      });
      return;
    }
    const key = `${order.id}:${line.line_no}`;
    setReleasingMtoLineKey(key);
    try {
      const res = await bomcadApi.releaseMtoWorkOrder(activeTenant, order.id, line.line_no, {
        company: activeCompany,
        auto_release: true,
      });
      const woObj = res.work_order ?? res.record;
      const woId = String(woObj?.id ?? "");
      const woStatus = String(woObj?.status ?? "released");
      const sku = line.configured_sku || line.item_id;
      await Promise.all([
        queryClient.invalidateQueries({ queryKey: ["master-work-orders", activeTenant] }),
        queryClient.invalidateQueries({ queryKey: ["ops-work-orders", activeTenant] }),
        queryClient.invalidateQueries({ queryKey: ["master-sales-orders", activeTenant] }),
        queryClient.invalidateQueries({
          queryKey: ["sales-order-diagnostics", activeTenant, order.id],
        }),
        queryClient.invalidateQueries({ queryKey: ["sales-orders-readiness", activeTenant] }),
        queryClient.invalidateQueries({ queryKey: ["overview", activeTenant] }),
      ]);
      setReleasedMtoWoBanner({
        orderId: order.id,
        lineNo: line.line_no,
        woId: woId || "WO-MTO",
        sku,
        status: woStatus,
      });
      const isPlannedWo = woStatus.toLowerCase() === "planned";
      pushToast({
        tone: "ok",
        title: isPlannedWo
          ? `Created Planned Work Order ${woId || ""}`.trim()
          : `Released MTO Work Order ${woId || ""}`.trim(),
        detail: isPlannedWo
          ? `Created Planned Work Order ${woId || "WO"} (ready for Production release) for line ${line.line_no} (${sku}).`
          : `Line ${line.line_no} (${sku}) hydrated with configured BOM & routing.`,
      });
    } catch (err) {
      reportApiError(`Release MTO work order for ${order.id} line ${line.line_no}`, err);
    } finally {
      setReleasingMtoLineKey(null);
    }
  };

  const openOrderRescue = (
    mode: OrderRescueModalState["mode"],
    order: ExtendedSalesOrderRecord,
    line: SalesOrderLineRecord,
  ) => {
    if (isOrderClosedStatus(order.status)) {
      pushToast({
        tone: "warn",
        title: `Order ${order.id} is closed`,
        detail: "Line edits are unavailable on shipped, invoiced, closed, or cancelled orders.",
      });
      return;
    }
    const shipped = Math.max(0, parseDecimal(line.qty_shipped ?? "0"));
    if ((mode === "swap" || mode === "reconfigure") && shipped > 0) {
      pushToast({
        tone: "warn",
        title: "Split remaining qty first",
        detail: `Line ${line.line_no} already has ${line.qty_shipped} shipped. Split off the unshipped remainder before changing the item or variant.`,
      });
      return;
    }
    setRescueModal({ mode, order, line });
    setRescueReason("");
    const ordered = Math.max(1, parseDecimal(line.qty_ordered));
    const openQty = Math.max(1, ordered - shipped);
    const linePlantOverride = resolveLineFulfillmentPlant(line, order.plant_id);
    const diagAvail =
      activeDiagnostics?.order?.id === order.id
        ? activeDiagnostics.line_availability?.find((a) => a.line_no === line.line_no)
        : undefined;
    const availQty = diagAvail
      ? parseDecimal(diagAvail.available)
      : (unrestrictedAvailByPlantPart.get(`${linePlantOverride}::${line.item_id}`) ??
        unrestrictedAvailByPlantPart.get(`*::${line.item_id}`) ??
        0);
    const maxShipNow =
      openQty > 1 ? (Number.isInteger(openQty) ? openQty - 1 : Math.floor(openQty)) : 1;
    const defaultShipNow =
      shipped > 0
        ? shipped
        : availQty > 0
          ? Math.max(1, Math.min(availQty, maxShipNow))
          : Math.max(1, Math.floor(openQty / 2) || 1);
    setRescueShipNowQty(String(defaultShipNow));
    setRescueBackorderDate(addDaysIso(line.requested_date || order.requested_date || todayIsoDate(), 14));
    setRescueSplitNewOrder(false);
    setRescueSwapItemId("");
    setRescueSwapPrice(mode === "swap" ? "" : line.unit_price || "");
    setRescueSwapDesc("");
    setRescuePlantId(linePlantOverride || livePlants[0]?.data?.plant_id || "MAIN");
    setRescueReconfigQty(line.qty_ordered);

    if (mode === "reconfigure") {
      const cfg = (line.configuration_json ?? {}) as Record<string, unknown>;
      const explicitFam =
        typeof cfg.family_id === "string"
          ? cfg.family_id
          : typeof cfg.family_code === "string"
            ? cfg.family_code
            : "";
      const matchedFam =
        configuratorFamilies.find((f) => f.family_id.toUpperCase() === explicitFam.toUpperCase()) ??
        configuratorFamilies.find((f) => {
          const sku = (line.configured_sku || line.item_id || "").toUpperCase();
          return sku.startsWith(`${f.family_id.toUpperCase()}-`) || sku === f.family_id.toUpperCase();
        }) ??
        configuratorFamilies[0];
      const famCode = explicitFam || matchedFam?.family_id || "";
      setRescueFamilyId(famCode);
      const baseDefaults = matchedFam ? buildInitialSelections(matchedFam) : {};
      const existingSel =
        (cfg.selections && typeof cfg.selections === "object"
          ? (cfg.selections as Record<string, unknown>)
          : cfg.options && typeof cfg.options === "object"
            ? (cfg.options as Record<string, unknown>)
            : cfg) ?? {};
      const merged: Record<string, string | number | boolean> = { ...baseDefaults };
      for (const [k, v] of Object.entries(existingSel)) {
        if (k in baseDefaults) {
          if (typeof baseDefaults[k] === "boolean") merged[k] = Boolean(v);
          else if (typeof baseDefaults[k] === "number") merged[k] = Number(v) || 0;
          else merged[k] = unwrapCharValue(v);
        }
      }
      setRescueSelections(merged);
    }
  };

  const handleSubmitOrderRescue = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!rescueModal || !isLiveServerConnected) return;
    const { mode, order, line } = rescueModal;
    if (isOrderClosedStatus(order.status)) {
      pushToast({
        tone: "warn",
        title: `Order ${order.id} is closed`,
        detail: "Line edits are unavailable on shipped, invoiced, closed, or cancelled orders.",
      });
      setRescueModal(null);
      return;
    }
    const shipped = Math.max(0, parseDecimal(line.qty_shipped ?? "0"));
    if ((mode === "swap" || mode === "reconfigure") && shipped > 0) {
      pushToast({
        tone: "warn",
        title: "Split remaining qty first",
        detail: `Line ${line.line_no} already has ${line.qty_shipped} shipped.`,
      });
      setRescueModal(null);
      return;
    }
    setSubmittingRescue(true);
    try {
      if (mode === "split") {
        const res = await bomcadApi.splitSalesOrderLine(activeTenant, order.id, {
          line_no: line.line_no,
          ship_now_qty: rescueShipNowQty,
          backorder_requested_date: rescueBackorderDate || undefined,
          split_to_new_order: rescueSplitNewOrder,
          notes: rescueReason.trim() || undefined,
        });
        const childObj = (res.child_backorder_order ??
          res.backorder_sales_order ??
          res.child_order ??
          null) as Record<string, unknown> | null;
        const splitSummary = (res.split_summary ?? null) as Record<string, unknown> | null;
        const childId =
          typeof childObj?.id === "string"
            ? childObj.id
            : typeof splitSummary?.child_backorder_order_id === "string"
              ? splitSummary.child_backorder_order_id
              : "";
        pushToast({
          tone: "ok",
          title: childId ? `Split line ${line.line_no} into backorder ${childId}` : `Split line ${line.line_no} on ${order.id}`,
          detail: `Ship-now quantity set to ${rescueShipNowQty}.`,
        });
      } else if (mode === "swap") {
        if (!rescueSwapItemId.trim()) {
          pushToast({ tone: "error", title: "Select or enter a substitute item ID." });
          return;
        }
        await bomcadApi.swapSalesOrderLineSku(activeTenant, order.id, line.line_no, {
          substitute_item_id: rescueSwapItemId.trim(),
          unit_price: rescueSwapPrice.trim() ? parseDecimal(rescueSwapPrice).toFixed(2) : undefined,
          description: rescueSwapDesc.trim() || undefined,
          reason: rescueReason.trim() || undefined,
        });
        pushToast({
          tone: "ok",
          title: `Swapped line ${line.line_no} to ${rescueSwapItemId.trim()}`,
          detail: "Order diagnostics refreshed.",
        });
      } else if (mode === "plant") {
        if (!rescuePlantId.trim()) {
          pushToast({ tone: "error", title: "Select a fulfillment plant." });
          return;
        }
        const res = await bomcadApi.overrideSalesOrderLinePlant(activeTenant, order.id, line.line_no, {
          fulfillment_plant_id: rescuePlantId.trim(),
          reason: rescueReason.trim() || undefined,
        });
        const atp = (res.plant_atp ?? null) as Record<string, unknown> | null;
        const availVal = atp?.available_at_plant ?? atp?.available;
        const availStr = availVal != null ? ` (${String(availVal)} avail)` : "";
        pushToast({
          tone: "ok",
          title: `Line ${line.line_no} routed to plant ${rescuePlantId.trim()}${availStr}`,
          detail: "Order diagnostics updated for the new plant.",
        });
      } else if (mode === "reconfigure") {
        await bomcadApi.reconfigureSalesOrderLine(activeTenant, order.id, line.line_no, {
          company: activeCompany,
          family_id: rescueFamilyId.trim() || undefined,
          selections: rescueSelections,
          qty: rescueReconfigQty.trim() || undefined,
          plant_id: rescuePlantId.trim() || undefined,
          reason: rescueReason.trim() || undefined,
        });
        pushToast({
          tone: "ok",
          title: `Reconfigured line ${line.line_no} on ${order.id}`,
          detail: "Pricing, 3D fit checks, and order diagnostics refreshed.",
        });
      }
      await Promise.all([
        queryClient.invalidateQueries({ queryKey: ["master-sales-orders", activeTenant] }),
        queryClient.invalidateQueries({ queryKey: ["sales-orders-readiness", activeTenant] }),
        queryClient.invalidateQueries({ queryKey: ["sales-order-diagnostics", activeTenant, order.id] }),
      ]);
      setRescueModal(null);
    } catch (err) {
      reportApiError(`Order rescue (${mode}) on ${order.id} line ${line.line_no}`, err);
    } finally {
      setSubmittingRescue(false);
    }
  };

  const openQuoteReviseModal = (q: UnifiedQuoteRow) => {
    setReviseQuoteTarget(q);
    setRevTitle(q.title);
    setRevValidUntil(q.validUntil || addDaysIso(todayIsoDate(), 30));
    setRevNotes(q.notes ?? "");
    setRevReason("");
    setRevLines(
      q.lines.length > 0
        ? q.lines.map((l, idx) => ({
            key: `rev-${idx}-${l.line_no}`,
            line_no: l.line_no || (idx + 1) * 10,
            item_id: l.item_id ?? "",
            description: l.description,
            qty: l.qty,
            unit: l.unit,
            unit_price: parseDecimal(l.unit_price).toFixed(2),
          }))
        : [
            {
              key: "rev-0",
              line_no: 10,
              item_id: "",
              description: q.title,
              qty: "1",
              unit: "ea",
              unit_price: "0.00",
            },
          ],
    );
  };

  const handleSubmitQuoteRevision = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!reviseQuoteTarget || !isLiveServerConnected) return;
    const validLines = revLines
      .filter((l) => l.description.trim() || l.item_id.trim())
      .map((l) => ({
        item_id: l.item_id.trim() || undefined,
        description: l.description.trim() || l.item_id.trim(),
        qty: Math.max(0.01, parseDecimal(l.qty)).toString(),
        unit: normalizeOrderUnit(l.unit),
        unit_price: Math.max(0, parseDecimal(l.unit_price)).toFixed(2),
        taxable: true,
      }));
    if (reviseQuoteTarget.mode === "standard_lines" && validLines.length === 0) {
      pushToast({ tone: "error", title: "Include at least one line item in the quote revision." });
      return;
    }

    setSubmittingRevision(true);
    try {
      const payload: Record<string, unknown> = {
        company: activeCompany,
        title: revTitle.trim() || undefined,
        valid_until: revValidUntil || undefined,
        notes: revNotes.trim() || undefined,
        reason: revReason.trim() || undefined,
        ...(validLines.length > 0 ? { lines: validLines } : {}),
      };
      const res = await bomcadApi.reviseQuote(activeTenant, reviseQuoteTarget.id, payload);
      const revObj = (res.quote ?? res.revised_quote ?? {}) as Record<string, unknown>;
      const revId =
        typeof revObj.id === "string"
          ? revObj.id
          : typeof res.quote_id === "string"
            ? res.quote_id
            : "";
      await Promise.all([
        queryClient.invalidateQueries({ queryKey: ["sales-quotes", activeTenant] }),
        queryClient.invalidateQueries({ queryKey: ["quote-revisions", activeTenant] }),
      ]);
      pushToast({
        tone: "ok",
        title: revId ? `Created revision ${revId}` : `Revised quote ${reviseQuoteTarget.id}`,
        detail: `${reviseQuoteTarget.id} marked Superseded.`,
      });
      setReviseQuoteTarget(null);
      if (revId) setFocusedQuoteId(revId);
    } catch (err) {
      reportApiError(`Revise quote ${reviseQuoteTarget.id}`, err);
    } finally {
      setSubmittingRevision(false);
    }
  };

  const handleQuoteLifecycleAction = async (
    quoteId: string,
    action: "revise" | "send" | "accept" | "expire",
    recipientEmail?: string,
  ) => {
    setQuoteLifecycleBusyId(quoteId);
    try {
      if (action === "revise") {
        const res = await bomcadApi.reviseQuote(activeTenant, quoteId, { company: activeCompany });
        const revObj = (res.quote ?? res.revised_quote ?? {}) as Record<string, unknown>;
        const revId = typeof revObj.id === "string" ? revObj.id : typeof res.quote_id === "string" ? res.quote_id : "";
        pushToast({
          tone: "ok",
          title: revId ? `Created revision ${revId}` : `Revised quote ${quoteId}`,
          detail: "Prior quote marked superseded.",
        });
      } else if (action === "send") {
        await bomcadApi.sendQuote(activeTenant, quoteId, {
          company: activeCompany,
          recipient_email: recipientEmail || undefined,
        });
        pushToast({ tone: "ok", title: `Marked quote ${quoteId} as sent` });
      } else if (action === "accept") {
        await bomcadApi.acceptQuote(activeTenant, quoteId, { company: activeCompany });
        pushToast({ tone: "ok", title: `Quote ${quoteId} accepted` });
      } else {
        await bomcadApi.expireQuote(activeTenant, quoteId, { company: activeCompany });
        pushToast({ tone: "ok", title: `Quote ${quoteId} marked expired` });
      }
      await Promise.all([
        queryClient.invalidateQueries({ queryKey: ["sales-quotes", activeTenant] }),
        queryClient.invalidateQueries({ queryKey: ["quote-revisions", activeTenant] }),
      ]);
    } catch (err) {
      reportApiError(`Quote ${action} (${quoteId})`, err);
    } finally {
      setQuoteLifecycleBusyId(null);
    }
  };

  const openEcoRequestForOrder = (order: ExtendedSalesOrderRecord) => {
    const firstLine = order.lines?.[0];
    const part = firstLine?.item_id || "PART-001";
    const title = `Fast-Track Special Order Change for ${order.id} (${part})`;
    const reason = `Requested from Sales Order ${order.id} (${resolveCustomerName(order.customer_id, order)}). Customer PO: ${order.customer_po || "N/A"}.`;
    setEcoRequestTarget({
      orderId: order.id,
      customerId: order.customer_id,
      partId: part,
      title,
      reason,
    });
    setEcoPartId(part);
    setEcoFromRev("A");
    setEcoToRev("B");
    setEcoTitle(title);
    setEcoReason(reason);
  };

  const handleSubmitEcoRequest = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!ecoRequestTarget || !ecoPartId.trim() || !ecoTitle.trim()) return;
    if (!isLiveServerConnected) {
      pushToast({
        tone: "info",
        title: "Connect to your workspace to submit an Engineering Change Order",
      });
      return;
    }
    setSubmittingEco(true);
    try {
      const res = await bomcadApi.createSpecialOrderEcoRequest(activeTenant, {
        company: activeCompany,
        part_id: ecoPartId.trim(),
        from_rev: ecoFromRev.trim() || "A",
        to_rev: ecoToRev.trim() || "B",
        title: ecoTitle.trim(),
        reason: ecoReason.trim() || undefined,
        sales_order_id: ecoRequestTarget.orderId,
        customer_id: ecoRequestTarget.customerId,
        before_file_id: ecoRequestTarget.beforeFileId,
        priority: "high",
      });
      const ecoId = res.eco?.eco_id || "ECO";
      await Promise.all([
        queryClient.invalidateQueries({ queryKey: ["ecm-ecos", activeTenant] }),
        queryClient.invalidateQueries({ queryKey: ["eto-projects", activeTenant] }),
        queryClient.invalidateQueries({ queryKey: ["sales-order-diagnostics", activeTenant] }),
        queryClient.invalidateQueries({ queryKey: ["sales-orders-readiness", activeTenant] }),
      ]);
      setCreatedEcoBanner({
        ecoId,
        title: ecoTitle.trim(),
        context: ecoRequestTarget.orderId ? "order" : "configurator",
      });
      pushToast({
        tone: "ok",
        title: `Created Engineering Change ${ecoId}`,
        detail: `Routed to Engineering (Special Order Fast-Track) for ${ecoPartId.trim()}.`,
      });
      setEcoRequestTarget(null);
    } catch (err) {
      reportApiError("Create Engineering ECO", err);
    } finally {
      setSubmittingEco(false);
    }
  };

  // --------------------------------------------------------------------------
  // Tab 2: Quotes (Standard Multi-Line + CNC Quantity-Break + Unified List)
  // --------------------------------------------------------------------------
  const stdQuoteGrandTotal = useMemo(
    () =>
      stdLines.reduce(
        (sum, l) => sum + Math.max(0, parseDecimal(l.qty)) * Math.max(0, parseDecimal(l.unit_price)),
        0,
      ),
    [stdLines],
  );

  const lookupStandardQuoteLinePrice = async (
    lineKey: string,
    partCode: string,
    qtyStr: string,
    custId: string,
    autoApplyNetPrice = true,
    proposedPriceStr?: string,
  ) => {
    const cleanPart = partCode.trim();
    const qtyNum = parseDecimal(qtyStr);
    if (!isLiveServerConnected || !cleanPart || qtyNum <= 0) return;

    const seq = (stdPriceLookupSeqRef.current[lineKey] ?? 0) + 1;
    stdPriceLookupSeqRef.current[lineKey] = seq;

    try {
      const res = await bomcadApi.lookupSalesPrice(activeTenant, {
        company: activeCompany,
        customer_id: custId.trim() || undefined,
        part_id: cleanPart,
        qty: qtyNum,
        proposed_unit_price:
          !autoApplyNetPrice && proposedPriceStr !== undefined && proposedPriceStr.trim() !== ""
            ? parseDecimal(proposedPriceStr).toFixed(2)
            : undefined,
      });
      if (stdPriceLookupSeqRef.current[lineKey] !== seq) return;
      setStdLinePriceLookups((prev) => ({ ...prev, [lineKey]: res }));
      if (autoApplyNetPrice && parseDecimal(res.net_unit_price) > 0) {
        setStdLines((prev) =>
          prev.map((row) =>
            row.key === lineKey
              ? { ...row, unit_price: parseDecimal(res.net_unit_price).toFixed(2) }
              : row,
          ),
        );
      }
    } catch {
      // Custom/uncataloged items skip price-list auto-pricing silently.
    }
  };

  const handleSaveStandardQuote = async () => {
    const cid = stdCustomerId.trim() || (liveCustomers.length === 0 ? "CUST-01" : "");
    if (!cid) {
      pushToast({ tone: "error", title: "Please select a customer before saving the quote." });
      return;
    }
    const validLines: QuoteLineRecord[] = stdLines
      .filter((l) => l.description.trim() || l.item_id.trim())
      .map((l, idx) => {
        const qty = Math.max(1, parseDecimal(l.qty));
        const unitPrice = Math.max(0, parseDecimal(l.unit_price));
        return {
          line_no: (idx + 1) * 10,
          item_id: l.item_id.trim() || undefined,
          description: l.description.trim() || l.item_id.trim() || `Line ${idx + 1}`,
          qty: String(qty),
          unit: normalizeOrderUnit(l.unit),
          unit_price: unitPrice.toFixed(2),
          line_total: (qty * unitPrice).toFixed(2),
          taxable: true,
        };
      });

    if (validLines.length === 0) {
      pushToast({ tone: "error", title: "Add at least one line item before saving the quote." });
      return;
    }

    if (!isLiveServerConnected) {
      pushToast({
        tone: "info",
        title: `Quote ${stdQuoteNumber} ready in preview`,
        detail: "Connect to your workspace to save quotes and convert to orders.",
      });
      return;
    }

    setSavingStdQuote(true);
    try {
      const today = todayIsoDate();
      const title =
        stdTitle.trim() ||
        `${validLines[0].description}${validLines.length > 1 ? ` + ${validLines.length - 1} more` : ""}`;
      const res = await bomcadApi.createSalesQuote(activeTenant, {
        id: stdQuoteNumber.trim() || undefined,
        company: activeCompany,
        customer_id: cid,
        title,
        quote_date: today,
        valid_until: stdValidUntil || addDaysIso(today, 30),
        mode: "standard_lines",
        lines: validLines,
        notes: stdNotes.trim() || undefined,
      });
      await queryClient.invalidateQueries({ queryKey: ["sales-quotes", activeTenant] });
      const savedId = String(
        (res.quote as Record<string, unknown> | undefined)?.id ?? res.id ?? stdQuoteNumber,
      );
      pushToast({
        tone: "ok",
        title: `Saved Quote ${savedId}`,
        detail: `${validLines.length} line(s) totaling ${formatMoney(stdQuoteGrandTotal)}.`,
      });
    } catch (err) {
      reportApiError("Save standard quote", err);
    } finally {
      setSavingStdQuote(false);
    }
  };

  const handleDownloadStandardQuotePdf = async () => {
    const custObj = customerMap.get(stdCustomerId);
    const addr = custObj?.billing_address ?? custObj?.shipping_address;
    const today = todayIsoDate();
    const linesDto = stdLines
      .filter((l) => l.description.trim() || l.item_id.trim())
      .map((l, idx) => ({
        line_no: (idx + 1) * 10,
        item_code: l.item_id.trim() || undefined,
        description: l.description.trim() || l.item_id.trim() || `Item ${idx + 1}`,
        quantity: String(Math.max(1, parseDecimal(l.qty))),
        unit: normalizeOrderUnit(l.unit).toUpperCase(),
        unit_price: parseDecimal(l.unit_price).toFixed(2),
        taxable: true,
      }));
    if (linesDto.length === 0) {
      pushToast({ tone: "error", title: "Add at least one line item to export a Quote PDF." });
      return;
    }

    const hasCustomerAddr = Boolean(addr?.street?.trim() || addr?.city?.trim());
    if (!hasCustomerAddr) {
      pushToast({
        tone: "warn",
        title: "Customer address missing on file",
        detail: "Quote PDF will omit blank address fields — update the customer profile to include a mailing address.",
      });
    }

    const payload: QuotePdfDoc = {
      quote_number: stdQuoteNumber.trim() || "QTE-2026-201",
      quote_date: today,
      valid_until: stdValidUntil || addDaysIso(today, 30),
      currency: "USD",
      customer: {
        name: custObj?.name || stdCustomerName.trim() || stdCustomerId || "Customer",
        street: addr?.street?.trim() || "",
        city: addr?.city?.trim() || "",
        state: addr?.state?.trim() || "",
        postal_code: addr?.postal_code?.trim() || "",
        country_iso2: addr?.country_iso2?.trim() || "",
      },
      project_title: stdTitle.trim() || "Customer Quote",
      payment_terms: custObj?.payment_terms_days ? `Net ${custObj.payment_terms_days}` : "Net 30",
      pricing: {
        mode: "line_items",
        lines: linesDto,
      },
      scope_notes: stdNotes.trim() ? [stdNotes.trim()] : undefined,
    };

    try {
      const res = await bomcadApi.downloadQuotePdf(activeTenant, payload);
      triggerBlobDownload(res.blob, res.filename);
      pushToast({ tone: "ok", title: `Downloaded Quote PDF (${res.filename})` });
    } catch (err) {
      if (isLiveServerConnected) {
        reportApiError("Download quote PDF", err);
      } else {
        pushToast({
          tone: "info",
          title: "Quote PDF ready",
          detail: "Connect to your workspace to download PDF documents.",
        });
      }
    }
  };

  // CNC CPQ Matrix logic
  const parsedQuantities = useMemo<number[]>(() => {
    const nums = qtyBreaksInput
      .split(/[,\s]+/)
      .map((s) => Number.parseInt(s.trim(), 10))
      .filter((n) => Number.isFinite(n) && n > 0);
    const unique = Array.from(new Set(nums)).sort((a, b) => a - b);
    return unique.length > 0 ? unique : [10, 25, 50, 100];
  }, [qtyBreaksInput]);

  const localComputedTiers = useMemo<QuoteTier[]>(() => {
    return parsedQuantities.map((qty) => {
      const nreTotal = setupCost + camNreFlat;
      const setupAlloc = nreTotal / qty;
      const machiningUnit =
        (cycleMinutesPerPc / 60) * machineRatePerHr * (qty >= 50 ? 0.88 : qty >= 25 ? 0.94 : 1);
      const outsideLot = Math.max(outsideMinLot, qty * outsidePerPc);
      const outsideUnit = outsideLot / qty;
      const variableCost = (materialPerPc + machiningUnit + outsideUnit) * (1 + scrapPct / 100);
      const unitCost = setupAlloc + variableCost;
      const unitPrice = unitCost / Math.max(0.05, 1 - marginPct / 100);
      const extPrice = unitPrice * qty;
      return {
        qty,
        setupAlloc,
        materialUnit: materialPerPc,
        machiningUnit,
        outsideUnit,
        nreChargeTotal: nreTotal,
        unitPrice,
        extPrice,
        grossMarginPct: marginPct,
        leadDays: leadDaysBase + (qty >= 100 ? 11 : qty >= 50 ? 5 : 0),
      };
    });
  }, [
    parsedQuantities,
    setupCost,
    camNreFlat,
    cycleMinutesPerPc,
    machineRatePerHr,
    outsideMinLot,
    outsidePerPc,
    materialPerPc,
    scrapPct,
    marginPct,
    leadDaysBase,
  ]);

  const tiers = liveMatrixTiers ?? localComputedTiers;

  const handleEvaluateLiveMatrix = async () => {
    if (!isLiveServerConnected) {
      setLiveMatrixTiers(null);
      pushToast({ tone: "info", title: "Quantity-break pricing recalculated" });
      return;
    }
    setEvaluatingMatrix(true);
    try {
      const setupRate = Math.max(1, machineRatePerHr);
      const setupHours = setupCost / setupRate;
      const res = await bomcadApi.postQuoteMatrix(activeTenant, {
        company: activeCompany,
        part_id: partId.trim() || "PART-001",
        revision: revision.trim() || "A",
        material_per_pc_with_kerf: materialPerPc.toFixed(4),
        setup_hours: setupHours.toFixed(4),
        setup_rate_per_hr: setupRate.toFixed(2),
        cam_nre_flat: camNreFlat.toFixed(2),
        cycle_minutes_per_pc: cycleMinutesPerPc.toFixed(2),
        machine_rate_per_hr: machineRatePerHr.toFixed(2),
        outside_process_min_lot: outsideMinLot.toFixed(2),
        outside_process_per_pc: outsidePerPc.toFixed(2),
        scrap_allowance_pct: scrapPct.toFixed(2),
        target_margin_pct: marginPct.toFixed(2),
        lead_days_base: leadDaysBase,
        quantities: parsedQuantities,
      });
      const rawTiers = Array.isArray(res.tiers)
        ? (res.tiers as Array<Record<string, unknown>>)
        : [];
      const mapped: QuoteTier[] = rawTiers.map((t) => ({
        qty: Number(t.qty ?? 1),
        setupAlloc: parseDecimal(String(t.setup_and_nre_cost_per_pc ?? "0")),
        materialUnit: parseDecimal(String(t.material_cost_per_pc ?? "0")),
        machiningUnit: parseDecimal(String(t.machining_cost_per_pc ?? "0")),
        outsideUnit: parseDecimal(String(t.outside_process_cost_per_pc ?? "0")),
        nreChargeTotal: parseDecimal(String(t.nre_charge_total ?? "0")),
        unitPrice: parseDecimal(String(t.unit_price ?? "0")),
        extPrice: parseDecimal(String(t.tier_total ?? "0")),
        grossMarginPct: parseDecimal(String(t.gross_margin_pct ?? marginPct)),
        leadDays: Number(t.lead_days ?? leadDaysBase),
      }));
      setLiveMatrixTiers(mapped);
      pushToast({
        tone: "ok",
        title: `Evaluated ${mapped.length} mutually exclusive price breaks`,
        detail: `Part ${partId} Rev ${revision} pricing verified.`,
      });
    } catch (err) {
      reportApiError("Evaluate quote matrix", err);
    } finally {
      setEvaluatingMatrix(false);
    }
  };

  const handleSaveCncQuote = async () => {
    if (!isLiveServerConnected) {
      pushToast({
        tone: "info",
        title: `Quote ${quoteNumber} staged in preview`,
        detail: "Connect to your workspace to save quotes and award to Sales Orders.",
      });
      return;
    }
    setSavingQuote(true);
    try {
      const today = todayIsoDate();
      const res = await bomcadApi.createSalesQuote(activeTenant, {
        id: quoteNumber.trim() || undefined,
        company: activeCompany,
        customer_id: customerId.trim() || customer.trim() || "CUST-01",
        title: `${partId} Rev ${revision} — ${partDescription}`,
        quote_date: today,
        valid_until: addDaysIso(today, 30),
        mode: "mutually_exclusive_qty_breaks",
        qty_options: tiers.map((t) => ({
          option_id: `QTY-${t.qty}`,
          label: `${t.qty} EA`,
          qty: String(t.qty),
          setup_fee: t.nreChargeTotal.toFixed(2),
          unit_price: t.unitPrice.toFixed(2),
          total_price: t.extPrice.toFixed(2),
          lead_time_days: t.leadDays,
        })),
        notes: `${materialSpec} · ${finishSpec}`,
      });
      await queryClient.invalidateQueries({ queryKey: ["sales-quotes", activeTenant] });
      const savedId = String(
        (res.quote as Record<string, unknown> | undefined)?.id ?? res.id ?? quoteNumber,
      );
      pushToast({
        tone: "ok",
        title: `Saved Quote ${savedId}`,
        detail: `${tiers.length} mutually exclusive quantity breaks saved.`,
      });
    } catch (err) {
      reportApiError("Save quote", err);
    } finally {
      setSavingQuote(false);
    }
  };

  const handleDownloadCncQuotePdf = async () => {
    const today = todayIsoDate();
    const custObj = customerId.trim() ? customerMap.get(customerId.trim()) : undefined;
    const addr = custObj?.billing_address ?? custObj?.shipping_address;
    const resolvedStreet = customerStreet.trim() || addr?.street?.trim() || "";
    const resolvedCity = customerCity.trim() || addr?.city?.trim() || "";
    const resolvedState = customerState.trim() || addr?.state?.trim() || "";
    const resolvedPostal = customerPostal.trim() || addr?.postal_code?.trim() || "";
    const resolvedCountry = customerCountry.trim().toUpperCase() || addr?.country_iso2?.trim() || "";

    if (!resolvedStreet && !resolvedCity) {
      pushToast({
        tone: "warn",
        title: "Customer address missing",
        detail: "Quote PDF will omit blank address fields — enter a customer address or select a customer with an address on file.",
      });
    }

    const payload: QuotePdfDoc = {
      quote_number: quoteNumber.trim() || "QTE-2026-088",
      quote_date: today,
      valid_until: addDaysIso(today, 30),
      currency: "USD",
      customer: {
        name: customer.trim() || custObj?.name || "Customer",
        street: resolvedStreet,
        city: resolvedCity,
        state: resolvedState,
        postal_code: resolvedPostal,
        country_iso2: resolvedCountry,
      },
      project_title: `${partId} Rev ${revision} — CNC Quantity-Break Quote`,
      payment_terms: "Net 30",
      pricing: {
        mode: "qty_break_matrix",
        part_number: partId.trim() || "PART-001",
        part_description: partDescription.trim() || partId.trim() || "Machined Part",
        revision: revision.trim() || "A",
        material_spec: materialSpec.trim() || undefined,
        finish_spec: finishSpec.trim() || undefined,
        tiers: tiers.map((t) => ({
          quantity: String(t.qty),
          unit_price: t.unitPrice.toFixed(2),
          setup_nre_fee: t.nreChargeTotal.toFixed(2),
          lead_time: `${t.leadDays} business days`,
        })),
      },
      scope_notes: [
        "Mutually exclusive quantity options — pricing is valid for selecting a single tier.",
      ],
    };

    try {
      const res = await bomcadApi.downloadQuotePdf(activeTenant, payload);
      triggerBlobDownload(res.blob, res.filename);
      pushToast({ tone: "ok", title: `Downloaded Quote PDF (${res.filename})` });
    } catch (err) {
      if (isLiveServerConnected) {
        reportApiError("Quote PDF export", err);
      } else {
        pushToast({
          tone: "info",
          title: "CNC Quantity-Break Quote PDF ready",
          detail: "Connect to your workspace to download PDF documents.",
        });
      }
    }
  };

  // Unified Quotes & Books Estimates list
  const unifiedQuotes = useMemo<UnifiedQuoteRow[]>(() => {
    const byId = new Map<string, UnifiedQuoteRow>();
    const rawSalesQuotes = quotesQuery.data?.quotes ?? [];

    const maxRevByBase = new Map<string, number>();
    for (let i = 0; i < rawSalesQuotes.length; i++) {
      const qId = String(rawSalesQuotes[i].id ?? `QTE-${i + 1}`);
      const { baseId, revNum } = splitQuoteBaseAndRevision(qId);
      const prev = maxRevByBase.get(baseId) ?? 0;
      if (revNum > prev) maxRevByBase.set(baseId, revNum);
    }

    const todayIso = todayIsoDate();

    for (let i = 0; i < rawSalesQuotes.length; i++) {
      const q = rawSalesQuotes[i];
      const qId = String(q.id ?? `QTE-${i + 1}`);
      const qCustId = String(q.customer_id ?? "");
      const qTitle = String(q.title ?? qId);
      const { baseId, revNum } = splitQuoteBaseAndRevision(qId);
      const masterStatusRaw = String(q.status ?? "").trim();
      const masterStatusLower = masterStatusRaw.toLowerCase();
      const lifecycleRaw =
        typeof q.lifecycle_status === "string" ? q.lifecycle_status.trim() : "";
      const lifecycleLower = lifecycleRaw.toLowerCase();
      const rawStatus = lifecycleRaw || masterStatusRaw || "draft";
      const rawLower = rawStatus.toLowerCase();
      const convertedSoId = q.converted_so_id ? String(q.converted_so_id) : undefined;
      const validUntilStr = q.valid_until ? String(q.valid_until).trim() : undefined;
      const isConverted =
        masterStatusLower === "converted" ||
        lifecycleLower === "converted" ||
        Boolean(convertedSoId);
      const isSupersededRevision =
        rawLower === "superseded" ||
        (rawLower === "declined" &&
          lifecycleLower !== "expired" &&
          (maxRevByBase.get(baseId) ?? 1) > revNum);
      const isExpired =
        !isConverted &&
        !isSupersededRevision &&
        (lifecycleLower === "expired" ||
          rawLower === "expired" ||
          (rawLower !== "declined" && isIsoDateStrictlyBefore(validUntilStr, todayIso)));
      const qStatus = isSupersededRevision
        ? "superseded"
        : isConverted
          ? "converted"
          : isExpired
            ? "expired"
            : rawStatus;
      const rawOpts = Array.isArray(q.qty_options)
        ? (q.qty_options as Array<Record<string, unknown>>)
        : [];
      const rawLines = Array.isArray(q.lines)
        ? (q.lines as Array<Record<string, unknown>>)
        : [];
      const qtyOptions = rawOpts.map((o) => ({
        qty: String(o.qty ?? "1"),
        unitPrice: String(o.unit_price ?? "0.00"),
        totalPrice: String(o.total_price ?? "0.00"),
        label: o.label ? String(o.label) : undefined,
      }));
      const lines = rawLines.map((l, idx) => ({
        line_no: Number(l.line_no ?? (idx + 1) * 10),
        item_id: l.item_id ? String(l.item_id) : undefined,
        description: String(l.description ?? ""),
        qty: String(l.qty ?? "1"),
        unit: normalizeOrderUnit(l.unit ? String(l.unit) : "ea"),
        unit_price: String(l.unit_price ?? "0.00"),
        configuration_json:
          l.configuration_json && typeof l.configuration_json === "object"
            ? (l.configuration_json as Record<string, unknown>)
            : null,
        configured_sku: l.configured_sku ? String(l.configured_sku) : null,
        configured_file_id: l.configured_file_id ? String(l.configured_file_id) : null,
        is_configured_mto: Boolean(l.is_configured_mto),
        configured_bom_json:
          l.configured_bom_json && typeof l.configured_bom_json === "object"
            ? (l.configured_bom_json as Record<string, unknown>)
            : null,
        configured_routing_json:
          l.configured_routing_json && typeof l.configured_routing_json === "object"
            ? (l.configured_routing_json as Record<string, unknown>)
            : null,
      }));

      const isQtyBreak =
        q.mode === "mutually_exclusive_qty_breaks" ||
        (qtyOptions.length > 0 && lines.length === 0);

      let totalDisplay = "—";
      if (isQtyBreak && qtyOptions.length > 0) {
        totalDisplay = `${qtyOptions.length} qty option${qtyOptions.length === 1 ? "" : "s"}`;
      } else if (lines.length > 0) {
        const sum = lines.reduce(
          (acc, l) => acc + parseDecimal(l.qty) * parseDecimal(l.unit_price),
          0,
        );
        totalDisplay = formatMoney(sum);
      }

      const isMirroredEstimate = qId.toUpperCase().startsWith("EST-");
      byId.set(qId, {
        id: qId,
        source: isMirroredEstimate ? "books_estimate" : "sales_quote",
        customerId: qCustId,
        customerName: resolveCustomerName(qCustId),
        title: qTitle,
        date: String(q.quote_date ?? ""),
        validUntil: q.valid_until ? String(q.valid_until) : undefined,
        mode: isQtyBreak ? "mutually_exclusive_qty_breaks" : "standard_lines",
        status: qStatus,
        totalDisplay,
        convertedSoId: q.converted_so_id ? String(q.converted_so_id) : undefined,
        qtyOptions,
        lines,
        notes: q.notes ? String(q.notes) : undefined,
      });
    }

    // Merge any Books Estimates not yet in MasterStore
    const rawBooks = booksEstimatesQuery.data;
    const estList: Array<Record<string, unknown>> = Array.isArray(rawBooks)
      ? (rawBooks as Array<Record<string, unknown>>)
      : rawBooks &&
          typeof rawBooks === "object" &&
          Array.isArray((rawBooks as Record<string, unknown>).estimates)
        ? ((rawBooks as Record<string, unknown>).estimates as Array<Record<string, unknown>>)
        : [];

    for (let i = 0; i < estList.length; i++) {
      const est = estList[i];
      const estId = String(est.estimate_id ?? est.id ?? `EST-${i + 1}`);
      if (byId.has(estId)) continue;
      const cid = String(est.customer_id ?? "");
      const cname = String(est.customer_name ?? resolveCustomerName(cid));
      const rawEstLines = Array.isArray(est.lines)
        ? (est.lines as Array<Record<string, unknown>>)
        : [];
      const lines = rawEstLines.map((l, idx) => ({
        line_no: (idx + 1) * 10,
        item_id: l.part_id ? String(l.part_id) : undefined,
        description: String(l.description ?? ""),
        qty: String(l.quantity ?? "1"),
        unit: "ea",
        unit_price: String(l.unit_price ?? "0.00"),
      }));
      const estRawStatus = String(est.status ?? "open").trim() || "open";
      const estLower = estRawStatus.toLowerCase();
      const estValidUntil = est.valid_until ? String(est.valid_until).trim() : undefined;
      const estConverted = estLower === "converted";
      const estExpired =
        !estConverted &&
        estLower !== "superseded" &&
        estLower !== "declined" &&
        (estLower === "expired" || isIsoDateStrictlyBefore(estValidUntil, todayIso));
      byId.set(estId, {
        id: estId,
        source: "books_estimate",
        customerId: cid,
        customerName: cname,
        title: lines[0]?.description || `Books Estimate ${estId}`,
        date: String(est.date ?? ""),
        validUntil: estValidUntil,
        mode: "standard_lines",
        status: estExpired ? "expired" : estRawStatus,
        totalDisplay: formatMoney(String(est.total ?? est.subtotal ?? "0")),
        qtyOptions: [],
        lines,
      });
    }

    return Array.from(byId.values());
  }, [quotesQuery.data, booksEstimatesQuery.data, customerMap]);

  // Never auto-open the global Properties Inspector on mount; only sync if already open for this order.
  useEffect(() => {
    if (subtab !== "orders" || !orderDrawerOpen || !activeSelectedOrder || !activeDiagnostics) return;
    if (activeDiagnostics.order?.id !== activeSelectedOrder.id) return;
  }, [subtab, orderDrawerOpen, activeSelectedOrder?.id, activeDiagnostics]);

  // Sync Properties Inspector when a quote is focused via ⌘K or Customer 360 jump
  useEffect(() => {
    if (subtab !== "quotes" || !focusedQuoteId) return;
    const q = unifiedQuotes.find((row) => row.id === focusedQuoteId);
    if (!q) return;
    const alreadyConverted =
      q.status.toLowerCase() === "converted" || Boolean(q.convertedSoId);
    inspect({
      id: q.id,
      kind: q.source === "books_estimate" ? "Customer Estimate" : "Sales Quote",
      area: "operations",
      title: q.title,
      subtitle: q.customerName,
      status: {
        label: formatQuoteStatusDisplay(q.status),
        tone: quoteInspectorTone(q.status, alreadyConverted),
      },
      deepLink: `bomcad://${activeTenant}/operations/sales/quotes/${q.id}`,
      sections: [
        {
          title: "Quote Details",
          items: [
            { label: "Customer", value: q.customerName },
            { label: "Quote Date", value: q.date || "—", mono: true },
            { label: "Valid Until", value: q.validUntil || "—", mono: true },
            { label: "Pricing", value: q.totalDisplay, mono: true },
            ...(q.convertedSoId
              ? [{ label: "Linked Sales Order", value: q.convertedSoId, mono: true }]
              : []),
          ],
        },
      ],
    });
  }, [subtab, focusedQuoteId, unifiedQuotes, activeTenant, inspect]);

  const handleAwardQuote = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!awardQuoteTarget || !isLiveServerConnected) return;
    const latestQuote = unifiedQuotes.find((row) => row.id === awardQuoteTarget.id);
    const awardBlockReason = getQuoteAwardBlockReason(
      latestQuote ?? awardQuoteTarget,
      todayIsoDate(),
    );
    if (awardBlockReason) {
      pushToast({
        tone: "warn",
        title: `Cannot award ${awardQuoteTarget.id}`,
        detail: awardBlockReason,
      });
      setAwardQuoteTarget(null);
      return;
    }

    setSubmittingAward(true);
    try {
      let createdSoId = "";
      let createdWoId = "";
      let createdWoStatus = "";

      const isMasterPersisted = (quotesQuery.data?.quotes ?? []).some(
        (q) => String(q.id ?? "") === awardQuoteTarget.id,
      );
      const effectiveDepositPct =
        canPostDeposit && awardDepositPct.trim() && parseDecimal(awardDepositPct) > 0
          ? awardDepositPct.trim()
          : undefined;

      if (isMasterPersisted) {
        const res = await bomcadApi.awardSalesQuote(activeTenant, awardQuoteTarget.id, {
          selected_qty:
            awardQuoteTarget.mode === "mutually_exclusive_qty_breaks"
              ? awardSelectedQty
              : awardQuoteTarget.lines[0]?.qty || "1",
          part_id:
            awardQuoteTarget.mode === "mutually_exclusive_qty_breaks"
              ? partId.trim() || undefined
              : undefined,
          customer_po: awardCustomerPo.trim() || undefined,
          create_work_order: awardCreateWo,
          ...(effectiveDepositPct ? { deposit_pct: effectiveDepositPct } : {}),
        });
        createdSoId = String(
          res.sales_order_id ??
            (res.sales_order_record as Record<string, unknown> | undefined)?.id ??
            (res.sales_order as Record<string, unknown> | undefined)?.id ??
            "",
        );
        const woRecord = res.work_order as Record<string, unknown> | undefined;
        createdWoId = String(res.work_order_id ?? woRecord?.id ?? "");
        createdWoStatus = String(woRecord?.status ?? "").toLowerCase();
      } else {
        // Books-only estimate not yet mirrored: route through backend estimate converter so catalog service SKUs are auto-ensured
        const custObj = customerMap.get(awardQuoteTarget.customerId);
        const today = todayIsoDate();
        const plantId = livePlants[0]?.data?.plant_id ?? livePlants[0]?.id ?? undefined;
        const converted = await bomcadApi.convertBooksEstimateToSalesOrder(
          activeTenant,
          awardQuoteTarget.id,
          {
            company: activeCompany,
            plant: plantId,
            customer_id: awardQuoteTarget.customerId || undefined,
            customer_name: custObj?.name || undefined,
            requested_ship_date: addDaysIso(today, 14),
            customer_po: awardCustomerPo.trim() || awardQuoteTarget.id,
            lines: awardQuoteTarget.lines.map((l) => {
              const rawSku = l.item_id?.trim() ?? "";
              return {
                item_id: rawSku && rawSku.toUpperCase() !== "SERVICE" ? rawSku : undefined,
                description: l.description || awardQuoteTarget.title,
                qty: l.qty || "1",
                unit_price: parseDecimal(l.unit_price).toFixed(2),
              };
            }),
          },
        );
        createdSoId = converted.sales_order?.id || "";
      }

      await Promise.all([
        queryClient.invalidateQueries({ queryKey: ["sales-quotes", activeTenant] }),
        queryClient.invalidateQueries({ queryKey: ["master-quotes", activeTenant] }),
        queryClient.invalidateQueries({ queryKey: ["books-estimates", activeTenant] }),
        queryClient.invalidateQueries({ queryKey: ["master-sales-orders", activeTenant] }),
        queryClient.invalidateQueries({ queryKey: ["sales-orders-readiness", activeTenant] }),
        queryClient.invalidateQueries({ queryKey: ["master-work-orders", activeTenant] }),
        queryClient.invalidateQueries({ queryKey: ["master-items", activeTenant] }),
        queryClient.invalidateQueries({ queryKey: ["overview", activeTenant] }),
      ]);

      const woToastSegment = createdWoId
        ? createdWoStatus === "planned"
          ? `Created Planned Work Order ${createdWoId} (ready for Production release)`
          : `Released Work Order ${createdWoId}`
        : "";

      pushToast({
        tone: "ok",
        title: `Converted ${awardQuoteTarget.id} to Sales Order${createdSoId ? ` ${createdSoId}` : ""}`,
        detail: [
          woToastSegment,
          awardCustomerPo.trim() ? `PO ${awardCustomerPo.trim()}` : "",
          isMasterPersisted && effectiveDepositPct ? `${effectiveDepositPct}% deposit` : "",
        ]
          .filter(Boolean)
          .join(" · "),
      });
      setAwardQuoteTarget(null);
      if (createdSoId) {
        setSelectedSoId(createdSoId);
        setSubtab("orders");
      }
    } catch (err) {
      reportApiError(`Award quote ${awardQuoteTarget.id}`, err);
    } finally {
      setSubmittingAward(false);
    }
  };

  // --------------------------------------------------------------------------
  // Tab 3: 3D Variant Configurator Logic
  // --------------------------------------------------------------------------
  const configuratorFamilies = useMemo(
    () => configuratorFamiliesQuery.data?.families ?? [],
    [configuratorFamiliesQuery.data],
  );

  useEffect(() => {
    if (configuratorFamilies.length === 0) return;
    if (!selectedFamilyId || !configuratorFamilies.some((f) => f.family_id === selectedFamilyId)) {
      const first = configuratorFamilies[0];
      setSelectedFamilyId(first.family_id);
      setConfigSelections(buildInitialSelections(first));
      setConfigResult(null);
    }
  }, [configuratorFamilies, selectedFamilyId]);

  useEffect(() => {
    if (rescueModal?.mode !== "reconfigure" || configuratorFamilies.length === 0) return;
    const cfg = (rescueModal.line.configuration_json ?? {}) as Record<string, unknown>;
    const explicitFam =
      typeof cfg.family_id === "string"
        ? cfg.family_id
        : typeof cfg.family_code === "string"
          ? cfg.family_code
          : rescueFamilyId;
    const matched =
      configuratorFamilies.find((f) => f.family_id.toUpperCase() === explicitFam.toUpperCase()) ??
      configuratorFamilies.find((f) => {
        const sku = (rescueModal.line.configured_sku || rescueModal.line.item_id || "").toUpperCase();
        return sku.startsWith(`${f.family_id.toUpperCase()}-`) || sku === f.family_id.toUpperCase();
      }) ??
      configuratorFamilies[0];
    if (!matched) return;
    if (!rescueFamilyId) setRescueFamilyId(matched.family_id);
    if (Object.keys(rescueSelections).length === 0) {
      const defaults = buildInitialSelections(matched);
      const existingSel =
        (cfg.selections && typeof cfg.selections === "object"
          ? (cfg.selections as Record<string, unknown>)
          : cfg.options && typeof cfg.options === "object"
            ? (cfg.options as Record<string, unknown>)
            : cfg) ?? {};
      const merged: Record<string, string | number | boolean> = { ...defaults };
      for (const [k, v] of Object.entries(existingSel)) {
        if (k in defaults) {
          if (typeof defaults[k] === "boolean") merged[k] = Boolean(v);
          else if (typeof defaults[k] === "number") merged[k] = Number(v) || 0;
          else merged[k] = unwrapCharValue(v);
        }
      }
      setRescueSelections(merged);
    }
  }, [rescueModal, configuratorFamilies, rescueFamilyId, rescueSelections]);

  const activeFamily = useMemo(
    () => configuratorFamilies.find((f) => f.family_id === selectedFamilyId) ?? null,
    [configuratorFamilies, selectedFamilyId],
  );

  const parsedFamilyCharacteristics = useMemo(
    () => (activeFamily?.characteristics ?? []).map(parseCharacteristicDef),
    [activeFamily],
  );

  // Live interactive domain pruning whenever an option changes
  const configSelectionsKey = useMemo(
    () => JSON.stringify(configSelections),
    [configSelections],
  );

  const configuratorDomainsQuery = useQuery({
    queryKey: ["configurator-domains", activeTenant, activeCompany, activeFamily?.family_id, configSelectionsKey],
    queryFn: () =>
      bomcadApi.getConfiguratorDomains(activeTenant, {
        company: activeCompany,
        family_id: activeFamily!.family_id,
        selections: configSelections,
      }),
    enabled:
      liveAuthenticated &&
      subtab === "configurator" &&
      Boolean(activeFamily?.family_id) &&
      Object.keys(configSelections).length > 0,
    retry: false,
    staleTime: 10_000,
  });

  const prunedByCharacteristic = useMemo(() => {
    const map = new Map<string, Map<string, { ruleId: string; reason: string }>>();
    const data = configuratorDomainsQuery.data;
    if (!data) return map;
    for (const p of data.pruned_options ?? []) {
      const valStr = unwrapCharValue(p.value);
      let inner = map.get(p.characteristic);
      if (!inner) {
        inner = new Map();
        map.set(p.characteristic, inner);
      }
      inner.set(valStr, { ruleId: p.rule_id, reason: p.reason });
    }
    return map;
  }, [configuratorDomainsQuery.data]);

  const handleSelectFamily = (famId: string) => {
    setSelectedFamilyId(famId);
    const fam = configuratorFamilies.find((f) => f.family_id === famId);
    if (fam) {
      setConfigSelections(buildInitialSelections(fam));
    }
    setConfigResult(null);
    setSelectedConfigSolid(null);
    setSavedConfigQuote(null);
  };

  const handleRunConfigurator = async (opts?: {
    silent?: boolean;
    overrideFamily?: ConfiguratorFamilyInfo;
    overrideSelections?: Record<string, string | number | boolean>;
    overrideCustomerId?: string;
  }) => {
    const family = opts?.overrideFamily ?? activeFamily;
    if (!family) return;
    if (!isLiveServerConnected) {
      if (!opts?.silent) {
        pushToast({
          tone: "info",
          title: "Connect to your workspace to run 3D variant configuration",
        });
      }
      return;
    }
    const isExplicit = !opts?.silent;
    const reqSeq = ++configuratorReqSeqRef.current;
    const selectionsToUse = opts?.overrideSelections ?? configSelections;
    const customerIdToUse =
      opts?.overrideCustomerId !== undefined ? opts.overrideCustomerId : configCustomerId;
    setConfiguringVariant(true);
    try {
      const res = await bomcadApi.configureVariant(activeTenant, {
        company: activeCompany,
        family_id: family.family_id,
        selections: selectionsToUse,
        qty: Math.max(1, configQty),
        customer_id: customerIdToUse || undefined,
      });
      if (
        !isMountedRef.current ||
        reqSeq !== configuratorReqSeqRef.current ||
        subtabRef.current !== "configurator"
      ) {
        if (opts?.silent) {
          autoConfiguredFamilyRef.current = null;
        }
        return;
      }
      setConfigResult(res);
      setSelectedConfigSolid(null);

      if (isExplicit) {
        if (res.status === "verified") {
          pushToast({
            tone: "ok",
            title: `3D Fit Verified — ${res.configured_sku ?? family.family_id}`,
            detail: `${fmtCcy(res.unit_price, res.currency)} / ea · ${res.lead_days ?? "—"} day lead time`,
          });
        } else if (res.status === "blocked_by_geometry") {
          pushToast({
            tone: "warn",
            title: "3D fit check found interference or clearance issues",
            detail: "Review the fit findings below and adjust options before ordering.",
          });
        } else {
          pushToast({
            tone: "warn",
            title: "Option combination is not allowed by product rules",
            detail: res.error ?? "Review the rule messages below and adjust selections.",
          });
        }

        inspect({
          id: res.configured_sku ?? family.family_id,
          kind: "3D Configured Variant",
          area: "operations",
          title: `${family.name} (${res.configured_sku ?? "Unverified"})`,
          status:
            res.status === "verified"
              ? { label: "3D Fit Verified", tone: "green" }
              : res.status === "blocked_by_geometry"
                ? { label: "3D Fit Issue", tone: "red" }
                : { label: "Rule Conflict", tone: "amber" },
          deepLink: `bomcad://${activeTenant}/operations/sales/configurator/${family.family_id}`,
          sections: [
            {
              title: "Configuration Pricing & Delivery",
              items: [
                { label: "SKU", value: res.configured_sku ?? "—", mono: true },
                { label: "Unit Price", value: res.unit_price ? fmtCcy(res.unit_price, res.currency) : "—", mono: true },
                { label: "Extended Price", value: res.extended_price ? fmtCcy(res.extended_price, res.currency) : "—", mono: true },
                { label: "Gross Margin", value: res.margin_pct ? `${parseDecimal(res.margin_pct).toFixed(1)}%` : "—", mono: true },
                { label: "Lead Time", value: res.lead_days != null ? `${res.lead_days} days` : "—", mono: true },
                {
                  label: "3D Geometry",
                  value:
                    res.solid_count != null
                      ? `${res.solid_count} solids · ${res.triangle_count ?? 0} triangles`
                      : "Not generated",
                },
              ],
            },
          ],
        });
      }
    } catch (err) {
      if (
        isExplicit &&
        isMountedRef.current &&
        reqSeq === configuratorReqSeqRef.current &&
        subtabRef.current === "configurator"
      ) {
        reportApiError("Configure 3D variant", err);
      }
    } finally {
      if (isMountedRef.current && reqSeq === configuratorReqSeqRef.current) {
        setConfiguringVariant(false);
      }
    }
  };

  // Auto-run default 3D render once per family when opening the 3D Configurator tab
  useEffect(() => {
    if (
      subtab !== "configurator" ||
      !isLiveServerConnected ||
      !liveAuthenticated ||
      !activeFamily ||
      configResult !== null ||
      configuringVariant
    ) {
      return;
    }
    const runKey = `${activeTenant}|${activeCompany}|${activeFamily.family_id}`;
    if (autoConfiguredFamilyRef.current === runKey) return;
    autoConfiguredFamilyRef.current = runKey;
    const selectionsToRun =
      Object.keys(configSelections).length > 0
        ? configSelections
        : buildInitialSelections(activeFamily);
    void handleRunConfigurator({
      silent: true,
      overrideFamily: activeFamily,
      overrideSelections: selectionsToRun,
    });
  }, [
    subtab,
    isLiveServerConnected,
    liveAuthenticated,
    activeTenant,
    activeCompany,
    activeFamily,
    configResult,
    configuringVariant,
    configSelections,
  ]);

  const handleCreateOrderFromConfig = () => {
    if (!configResult || !configResult.configured_sku) return;
    setEditingOrderEntry(null);
    setSoPrefill({
      customerId: configResult.customer_id ?? configCustomerId ?? undefined,
      currency: configResult.currency || "USD",
      requestedDate:
        configResult.lead_days != null
          ? addDaysIso(todayIsoDate(), Math.max(1, configResult.lead_days))
          : undefined,
      lines: [
        {
          item_id: configResult.configured_sku,
          description: `${activeFamily?.name ?? configResult.family_id} — Configured (${configResult.configured_sku})`,
          qty_ordered: String(Math.max(1, configQty)),
          unit: "ea",
          unit_price: configResult.unit_price ?? "0.00",
          configuration_json: {
            family_id: configResult.family_id,
            selections: configSelections,
            ...(configResult.configuration ?? {}),
          },
          configured_sku: configResult.configured_sku,
          configured_file_id: configResult.file_id ?? null,
          is_configured_mto: true,
          configured_bom_json: configResult.bom ?? null,
          configured_routing_json: configResult.routing ?? null,
        },
      ],
    });
    setSoModalOpen(true);
  };

  const handleSaveConfigAsQuote = async () => {
    if (!configResult || !configResult.configured_sku || !isLiveServerConnected) return;
    const custId =
      configResult.customer_id ||
      configCustomerId ||
      liveCustomers[0]?.id ||
      "CUST-01";
    const today = todayIsoDate();
    const qty = Math.max(1, configQty);
    const unitPriceNum = parseDecimal(configResult.unit_price ?? "0");
    const extPriceNum = unitPriceNum * qty;
    const quoteId = `QTE-CFG-${Date.now().toString().slice(-5)}`;
    const selSummary = Object.entries(configSelections)
      .map(([k, v]) => `${k}=${String(v)}`)
      .join(", ");

    setSavingConfigQuote(true);
    try {
      const res = await bomcadApi.createSalesQuote(activeTenant, {
        id: quoteId,
        company: activeCompany,
        customer_id: custId,
        title: `${activeFamily?.name ?? configResult.family_id} (${configResult.configured_sku})`,
        quote_date: today,
        valid_until: addDaysIso(today, 30),
        mode: "standard_lines",
        lines: [
          {
            line_no: 10,
            item_id: configResult.configured_sku,
            description: `${activeFamily?.name ?? configResult.family_id} — ${configResult.configured_sku}`,
            qty: String(qty),
            unit: "ea",
            unit_price: unitPriceNum.toFixed(2),
            line_total: extPriceNum.toFixed(2),
            taxable: true,
            configuration_json: {
              family_id: configResult.family_id,
              selections: configSelections,
              ...(configResult.configuration ?? {}),
            },
            configured_sku: configResult.configured_sku,
            configured_file_id: configResult.file_id ?? null,
            is_configured_mto: true,
            configured_bom_json: configResult.bom ?? null,
            configured_routing_json: configResult.routing ?? null,
          },
        ],
        notes: `Configured 3D Variant · Lead ${configResult.lead_days ?? "—"}d · Options: ${selSummary}`,
      });
      const savedId = String(
        (res.quote as Record<string, unknown> | undefined)?.id ?? res.id ?? quoteId,
      );
      await queryClient.invalidateQueries({ queryKey: ["sales-quotes", activeTenant] });
      setSavedConfigQuote({ quoteId: savedId, sku: configResult.configured_sku });
      pushToast({
        tone: "ok",
        title: `Saved Configured Quote ${savedId}`,
        detail: `${configResult.configured_sku} · ${fmtCcy(extPriceNum, configResult.currency)} ready for PDF export or award.`,
      });
    } catch (err) {
      reportApiError("Save configured quote", err);
    } finally {
      setSavingConfigQuote(false);
    }
  };

  const handleRequestConfigEtoEco = () => {
    if (!configResult || !activeFamily) return;
    const findings = (configResult.violations ?? [])
      .map(
        (v) =>
          `${String(v.name ?? v.rule_id ?? "Issue")}: ${String(v.summary ?? v.explanation ?? "")}${
            v.recommendation ? ` (Recommendation: ${String(v.recommendation)})` : ""
          }`,
      )
      .join(" | ");
    const selSummary = Object.entries(configSelections)
      .map(([k, v]) => `${k}=${String(v)}`)
      .join(", ");
    const part = configResult.configured_sku || activeFamily.family_id;
    const title = `ETO Engineering Exception — ${activeFamily.name} (${part})`;
    const reason = [
      `3D Configurator blocked variant (${formatStatusLabel(configResult.status)}).`,
      `Selections: ${selSummary}.`,
      findings ? `Findings: ${findings}` : configResult.error || "",
    ]
      .filter(Boolean)
      .join(" ");
    setEcoRequestTarget({
      customerId: configCustomerId || undefined,
      partId: part,
      beforeFileId: configResult.file_id ?? undefined,
      title,
      reason,
    });
    setEcoPartId(part);
    setEcoFromRev(activeFamily.revision || "A");
    setEcoToRev("ETO-1");
    setEcoTitle(title);
    setEcoReason(reason);
  };

  // --------------------------------------------------------------------------
  // SAP SD sandbox state and handlers
  // --------------------------------------------------------------------------
  const hanaOrders = useMemo<LiveHanaOrderView[]>(() => {
    if (!isLiveServerConnected) return mapOfflineBkqOrders(BKQ_SALES_ORDERS);
    return extractLiveHanaSalesOrders(hanaSalesQuery.data);
  }, [hanaSalesQuery.data, isLiveServerConnected]);

  const selectedHanaOrder = useMemo<LiveHanaOrderView | undefined>(
    () => hanaOrders.find((o) => o.vbeln === selectedOrderId) ?? hanaOrders[0],
    [hanaOrders, selectedOrderId],
  );

  // Sync selectedHanaLinePosnr to the order's first line whenever switching orders
  useEffect(() => {
    if (!selectedHanaOrder || selectedHanaOrder.lines.length === 0) return;
    if (!selectedHanaOrder.lines.some((l) => l.posnr === selectedHanaLinePosnr)) {
      setSelectedHanaLinePosnr(selectedHanaOrder.lines[0].posnr);
    }
  }, [selectedHanaOrder, selectedHanaLinePosnr]);

  const activeHanaLine = useMemo<LiveHanaOrderLine | undefined>(() => {
    if (!selectedHanaOrder) return undefined;
    return (
      selectedHanaOrder.lines.find((l) => l.posnr === selectedHanaLinePosnr) ??
      selectedHanaOrder.lines[0]
    );
  }, [selectedHanaOrder, selectedHanaLinePosnr]);

  const activeHanaWaterfall = activeHanaLine?.pricingWaterfall ?? selectedHanaOrder?.pricingWaterfall ?? [];
  const activeHanaVprsCost = activeHanaLine?.vprsCost ?? (activeHanaLine?.posnr === selectedHanaOrder?.lines[0]?.posnr ? selectedHanaOrder?.vprsCost : undefined);
  const activeHanaMarginAmount = activeHanaLine?.marginAmount ?? (activeHanaLine?.posnr === selectedHanaOrder?.lines[0]?.posnr ? selectedHanaOrder?.marginAmount : undefined);
  const activeHanaMarginPct = activeHanaLine?.marginPct ?? (activeHanaLine?.posnr === selectedHanaOrder?.lines[0]?.posnr ? selectedHanaOrder?.marginPct : undefined);

  const isCreditReleased = (order: LiveHanaOrderView): boolean =>
    order.creditReleased ||
    order.cmgst === "A" ||
    order.cmgst === "D" ||
    hanaCreditReleasedOrders.includes(order.vbeln);

  const handleSimulateRelease = async (order: LiveHanaOrderView) => {
    setReleasingId(order.vbeln);
    try {
      let remainingBlocks: string[] = [];
      let afterDeliveryEligible = false;

      if (isLiveServerConnected) {
        const resp = await bomcadApi.simulateHanaCreditRelease(activeTenant, order.vbeln, {
          release: true,
          note: `Sandbox credit hold release for SO ${order.vbeln}`,
        });
        simulateHanaOrderReleasePreview(
          order.vbeln,
          `Simulated UKM Credit Hold release on SO ${order.vbeln} (${order.customerName})`,
        );
        await queryClient.invalidateQueries({ queryKey: ["hana-sales-orders", activeTenant] });
        await queryClient.invalidateQueries({ queryKey: ["hana-compare-source", activeTenant] });

        const sim = (resp?.simulation && typeof resp.simulation === "object"
          ? (resp.simulation as Record<string, unknown>)
          : resp) as Record<string, unknown> | undefined;

        remainingBlocks = Array.isArray(sim?.remaining_blocks)
          ? (sim.remaining_blocks as unknown[]).map((b) => String(b)).filter(Boolean)
          : [];
        afterDeliveryEligible =
          typeof sim?.after_delivery_eligible === "boolean"
            ? sim.after_delivery_eligible
            : remainingBlocks.length === 0 && !order.lifsk;
      } else {
        simulateHanaOrderReleasePreview(
          order.vbeln,
          `Simulated UKM Credit Hold release on SO ${order.vbeln} (${order.customerName})`,
        );
        if (order.lifsk) remainingBlocks.push(`Header Delivery Block LIFSK=${order.lifsk}`);
        for (const l of order.lines) {
          if (l.deliveryBlock) remainingBlocks.push(`Line ${l.posnr} ${l.deliveryBlock}`);
        }
        if (order.faksk) remainingBlocks.push(`Header Billing Block FAKSK=${order.faksk}`);
        afterDeliveryEligible = !order.lifsk && remainingBlocks.length === 0;
      }

      // Show green delivery-ready message only when no other blocks remain
      if (afterDeliveryEligible && remainingBlocks.length === 0) {
        pushToast({
          tone: "ok",
          title: `Credit hold released in sandbox for SO ${order.vbeln} — ready for delivery`,
          detail: "All holds cleared · 1 local sandbox delta recorded (read-only vs. HANA).",
        });
      } else {
        pushToast({
          tone: "warn",
          title: `Credit hold released for SO ${order.vbeln}, but other blocks remain`,
          detail: `Not yet delivery-eligible. Remaining blocks: ${
            remainingBlocks.length > 0 ? remainingBlocks.join(" · ") : "Delivery/billing hold still active"
          } (1 local sandbox delta recorded, read-only vs. HANA).`,
        });
      }
    } catch (err) {
      reportApiError(`Simulate credit release on SO ${order.vbeln}`, err);
    } finally {
      setReleasingId(null);
    }
  };

  const inspectHanaOrderLine = (order: LiveHanaOrderView, posnr: string) => {
    setSelectedHanaLinePosnr(posnr);
    const line = order.lines.find((l) => l.posnr === posnr) ?? order.lines[0];
    if (!line) return;

    const lineWaterfall = line.pricingWaterfall ?? order.pricingWaterfall;
    const lineVprs = line.vprsCost;
    const lineMarginAmt = line.marginAmount;
    const lineMarginPct = line.marginPct;

    const zzExtensions: Record<string, string> = {};
    if (order.zzEndUseProject) zzExtensions.ZZ_END_USE_PROJECT = order.zzEndUseProject;
    if (line.zzTagNo) zzExtensions.ZZ_TAG_NO = line.zzTagNo;
    if (line.cuobj) zzExtensions.CUOBJ = line.cuobj;
    if (line.rejectionCode) zzExtensions.VBAP_ABGRU = line.rejectionCode;

    inspect({
      id: `${order.vbeln}/${line.posnr}`,
      kind: `SAP SD · ${order.auart === "RE" ? "Return Order" : "Sales Order"} Line`,
      area: "operations",
      title: `${line.matnr} — ${line.description}`,
      status: {
        label: line.rejectionCode
          ? `Rejected (${line.rejectionCode})`
          : isCreditReleased(order)
            ? "Credit Released (Sandbox)"
            : order.creditBlocked
              ? "Credit Blocked"
              : order.auart === "RE"
                ? "Return (651)"
                : "Open",
        tone: line.rejectionCode
          ? "neutral"
          : isCreditReleased(order)
            ? "green"
            : order.creditBlocked
              ? "red"
              : "teal",
      },
      deepLink: `bomcad://${activeTenant}/operations/sales/hana/${order.vbeln}/${line.posnr}`,
      hanaLineageRef: isLiveServerConnected ? { entity: "sales_order", id: order.vbeln } : undefined,
      sapLineage: {
        sourceTable: "VBAK / VBAP / PRCD_ELEMENTS",
        sapKey: `${order.vbeln}/${line.posnr} · KNUMV ${order.knumv}`,
        mandt: isLiveServerConnected ? hanaMeta.mandt || "—" : "100",
        scalingNote: lineVprs
          ? `Line Net ${line.netValue} · VPRS ${lineVprs} · Margin ${lineMarginPct ?? "—"}`
          : `Line Net ${line.netValue} · VKORG ${order.vkorg} · ${order.currency}`,
        rawColumnCount: 148,
        zzExtensions:
          Object.keys(zzExtensions).length > 0
            ? zzExtensions
            : { KNUMV: order.knumv, VKORG: order.vkorg },
      },
      sections: [
        {
          title: `PRCD_ELEMENTS Waterfall — Line ${line.posnr}`,
          items: [
            ...lineWaterfall.map((step) => ({
              label: `${step.kschl} · ${step.label}${step.inactiveReason ? ` [Inactive ${step.inactiveReason}]` : ""}`,
              value: step.amount,
              mono: true,
              tone: step.inactiveReason
                ? ("neutral" as const)
                : step.isTotal
                  ? ("green" as const)
                  : step.statistical
                    ? ("orange" as const)
                    : undefined,
            })),
            ...(lineMarginPct
              ? [
                  {
                    label: "Contribution Margin",
                    value: `${lineMarginAmt ?? ""} (${lineMarginPct})`,
                    mono: true,
                    tone: "green" as const,
                  },
                ]
              : []),
          ],
        },
        {
          title: "Delivery, Credit & Schedule Status",
          items: [
            {
              label: "Ordered / Shipped / Open",
              value: `${line.orderedQty} / ${line.shippedQty} / ${line.openQty} ${line.unit}`,
              mono: true,
            },
            ...(order.creditOverLimit
              ? [
                  {
                    label: "UKMBP_CMS_SGM",
                    value: isCreditReleased(order)
                      ? "Released in Sandbox (Read-Only)"
                      : `${order.creditOverLimit} over ${order.creditLimit ?? ""}`,
                    mono: true,
                    tone: isCreditReleased(order) ? ("green" as const) : ("red" as const),
                  },
                ]
              : []),
            ...(order.lifsk ? [{ label: "Delivery Block (LIFSK)", value: order.lifsk, mono: true }] : []),
            ...(order.faksk ? [{ label: "Billing Block (FAKSK)", value: order.faksk, mono: true }] : []),
          ],
        },
      ],
    });
  };

  const inspectVbfaNode = (order: LiveHanaOrderView, hop: LiveVbfaHop) => {
    setSelectedVbfaDoc(hop.docNumber);
    inspect({
      id: hop.docNumber,
      kind: `VBFA Hop ${hop.seq} · ${hop.docType}`,
      area: "operations",
      title: `${hop.docType} ${hop.docNumber} (VBTYP ${hop.vbtyp})`,
      status: {
        label: hop.status,
        tone: hop.status.toLowerCase().includes("block") ? "red" : "teal",
      },
      deepLink: `bomcad://${activeTenant}/operations/sales/vbfa/${order.vbeln}/${hop.docNumber}`,
      hanaLineageRef: isLiveServerConnected ? { entity: "sales_order", id: order.vbeln } : undefined,
      sapLineage: {
        sourceTable: `VBFA / ${hop.table}`,
        sapKey: `${order.vbeln} → ${hop.docNumber} (VBTYP ${hop.vbtyp})`,
        mandt: isLiveServerConnected ? hanaMeta.mandt || "—" : "100",
        zzExtensions: {
          ...(order.zzEndUseProject ? { ZZ_END_USE_PROJECT: order.zzEndUseProject } : {}),
          ...(order.kmatConfig?.zzTagNo ? { ZZ_TAG_NO: order.kmatConfig.zzTagNo } : {}),
          VBFA_HOP: `${hop.seq} of ${order.vbfaFlow.length}`,
        },
      },
      sections: [
        {
          title: "Document Flow Node",
          items: [
            { label: "Document Number", value: hop.docNumber, mono: true },
            { label: "VBTYP Category", value: hop.vbtyp, mono: true },
            { label: "SAP Table", value: hop.table, mono: true },
            { label: "Status", value: hop.status },
            { label: "Detail", value: hop.detail },
          ],
        },
      ],
    });
  };

  // ==========================================================================
  // Render
  // ==========================================================================
  return (
    <>
      {subtab === "escalations" ? (
        <div className="page-header" data-testid="escalations-page-header">
          <div
            className="page-header-left"
            style={{ flexDirection: "column", alignItems: "flex-start", gap: 2 }}
          >
            <h1 className="page-title">Escalations</h1>
            <p
              style={{
                margin: 0,
                fontSize: "var(--fs-sm, 12.5px)",
                color: "var(--ink-secondary, var(--text-muted))",
              }}
            >
              Cross-department holds, exceptions, and approval requests
            </p>
          </div>
          <div className="page-actions">
            <div className="inline-metric" data-testid="escalations-open-metric">
              <span>Open escalations</span>
              <strong className="num">{openEscalationsCount}</strong>
              {overdueEscalationsCount > 0 && (
                <span style={{ color: "var(--err-ink)" }}>
                  · {overdueEscalationsCount} overdue
                </span>
              )}
            </div>
            {canLogEscalation && (
              <button
                type="button"
                className="btn btn-primary"
                data-testid="escalations-header-new-btn"
                disabled={!isLiveServerConnected}
                onClick={() => openNewEscalationInHub(null)}
              >
                <Plus size={14} />
                <span>New Escalation</span>
              </button>
            )}
          </div>
        </div>
      ) : (
        <div className="page-header">
          <div className="page-header-left">
            <h1 className="page-title">Sales Orders</h1>
          </div>
          <div className="page-actions">
            <div className="inline-metric">
              <span>Open backlog ({orderKpis.openCount})</span>
              <strong className="num">
                {formatMoney(orderKpis.openValue, orderKpis.primaryCurrency)}
              </strong>
              {orderKpis.blockedCount > 0 && (
                <span style={{ color: "var(--err-ink)" }}>
                  · {orderKpis.blockedCount} blocked
                </span>
              )}
            </div>

            {subtab === "quotes" && quoteMode === "cnc" && (
              <>
                {isLiveServerConnected && (
                  <>
                    <button
                      type="button"
                      className="btn"
                      data-testid="evaluate-quote-matrix-btn"
                      disabled={evaluatingMatrix}
                      onClick={() => void handleEvaluateLiveMatrix()}
                    >
                      <Calculator size={13} />
                      <span>{evaluatingMatrix ? "Evaluating…" : "Evaluate Matrix"}</span>
                    </button>
                    {caps.can_write_sales && (
                      <button
                        type="button"
                        className="btn"
                        data-testid="save-quote-btn"
                        disabled={savingQuote}
                        onClick={() => void handleSaveCncQuote()}
                      >
                        <Save size={13} />
                        <span>{savingQuote ? "Saving…" : "Save Quote"}</span>
                      </button>
                    )}
                  </>
                )}
                <button
                  type="button"
                  className="btn"
                  data-testid="download-quote-pdf-btn"
                  onClick={() => void handleDownloadCncQuotePdf()}
                >
                  <Download size={13} />
                  <span>Quote PDF</span>
                </button>
              </>
            )}

            {subtab === "quotes" && quoteMode === "standard" && (
              <>
                {caps.can_write_sales && (
                  <button
                    type="button"
                    className="btn"
                    data-testid="save-standard-quote-btn"
                    disabled={savingStdQuote}
                    onClick={() => void handleSaveStandardQuote()}
                  >
                    <Save size={13} />
                    <span>{savingStdQuote ? "Saving…" : "Save Quote"}</span>
                  </button>
                )}
                <button
                  type="button"
                  className="btn"
                  data-testid="download-standard-quote-pdf-btn"
                  onClick={() => void handleDownloadStandardQuotePdf()}
                >
                  <Download size={13} />
                  <span>Quote PDF</span>
                </button>
              </>
            )}

            {caps.can_write_sales && (
              <button
                type="button"
                className="btn btn-primary"
                data-testid="new-sales-order-btn"
                onClick={() => {
                  setEditingOrderEntry(null);
                  setSoPrefill(null);
                  setSoModalOpen(true);
                }}
              >
                <Plus size={14} />
                <span>New Sales Order</span>
              </button>
            )}
          </div>
        </div>
      )}

      {/* Hairline Subtabs + Secondary Modal Actions */}
      <div className="subtabs sales-subtabs-bar">
        <div
          role="tablist"
          aria-label="Sales sections"
          className="sales-subtabs-list"
        >
          <button
            type="button"
            role="tab"
            aria-selected={subtab === "orders"}
            className={`subtab${subtab === "orders" ? " active" : ""}`}
            data-testid="sales-tab-orders"
            onClick={() => selectSubtab("orders")}
          >
            <span>Orders</span>
            <span className="tab-count">{salesOrderEntries.length}</span>
          </button>

          <button
            type="button"
            role="tab"
            aria-selected={subtab === "quotes"}
            className={`subtab${subtab === "quotes" ? " active" : ""}`}
            data-testid="sales-tab-quotes"
            onClick={() => selectSubtab("quotes")}
          >
            <span>Quotes</span>
            {unifiedQuotes.length > 0 && <span className="tab-count">{unifiedQuotes.length}</span>}
          </button>

          <button
            type="button"
            role="tab"
            aria-selected={subtab === "escalations"}
            className={`subtab${subtab === "escalations" ? " active" : ""}`}
            data-testid="sales-tab-escalations"
            onClick={() => selectSubtab("escalations")}
          >
            <span>Escalations</span>
            {openEscalationsCount > 0 && <span className="tab-count">{openEscalationsCount}</span>}
          </button>

          <button
            type="button"
            role="tab"
            aria-selected={subtab === "configurator"}
            className={`subtab${subtab === "configurator" ? " active" : ""}`}
            data-testid="sales-tab-configurator"
            onClick={() => selectSubtab("configurator")}
          >
            <span>Configurator</span>
          </button>

          <button
            type="button"
            role="tab"
            aria-selected={subtab === "customers"}
            className={`subtab${subtab === "customers" ? " active" : ""}`}
            data-testid="sales-tab-customers"
            onClick={() => selectSubtab("customers")}
          >
            <span>Customer 360</span>
            {liveCustomers.length > 0 && <span className="tab-count">{liveCustomers.length}</span>}
          </button>

          {profileConfig.showHanaTabs && (
            <button
              type="button"
              role="tab"
              aria-selected={subtab === "hana-sd"}
              className={`subtab${subtab === "hana-sd" ? " active" : ""}`}
              data-testid="sales-tab-hana"
              onClick={() => selectSubtab("hana-sd")}
            >
              <span>SAP SD Sandbox</span>
            </button>
          )}
        </div>

        {subtab !== "escalations" && (
          <div style={{ display: "flex", alignItems: "center", flexWrap: "wrap", gap: 6, paddingBottom: 6 }}>
            <button
              type="button"
              className="btn"
              style={{ minHeight: 26, padding: "2px 9px", fontSize: "12px" }}
              data-testid="sales-tab-atp"
              onClick={() => {
                setAtpInitial(
                  activeSelectedOrder?.lines?.[0]
                    ? {
                        partId: activeSelectedOrder.lines[0].item_id,
                        description: activeSelectedOrder.lines[0].description,
                        requestedPlant: resolveLineFulfillmentPlant(
                          activeSelectedOrder.lines[0],
                          activeSelectedOrder.plant_id,
                        ),
                        qtyRequested: activeSelectedOrder.lines[0].qty_ordered,
                        requestedDate: activeSelectedOrder.requested_date,
                        salesOrderId: activeSelectedOrder.id,
                      }
                    : null,
                );
                setAtpModalOpen(true);
              }}
            >
              <Calendar size={12} />
              <span>Check availability</span>
            </button>

            <button
              type="button"
              className="btn"
              style={{ minHeight: 26, padding: "2px 9px", fontSize: "12px" }}
              data-testid="sales-tab-price-lists"
              onClick={() => setPriceListsOpen(true)}
            >
              <Tag size={12} />
              <span>Price Lists</span>
            </button>
          </div>
        )}
      </div>

      {/* =====================================================================
       * TAB 1: SALES ORDERS (STRIPE + MERCURY EXCEPTION-FIRST WORKBENCH)
       * ===================================================================== */}
      {subtab === "orders" && (
        <div
          data-testid="sales-orders-panel"
          style={{ display: "flex", flexDirection: "column", gap: "var(--gap-sm)" }}
        >
          {/* Filter bar */}
          <div className="filter-bar">
            <div className="chip-group" role="group" aria-label="Filter orders">
              {(
                [
                  ["all", "All", orderFilterCounts.all],
                  ["blocked", "Blocked", orderFilterCounts.blocked],
                  ["needs_review", "Needs review", orderFilterCounts.needsReview],
                  ["ready", "Ready to ship", orderFilterCounts.ready],
                  ["closed", "Shipped", orderFilterCounts.closed],
                ] as const
              ).map(([key, label, count]) => (
                <button
                  key={key}
                  type="button"
                  className={`filter-chip${ordersFilter === key ? " active" : ""}`}
                  data-testid={`orders-filter-${key}`}
                  onClick={() => setOrdersFilter(key)}
                >
                  <span>{label}</span>
                  {(key === "all" || count > 0) && (
                    <span className="num cell-muted">{count}</span>
                  )}
                </button>
              ))}
            </div>

            <div style={{ display: "flex", alignItems: "center", gap: 8, flexWrap: "wrap" }}>
              <label className="table-search">
                <Search size={13} />
                <input
                  type="text"
                  value={ordersSearch}
                  onChange={(e) => setOrdersSearch(e.target.value)}
                  placeholder="Filter order, customer, PO"
                  aria-label="Search sales orders"
                />
              </label>

              <select
                className="select inline-select"
                aria-label="Filter by department"
                data-testid="orders-dept-filter"
                value={ordersDeptFilter}
                onChange={(e) => setOrdersDeptFilter(e.target.value)}
              >
                <option value="all">Dept: All</option>
                <option value="Sales">Dept: Sales</option>
                <option value="Finance">Dept: Finance</option>
                <option value="Operations">Dept: Operations</option>
                <option value="Engineering">Dept: Engineering</option>
                <option value="Pricing">Dept: Pricing</option>
                <option value="Master Data">Dept: Master Data</option>
                <option value="Quality">Dept: Quality</option>
              </select>

              {livePlants.length > 1 && (
                <select
                  className="select inline-select"
                  aria-label="Filter by plant"
                  value={ordersPlantFilter}
                  onChange={(e) => setOrdersPlantFilter(e.target.value)}
                >
                  <option value="all">Plant: All</option>
                  {[...livePlants]
                    .map((p) => p.data.plant_id || p.id)
                    .sort((a, b) => a.localeCompare(b))
                    .map((pid) => (
                      <option key={pid} value={pid}>
                        Plant: {pid}
                      </option>
                    ))}
                </select>
              )}

              {ordersFilter === "blocked" && canLogEscalation && (
                <button
                  type="button"
                  className="btn"
                  data-testid="orders-blocked-log-escalation-btn"
                  onClick={() =>
                    openNewEscalationInHub(ordersDeptFilter !== "all" ? ordersDeptFilter : "finance")
                  }
                >
                  <Plus size={13} />
                  <span>Log escalation</span>
                </button>
              )}
            </div>
          </div>

          {/* Compact Single-Line Hairline Sales Orders Table */}
          {salesOrdersQuery.isLoading && isLiveServerConnected ? (
            <div className="card">
              <div className="card-body cell-muted">Loading customer sales orders…</div>
            </div>
          ) : filteredOrderEntries.length === 0 ? (
            <div className="card">
              <div
                className="card-body"
                style={{
                  display: "flex",
                  alignItems: "center",
                  justifyContent: "space-between",
                  flexWrap: "wrap",
                  gap: 12,
                }}
              >
                <div>
                  <div className="cell-focal">
                    {salesOrderEntries.length === 0
                      ? "No sales orders yet"
                      : "No orders match your current filter"}
                  </div>
                  <div className="cell-muted" style={{ marginTop: 2 }}>
                    {salesOrderEntries.length === 0
                      ? "Create a new sales order, award a quote, or configure a 3D variant."
                      : "Clear the search input or switch filter chips above to view all orders."}
                  </div>
                </div>
                <div style={{ display: "flex", alignItems: "center", gap: 8, flexWrap: "wrap" }}>
                  {salesOrderEntries.length > 0 && (
                    <button
                      type="button"
                      className="btn"
                      data-testid="orders-empty-reset-filters-btn"
                      onClick={() => {
                        setOrdersFilter("all");
                        setOrdersSearch("");
                        setOrdersDeptFilter("all");
                        setOrdersPlantFilter("all");
                      }}
                    >
                      Show all orders
                    </button>
                  )}
                  {salesOrderEntries.length === 0 && caps.can_write_sales && (
                    <button
                      type="button"
                      className="btn btn-primary"
                      onClick={() => {
                        setEditingOrderEntry(null);
                        setSoPrefill(null);
                        setSoModalOpen(true);
                      }}
                    >
                      <Plus size={13} />
                      <span>New Sales Order</span>
                    </button>
                  )}
                  {canLogEscalation && (ordersFilter === "blocked" || !caps.can_write_sales) && (
                    <button
                      type="button"
                      className="btn btn-primary"
                      data-testid="orders-empty-log-escalation-btn"
                      onClick={() =>
                        openNewEscalationInHub(ordersDeptFilter !== "all" ? ordersDeptFilter : "finance")
                      }
                    >
                      <Plus size={13} />
                      <span>Log escalation</span>
                    </button>
                  )}
                </div>
              </div>
            </div>
          ) : (
            <div>
              <div className="table-wrap sales-orders-desktop-table">
                <table
                  className="data-table"
                  data-testid="sales-orders-table"
                  style={{ width: "100%", tableLayout: "fixed" }}
                >
                  <colgroup>
                    <col style={{ width: 100 }} />
                    <col />
                    <col style={{ width: 144 }} />
                    <col style={{ width: 52 }} />
                    <col style={{ width: 96 }} />
                    <col style={{ width: 166 }} />
                    <col style={{ width: 98 }} />
                    <col style={{ width: 118 }} />
                  </colgroup>
                  <thead>
                    <tr>
                      {(
                        [
                          ["order", "Order", ""],
                          ["customer", "Customer", ""],
                          ["po", "Customer PO", ""],
                          ["plant", "Plant", ""],
                          ["ship_date", "Req. Ship", ""],
                          ["status", "Status", ""],
                          ["total", "Total", "r"],
                        ] as const
                      ).map(([colKey, label, clsName]) => {
                        const activeSort = ordersSort.col === colKey;
                        return (
                          <th key={colKey} className={clsName || undefined}>
                            <button
                              type="button"
                              data-testid={`orders-sort-${colKey}`}
                              onClick={() => toggleOrdersSort(colKey)}
                              style={{
                                background: "none",
                                border: "none",
                                padding: 0,
                                margin: 0,
                                font: "inherit",
                                color: activeSort ? "var(--ink-primary)" : "inherit",
                                cursor: "pointer",
                                display: "inline-flex",
                                alignItems: "center",
                                gap: 3,
                                whiteSpace: "nowrap",
                              }}
                            >
                              <span>{label}</span>
                              {activeSort && (
                                <span aria-hidden="true" style={{ fontSize: "10px" }}>
                                  {ordersSort.dir === "asc" ? "↑" : "↓"}
                                </span>
                              )}
                            </button>
                          </th>
                        );
                      })}
                      <th className="r" />
                    </tr>
                  </thead>
                  <tbody>
                    {filteredOrderEntries.map((entry) => {
                      const ord = entry.data;
                      const selected = orderDrawerOpen && ord.id === selectedSoId;
                      const custName = resolveCustomerName(ord.customer_id, ord);
                      const total = computeOrderTotal(ord);
                      const statusMeta = humanOrderStatus(ord.status);
                      const cls = classifyOrderRow(entry);
                      const openEscCount = openHubEscCountByOrder.get(ord.id) ?? 0;
                      const escPill =
                        openEscCount > 0 ? (
                          <span
                            className="badge badge-amber mono"
                            data-testid={`so-row-escalation-pill-${ord.id}`}
                            title={`${openEscCount} open escalation${openEscCount === 1 ? "" : "s"} in Escalations Hub`}
                            style={{
                              fontSize: "10.5px",
                              padding: "1px 6px",
                              lineHeight: 1.35,
                              flexShrink: 0,
                              whiteSpace: "nowrap",
                            }}
                          >
                            {openEscCount} esc.
                          </span>
                        ) : null;
                      const topBlocker = cls.rowReadiness?.top_blocker_title;
                      const shortTopBlocker = topBlocker
                        ? topBlocker.toLowerCase().includes("shipping address is missing")
                          ? "No ship-to"
                          : topBlocker.toLowerCase().includes("billing address is missing")
                            ? "No bill-to"
                            : topBlocker
                        : "";
                      const blockerSubline = [
                        shortTopBlocker,
                        cls.totalNetShortQty > 0 &&
                        !shortTopBlocker.toLowerCase().includes("short") &&
                        !shortTopBlocker.toLowerCase().includes("stock")
                          ? `Short ${cls.totalNetShortQty} ea`
                          : "",
                      ]
                        .filter(Boolean)
                        .join(" · ");
                      const rowBlockerTip = topBlocker
                        ? `${cls.rowReadiness?.top_blocker_department ? `${cls.rowReadiness.top_blocker_department}: ` : ""}${topBlocker}`
                        : isReadOnlySalesUser
                          ? "Order has active blockers — click row to inspect."
                          : "Order has active blockers — click row to inspect and resolve.";
                      const rowReviewTip = cls.dateInvalid
                        ? `Requested ship (${formatShortDate(ord.requested_date)}) precedes order date (${formatShortDate(ord.order_date)})`
                        : topBlocker
                          ? rowBlockerTip
                          : cls.statusLower === "partially_shipped"
                            ? "Order is partially shipped"
                            : cls.statusLower === "draft"
                              ? "Draft order pending review"
                              : openEscCount > 0
                                ? `${openEscCount} open escalation${openEscCount === 1 ? "" : "s"} to review`
                                : "Order has open warnings or escalations to review";

                      return (
                        <tr
                          key={ord.id}
                          className={selected ? "selected" : undefined}
                          data-testid={`so-row-${ord.id}`}
                          onClick={() => openOrderDrawer(ord)}
                        >
                          <td
                            className="mono nowrap"
                            title={ord.id}
                            style={{
                              fontSize: "12.5px",
                              overflow: "hidden",
                              textOverflow: "ellipsis",
                            }}
                          >
                            {ord.id}
                          </td>
                          <td
                            className="cell-focal"
                            title={custName}
                            style={{
                              maxWidth: 260,
                              overflow: "hidden",
                              textOverflow: "ellipsis",
                              whiteSpace: "nowrap",
                            }}
                          >
                            {custName}
                          </td>
                          <td
                            className="mono cell-muted nowrap"
                            style={{
                              fontSize: "12px",
                              overflow: "hidden",
                              textOverflow: "ellipsis",
                            }}
                            title={ord.customer_po || undefined}
                          >
                            {ord.customer_po || "—"}
                          </td>
                          <td
                            className="mono cell-muted nowrap"
                            style={{
                              fontSize: "12px",
                              overflow: "hidden",
                              textOverflow: "ellipsis",
                            }}
                          >
                            {ord.plant_id}
                          </td>
                          <td
                            className="date-cell cell-secondary nowrap"
                            title={
                              cls.dateInvalid
                                ? `Requested ship (${formatShortDate(ord.requested_date, true)}) precedes order date (${formatShortDate(ord.order_date, true)})`
                                : ord.requested_date || undefined
                            }
                            style={cls.dateInvalid ? { color: "var(--warn-ink)", fontWeight: 550 } : undefined}
                          >
                            {formatShortDate(ord.requested_date, true)}
                          </td>
                          <td
                            style={{
                              overflow: "hidden",
                              textOverflow: "ellipsis",
                              whiteSpace: "nowrap",
                              paddingRight: 10,
                            }}
                          >
                            {cls.blocked ? (
                              <div style={{ minWidth: 0, overflow: "hidden" }}>
                                <div
                                  style={{
                                    display: "flex",
                                    alignItems: "center",
                                    gap: 6,
                                    minWidth: 0,
                                    overflow: "hidden",
                                  }}
                                >
                                  <span
                                    className="status-signal err"
                                    data-testid={`so-row-blocker-badge-${ord.id}`}
                                    title={rowBlockerTip}
                                    style={{ minWidth: 0, overflow: "hidden" }}
                                  >
                                    <span className="dot" />
                                    <span style={{ overflow: "hidden", textOverflow: "ellipsis" }}>
                                      {cls.errorCount > 1 ? `Blocked · ${cls.errorCount}` : "Blocked"}
                                    </span>
                                  </span>
                                  {escPill}
                                </div>
                                {blockerSubline && (
                                  <div
                                    className="cell-muted"
                                    title={blockerSubline}
                                    style={{
                                      fontSize: "11px",
                                      lineHeight: 1.25,
                                      marginTop: 1,
                                      overflow: "hidden",
                                      textOverflow: "ellipsis",
                                      whiteSpace: "nowrap",
                                    }}
                                  >
                                    {blockerSubline}
                                  </div>
                                )}
                              </div>
                            ) : cls.needsReview ? (
                              <div style={{ minWidth: 0, overflow: "hidden" }}>
                                <div
                                  style={{
                                    display: "flex",
                                    alignItems: "center",
                                    gap: 6,
                                    minWidth: 0,
                                    overflow: "hidden",
                                  }}
                                >
                                  <span
                                    className="status-signal warn"
                                    title={rowReviewTip}
                                    style={{ minWidth: 0, overflow: "hidden" }}
                                  >
                                    <span className="dot" />
                                    <span style={{ overflow: "hidden", textOverflow: "ellipsis" }}>
                                      Needs review
                                      {cls.topBlockerDept ? ` · ${cls.topBlockerDept}` : ""}
                                    </span>
                                  </span>
                                  {escPill}
                                </div>
                                {(topBlocker || cls.dateInvalid) && (
                                  <div
                                    className="cell-muted"
                                    title={topBlocker || rowReviewTip}
                                    style={{
                                      fontSize: "11px",
                                      lineHeight: 1.25,
                                      marginTop: 1,
                                      overflow: "hidden",
                                      textOverflow: "ellipsis",
                                      whiteSpace: "nowrap",
                                    }}
                                  >
                                    {topBlocker || "Requested ship precedes order date"}
                                  </div>
                                )}
                              </div>
                            ) : cls.ready ? (
                              <div
                                style={{
                                  display: "flex",
                                  alignItems: "center",
                                  gap: 6,
                                  minWidth: 0,
                                  overflow: "hidden",
                                }}
                              >
                                <span
                                  className="status-signal ok"
                                  data-testid={`so-row-ready-badge-${ord.id}`}
                                  style={{ minWidth: 0, overflow: "hidden" }}
                                >
                                  <span className="dot" />
                                  <span style={{ overflow: "hidden", textOverflow: "ellipsis" }}>
                                    Ready to ship
                                  </span>
                                </span>
                                {escPill}
                              </div>
                            ) : cls.statusLower === "draft" ? (
                              <div
                                style={{
                                  display: "flex",
                                  alignItems: "center",
                                  gap: 6,
                                  minWidth: 0,
                                  overflow: "hidden",
                                }}
                              >
                                <span
                                  className="status-signal neutral"
                                  style={{ minWidth: 0, overflow: "hidden" }}
                                >
                                  <span className="dot hollow" />
                                  <span style={{ overflow: "hidden", textOverflow: "ellipsis" }}>
                                    Draft
                                  </span>
                                </span>
                                {escPill}
                              </div>
                            ) : cls.statusLower === "cancelled" ? (
                              <div
                                style={{
                                  display: "flex",
                                  alignItems: "center",
                                  gap: 6,
                                  minWidth: 0,
                                  overflow: "hidden",
                                }}
                              >
                                <span
                                  className="status-signal neutral"
                                  style={{ minWidth: 0, overflow: "hidden" }}
                                >
                                  <span className="dot hollow" />
                                  <span style={{ overflow: "hidden", textOverflow: "ellipsis" }}>
                                    Cancelled
                                  </span>
                                </span>
                                {escPill}
                              </div>
                            ) : cls.closed ? (
                              <div
                                style={{
                                  display: "flex",
                                  alignItems: "center",
                                  gap: 6,
                                  minWidth: 0,
                                  overflow: "hidden",
                                }}
                              >
                                <span
                                  className="status-signal neutral"
                                  style={{ minWidth: 0, overflow: "hidden" }}
                                >
                                  <Check size={12} style={{ color: "var(--ink-muted)", flexShrink: 0 }} />
                                  <span style={{ overflow: "hidden", textOverflow: "ellipsis" }}>
                                    {statusMeta.label}
                                  </span>
                                </span>
                                {escPill}
                              </div>
                            ) : (
                              <div
                                style={{
                                  display: "flex",
                                  alignItems: "center",
                                  gap: 6,
                                  minWidth: 0,
                                  overflow: "hidden",
                                }}
                              >
                                <span
                                  className="status-signal neutral"
                                  style={{ minWidth: 0, overflow: "hidden" }}
                                >
                                  <span className="dot" />
                                  <span style={{ overflow: "hidden", textOverflow: "ellipsis" }}>
                                    {statusMeta.label}
                                  </span>
                                </span>
                                {escPill}
                              </div>
                            )}
                          </td>
                          <td className="r num money">
                            {formatMoney(total, ord.currency)}
                          </td>
                          <td className="r" onClick={(e) => e.stopPropagation()}>
                            <RowActionMenu
                              primary={
                                cls.blocked
                                  ? {
                                      label: isReadOnlySalesUser ? "Inspect" : "Resolve",
                                      onClick: () => openOrderDrawer(ord),
                                    }
                                  : cls.ready && !cls.closed && caps.can_post_stock
                                    ? {
                                        label: "Ship",
                                        onClick: () => openShipDrawerFor(ord),
                                      }
                                    : !cls.closed
                                      ? {
                                          label: "Inspect",
                                          onClick: () => openOrderDrawer(ord),
                                        }
                                      : {
                                          label: downloadingAckId === ord.id ? "PDF…" : "PDF",
                                          title: "Download Acknowledgement PDF",
                                          disabled: downloadingAckId === ord.id,
                                          onClick: () => void handleDownloadOrderAckPdf(ord),
                                        }
                              }
                              overflow={[
                                {
                                  label:
                                    cls.blocked && !isReadOnlySalesUser
                                      ? "Inspect / Resolve"
                                      : "Inspect Order",
                                  onClick: () => openOrderDrawer(ord),
                                },
                                {
                                  label: "Acknowledgement PDF",
                                  disabled: downloadingAckId === ord.id,
                                  onClick: () => void handleDownloadOrderAckPdf(ord),
                                },
                                {
                                  label: "Check availability",
                                  onClick: () => {
                                    const firstLine = ord.lines?.[0];
                                    setAtpInitial({
                                      partId: firstLine?.item_id ?? "",
                                      description: firstLine?.description,
                                      requestedPlant: resolveLineFulfillmentPlant(firstLine, ord.plant_id),
                                      qtyRequested: firstLine?.qty_ordered ?? "1",
                                      requestedDate: firstLine?.requested_date || ord.requested_date,
                                      salesOrderId: ord.id,
                                    });
                                    setAtpModalOpen(true);
                                  },
                                },
                                ...(caps.can_write_sales && !cls.closed
                                  ? [
                                      {
                                        label: "Edit Order",
                                        onClick: () => {
                                          setEditingOrderEntry({
                                            id: entry.id,
                                            version: entry.version,
                                            data: ord,
                                          });
                                          setSoPrefill(null);
                                          setSoModalOpen(true);
                                        },
                                      },
                                      {
                                        label: "Reschedule",
                                        onClick: () => openRescheduleDrawerFor(ord),
                                      },
                                    ]
                                  : []),
                                ...(caps.can_post_stock && !cls.closed
                                  ? [
                                      {
                                        label: cls.blocked
                                          ? `Ship (Blocked · ${cls.errorCount})`
                                          : "Ship Order",
                                        disabled: cls.blocked,
                                        title: cls.blocked ? rowBlockerTip : "Post outbound shipment",
                                        onClick: () => openShipDrawerFor(ord),
                                      },
                                    ]
                                  : []),
                                ...(caps.can_write_sales && !cls.closed
                                  ? [
                                      {
                                        label: "Cancel Order",
                                        tone: "danger" as const,
                                        dividerBefore: true,
                                        disabled: isOrderPartiallyShipped(ord),
                                        title: isOrderPartiallyShipped(ord)
                                          ? PARTIALLY_SHIPPED_CANCEL_TOOLTIP
                                          : undefined,
                                        onClick: () => {
                                          if (isOrderPartiallyShipped(ord)) return;
                                          setCancelTarget(ord);
                                          setCancelReason("");
                                        },
                                      },
                                    ]
                                  : []),
                              ]}
                              menuLabel={`Actions for ${ord.id}`}
                            />
                          </td>
                        </tr>
                      );
                    })}
                  </tbody>
                </table>
              </div>

              <div
                className="sales-orders-mobile-cards"
                data-testid="sales-orders-mobile-cards"
              >
                {filteredOrderEntries.map((entry) => {
                  const ord = entry.data;
                  const selected = orderDrawerOpen && ord.id === selectedSoId;
                  const custName = resolveCustomerName(ord.customer_id, ord);
                  const total = computeOrderTotal(ord);
                  const statusMeta = humanOrderStatus(ord.status);
                  const cls = classifyOrderRow(entry);
                  const openEscCount = openHubEscCountByOrder.get(ord.id) ?? 0;
                  const lineCount = ord.lines?.length ?? 0;
                  const topBlocker = cls.rowReadiness?.top_blocker_title;
                  const shortTopBlocker = topBlocker
                    ? topBlocker.toLowerCase().includes("shipping address is missing")
                      ? "Needs address"
                      : topBlocker.toLowerCase().includes("billing address is missing")
                        ? "Needs bill-to"
                        : topBlocker
                    : "";
                  const blockerNote = cls.blocked
                    ? [
                        shortTopBlocker,
                        cls.totalNetShortQty > 0 &&
                        !shortTopBlocker.toLowerCase().includes("short") &&
                        !shortTopBlocker.toLowerCase().includes("stock")
                          ? `Short ${cls.totalNetShortQty} ea`
                          : "",
                      ]
                        .filter(Boolean)
                        .join(" · ")
                    : cls.needsReview
                      ? topBlocker || (cls.dateInvalid ? "Requested ship precedes order date" : "")
                      : "";
                  const mobileAction = cls.blocked
                    ? {
                        label: isReadOnlySalesUser ? "View" : "Resolve",
                        primary: !isReadOnlySalesUser,
                        onClick: () => openOrderDrawer(ord),
                      }
                    : cls.ready && !cls.closed && caps.can_post_stock
                      ? {
                          label: "Ship",
                          primary: true,
                          onClick: () => openShipDrawerFor(ord),
                        }
                      : {
                          label: "View",
                          primary: false,
                          onClick: () => openOrderDrawer(ord),
                        };

                  return (
                    <div
                      key={`mobile-${ord.id}`}
                      className={`sales-order-mobile-card${selected ? " selected" : ""}`}
                      data-testid={`so-mobile-card-${ord.id}`}
                      onClick={() => openOrderDrawer(ord)}
                      style={{ cursor: "pointer", minWidth: 0 }}
                    >
                      <div className="sales-order-mobile-card-head">
                        <span className="mono" style={{ fontWeight: 700, fontSize: "13px" }}>
                          {ord.id}
                        </span>
                        <div
                          style={{
                            display: "flex",
                            alignItems: "center",
                            gap: 6,
                            flexWrap: "wrap",
                            justifyContent: "flex-end",
                            minWidth: 0,
                          }}
                        >
                          {cls.blocked ? (
                            <span className="status-signal err">
                              <span className="dot" />
                              <span>
                                {cls.errorCount > 1 ? `Blocked · ${cls.errorCount}` : "Blocked"}
                              </span>
                            </span>
                          ) : cls.needsReview ? (
                            <span className="status-signal warn">
                              <span className="dot" />
                              <span>Needs review</span>
                            </span>
                          ) : cls.ready ? (
                            <span className="status-signal ok">
                              <span className="dot" />
                              <span>Ready to ship</span>
                            </span>
                          ) : cls.statusLower === "draft" ? (
                            <span className="status-signal neutral">
                              <span className="dot hollow" />
                              <span>Draft</span>
                            </span>
                          ) : cls.statusLower === "cancelled" ? (
                            <span className="status-signal neutral">
                              <span className="dot hollow" />
                              <span>Cancelled</span>
                            </span>
                          ) : (
                            <span className="status-signal neutral">
                              {cls.closed ? (
                                <Check size={12} style={{ color: "var(--ink-muted)", flexShrink: 0 }} />
                              ) : (
                                <span className="dot" />
                              )}
                              <span>{statusMeta.label}</span>
                            </span>
                          )}
                          {openEscCount > 0 && (
                            <span
                              className="badge badge-amber mono"
                              style={{ fontSize: "10.5px", padding: "1px 6px", lineHeight: 1.35 }}
                            >
                              {openEscCount} esc.
                            </span>
                          )}
                        </div>
                      </div>

                      {blockerNote && (
                        <div
                          style={{
                            fontSize: "11.5px",
                            lineHeight: 1.35,
                            color: cls.blocked ? "var(--err-ink)" : "var(--warn-ink)",
                          }}
                        >
                          {blockerNote}
                        </div>
                      )}

                      <div className="sales-order-mobile-card-meta">
                        <span
                          className="cell-focal"
                          style={{
                            fontSize: "13.5px",
                            overflow: "hidden",
                            textOverflow: "ellipsis",
                            whiteSpace: "nowrap",
                            maxWidth: "100%",
                          }}
                        >
                          {custName}
                        </span>
                        <span
                          className="cell-muted"
                          style={{
                            fontSize: "12px",
                            display: "inline-flex",
                            alignItems: "center",
                            gap: 6,
                            flexWrap: "wrap",
                          }}
                        >
                          <span
                            style={
                              cls.dateInvalid
                                ? { color: "var(--warn-ink)", fontWeight: 550 }
                                : undefined
                            }
                          >
                            Ship {formatShortDate(ord.requested_date, true)}
                          </span>
                          <span aria-hidden="true">·</span>
                          <span>
                            {lineCount} {lineCount === 1 ? "item" : "items"}
                          </span>
                          {ord.customer_po && (
                            <>
                              <span aria-hidden="true">·</span>
                              <span className="mono">PO {ord.customer_po}</span>
                            </>
                          )}
                        </span>
                      </div>

                      <div
                        className="sales-order-mobile-card-actions"
                        style={{ justifyContent: "space-between" }}
                      >
                        <span
                          className="num money"
                          style={{
                            fontWeight: 700,
                            fontSize: "14px",
                            fontVariantNumeric: "tabular-nums",
                          }}
                        >
                          {formatMoney(total, ord.currency)}
                        </span>
                        <button
                          type="button"
                          className={`btn${mobileAction.primary ? " btn-primary" : ""}`}
                          data-testid={`so-mobile-action-${ord.id}`}
                          onClick={(e) => {
                            e.stopPropagation();
                            mobileAction.onClick();
                          }}
                          style={{
                            minHeight: 32,
                            padding: "4px 12px",
                            fontSize: "12.5px",
                            flexShrink: 0,
                          }}
                        >
                          {mobileAction.label}
                        </button>
                      </div>
                    </div>
                  );
                })}
              </div>

              <div className="table-footer">
                <span>
                  Showing {filteredOrderEntries.length} of {salesOrderEntries.length} orders ·{" "}
                  {orderKpis.openCount} open ({orderKpis.blockedCount} blocked)
                </span>
                <span>
                  {livePlants.length > 0
                    ? `Plants ${livePlants
                        .map((p) => p.data.plant_id || p.id)
                        .sort((a, b) => a.localeCompare(b))
                        .join(", ")}`
                    : activeCompany}
                </span>
              </div>
            </div>
          )}

          {/* Non-Buried Slide-Over Sales Order & Blocker Drawer (Mercury / Stripe Pattern) */}
          {orderDrawerOpen && activeSelectedOrder && selectedSoEntry && (() => {
            const custName = resolveCustomerName(activeSelectedOrder.customer_id, activeSelectedOrder);
            const custObj = customerMap.get(activeSelectedOrder.customer_id);
            const orderTotal = computeOrderTotal(activeSelectedOrder);
            const statusMeta = humanOrderStatus(activeSelectedOrder.status);
            const shipClosed = isOrderClosedStatus(activeSelectedOrder.status);
            const isPartiallyShippedOrder = isOrderPartiallyShipped(activeSelectedOrder);
            const rawBlockers = (activeDiagnostics?.blockers ?? []) as ExtendedSalesOrderBlocker[];
            const blockers: ExtendedSalesOrderBlocker[] = rawBlockers.map((b) => {
              const c = b.code.toUpperCase();
              if (c !== "STOCK_SHORTAGE" && c !== "STOCK_PARTIAL_SHORTAGE") return b;
              const matchedLine =
                (activeSelectedOrder.lines ?? []).find((l) => l.item_id === b.target_id) ??
                activeSelectedOrder.lines?.[0];
              const matchedAvail = matchedLine
                ? activeDiagnostics?.line_availability?.find((a) => a.line_no === matchedLine.line_no)
                : undefined;
              const rawShort = parseDecimal(matchedAvail?.shortfall ?? "0");
              const matchedLinePlant = resolveLineFulfillmentPlant(
                matchedLine,
                activeSelectedOrder.plant_id,
              );
              const woSupply = matchedLine
                ? scheduledWoSupplyForLine(
                    matchedLine.item_id,
                    matchedLinePlant,
                    matchedLine.requested_date || activeSelectedOrder.requested_date || undefined,
                  ).qty
                : 0;
              const netShort = woSupply > 0 ? Math.max(0, rawShort - woSupply) : rawShort;
              if (netShort > 0) {
                return { ...b, severity: "error" };
              }
              return b;
            });
            const detailErrCount = activeDiagnostics
              ? activeDiagnostics.blockers
                ? blockers.filter((b) => b.severity === "error").length
                : (activeDiagnostics.error_count ?? 0)
              : (readinessByOrder[activeSelectedOrder.id]?.error_count ?? 0);
            const detailWarnCount = activeDiagnostics
              ? activeDiagnostics.blockers
                ? blockers.filter((b) => b.severity !== "error").length
                : (activeDiagnostics.warning_count ?? 0)
              : (readinessByOrder[activeSelectedOrder.id]?.warning_count ?? 0);
            const shipBlocked = !shipClosed && detailErrCount > 0;
            const dateMismatch = Boolean(
              activeSelectedOrder.order_date &&
                activeSelectedOrder.requested_date &&
                activeSelectedOrder.requested_date < activeSelectedOrder.order_date,
            );
            const hasBackendDateBlocker = blockers.some(
              (b) => b.code.toUpperCase() === "INVALID_REQUESTED_DATE",
            );
            const displayBlockers = (() => {
              const dateBlockers = blockers.filter(
                (b) => b.code.toUpperCase() === "INVALID_REQUESTED_DATE",
              );
              if (dateBlockers.length <= 1) return blockers;
              const lineNums: string[] = [];
              let includesHeader = false;
              for (const db of dateBlockers) {
                const m = /line\s+(\d+)/i.exec(`${db.title} ${db.detail}`);
                if (m) lineNums.push(m[1]);
                else includesHeader = true;
              }
              const uniqueLines = Array.from(new Set(lineNums));
              const scopeParts: string[] = [];
              if (includesHeader) scopeParts.push("order header");
              if (uniqueLines.length > 0) {
                scopeParts.push(
                  uniqueLines.length === 1
                    ? `line ${uniqueLines[0]}`
                    : `lines ${uniqueLines.join(", ")}`,
                );
              }
              const mergedDateBlocker: ExtendedSalesOrderBlocker = {
                ...dateBlockers[0],
                title: `Requested ship date precedes order date`,
                detail: `Requested delivery date (${formatShortDate(activeSelectedOrder.requested_date, true)}) precedes order date (${formatShortDate(activeSelectedOrder.order_date, true)}) on ${scopeParts.join(" and ") || activeSelectedOrder.id}.`,
                suggested_action: `Reschedule to a date on or after ${formatShortDate(activeSelectedOrder.order_date, true)}.`,
              };
              const out: ExtendedSalesOrderBlocker[] = [];
              let inserted = false;
              for (const b of blockers) {
                if (b.code.toUpperCase() === "INVALID_REQUESTED_DATE") {
                  if (!inserted) {
                    out.push(mergedDateBlocker);
                    inserted = true;
                  }
                } else {
                  out.push(b);
                }
              }
              return out;
            })();
            const canReleaseMto =
              caps.can_release_production || caps.can_edit_planning_params || caps.is_admin;

            // Consistent hold derivation matching open blockers.
            const hasCreditBlocker =
              (activeSelectedOrder.credit_status ?? "").toLowerCase() === "blocked" ||
              Boolean(
                custObj?.credit_hold &&
                  (activeSelectedOrder.credit_status ?? "").toLowerCase() !== "released",
              ) ||
              blockers.some((b) =>
                ["CREDIT_BLOCKED", "CUSTOMER_CREDIT_HOLD", "CREDIT_LIMIT_EXCEEDED"].includes(
                  b.code.toUpperCase(),
                ),
              );
            const effectiveDeliveryBlock =
              activeSelectedOrder.delivery_block?.trim() ||
              custObj?.delivery_block?.trim() ||
              blockers.find((b) =>
                ["ORDER_DELIVERY_BLOCK", "CUSTOMER_DELIVERY_BLOCK"].includes(b.code.toUpperCase()),
              )?.title ||
              null;
            const effectiveBillingBlock =
              activeSelectedOrder.billing_block?.trim() ||
              custObj?.billing_block?.trim() ||
              blockers.find((b) =>
                ["ORDER_BILLING_BLOCK", "CUSTOMER_BILLING_BLOCK"].includes(b.code.toUpperCase()),
              )?.title ||
              null;
            const hasOrderLevelHoldOrCreditIssue =
              hasCreditBlocker ||
              Boolean(activeSelectedOrder.delivery_block?.trim()) ||
              Boolean(activeSelectedOrder.billing_block?.trim()) ||
              blockers.some((b) =>
                ["ORDER_DELIVERY_BLOCK", "ORDER_BILLING_BLOCK"].includes(b.code.toUpperCase()),
              );
            const orderHoldReleaseScope = classifyOrderHoldReleaseScope(
              activeSelectedOrder,
              custObj,
              blockers,
            );
            const orderHoldReleaseCopy = holdReleaseCopy(orderHoldReleaseScope);

            const shipTooltip = shipBlocked
              ? `Shipment blocked by ${detailErrCount} active blocker${detailErrCount === 1 ? "" : "s"}: ${
                  blockers
                    .filter((b) => b.severity === "error")
                    .map((b) => b.title)
                    .join("; ") ||
                  readinessByOrder[activeSelectedOrder.id]?.top_blocker_title ||
                  "Clear holds below before shipping."
                }`
              : "Post outbound shipment and deduct stock";

            const openEditSelectedOrder = () => {
              setEditingOrderEntry({
                id: selectedSoEntry.id,
                version: selectedSoEntry.version,
                data: activeSelectedOrder,
              });
              setSoPrefill(null);
              setSoModalOpen(true);
            };

            const primaryErrorBlocker = blockers.find((b) => b.severity === "error");
            const primaryBlockerCode = primaryErrorBlocker?.code.toUpperCase() ?? "";

            const resolvePrimaryNextStep = (): {
              kind:
                | "edit"
                | "edit_only"
                | "blocks"
                | "customer"
                | "reschedule"
                | "atp"
                | "eco"
                | "reconfigure";
              label: string;
              testId: string;
              onClick: () => void;
            } | null => {
              if (shipClosed || !shipBlocked) return null;
              if (primaryBlockerCode === "MISSING_SHIP_TO" && caps.can_write_sales) {
                return {
                  kind: "edit",
                  label: "Add ship-to",
                  testId: "so-action-next-step",
                  onClick: openEditSelectedOrder,
                };
              }
              if (primaryBlockerCode === "MISSING_BILL_TO" && caps.can_write_sales) {
                return {
                  kind: "edit",
                  label: "Add bill-to",
                  testId: "so-action-next-step",
                  onClick: openEditSelectedOrder,
                };
              }
              if (
                primaryBlockerCode === "CUSTOMER_DELIVERY_BLOCK" ||
                primaryBlockerCode === "CUSTOMER_BILLING_BLOCK"
              ) {
                return {
                  kind: "customer",
                  label: "Open Customer 360",
                  testId: "so-action-next-step",
                  onClick: () => {
                    setFocusCustomerId(
                      primaryErrorBlocker?.target_id || activeSelectedOrder.customer_id,
                    );
                    setOrderDrawerOpen(false);
                    setSubtab("customers");
                  },
                };
              }
              if (
                [
                  "CREDIT_BLOCKED",
                  "CUSTOMER_CREDIT_HOLD",
                  "CREDIT_LIMIT_EXCEEDED",
                  "ORDER_DELIVERY_BLOCK",
                  "ORDER_BILLING_BLOCK",
                ].includes(primaryBlockerCode) ||
                (!primaryBlockerCode && hasOrderLevelHoldOrCreditIssue)
              ) {
                if (!canRequestRelease) return null;
                return {
                  kind: "blocks",
                  label: caps.can_manage_credit_and_blocks
                    ? "Manage holds"
                    : orderHoldReleaseCopy.buttonLabel,
                  testId: "so-action-blocks",
                  onClick: () => openBlocksDrawerFor(activeSelectedOrder),
                };
              }
              if (primaryBlockerCode === "INVALID_REQUESTED_DATE" && caps.can_write_sales) {
                return {
                  kind: "reschedule",
                  label: "Reschedule ship date",
                  testId: "so-action-next-step",
                  onClick: () => openRescheduleDrawerFor(activeSelectedOrder),
                };
              }
              if (
                primaryBlockerCode === "STOCK_SHORTAGE" ||
                primaryBlockerCode === "STOCK_PARTIAL_SHORTAGE"
              ) {
                const matchedLine = (activeSelectedOrder.lines ?? []).find(
                  (l) => l.item_id === primaryErrorBlocker?.target_id,
                );
                const matchedAvail = activeDiagnostics?.line_availability?.find(
                  (a) => a.item_id === (matchedLine?.item_id ?? primaryErrorBlocker?.target_id),
                );
                return {
                  kind: "atp",
                  label: "Check availability",
                  testId: "so-action-next-step",
                  onClick: () => {
                    setAtpInitial({
                      partId:
                        matchedLine?.item_id ||
                        primaryErrorBlocker?.target_id ||
                        activeSelectedOrder.lines?.[0]?.item_id ||
                        "",
                      description: matchedLine?.description,
                      requestedPlant: resolveLineFulfillmentPlant(
                        matchedLine,
                        activeSelectedOrder.plant_id,
                      ),
                      qtyRequested: matchedAvail?.qty_open || matchedLine?.qty_ordered || "1",
                      requestedDate:
                        matchedLine?.requested_date || activeSelectedOrder.requested_date,
                      salesOrderId: activeSelectedOrder.id,
                    });
                    setAtpModalOpen(true);
                  },
                };
              }
              if (
                primaryBlockerCode === "ENGINEERING_ECO_HOLD" ||
                primaryErrorBlocker?.target_route === "eng.eco"
              ) {
                return {
                  kind: "eco",
                  label: "Open ECO",
                  testId: "so-action-next-step",
                  onClick: () => {
                    if (primaryErrorBlocker?.target_id) {
                      emitNavHints({ "bomcad.eco.focusEcoId": primaryErrorBlocker.target_id });
                    }
                    navigate("eng.eco");
                  },
                };
              }
              if (
                primaryBlockerCode === "CONFIGURED_VARIANT_CLASH" &&
                !caps.is_agent &&
                (caps.can_write_sales || caps.can_configure_quote || caps.is_admin)
              ) {
                const clashLine =
                  (activeSelectedOrder.lines ?? []).find(
                    (l) =>
                      l.configured_sku === primaryErrorBlocker?.target_id ||
                      l.item_id === primaryErrorBlocker?.target_id ||
                      Boolean(l.is_configured_mto || l.configuration_json),
                  ) ?? activeSelectedOrder.lines?.[0];
                if (clashLine) {
                  const clashShipped = parseDecimal(clashLine.qty_shipped ?? "0");
                  const clashOpen = Math.max(0, parseDecimal(clashLine.qty_ordered) - clashShipped);
                  if (clashShipped > 0) {
                    if (clashOpen > 0 && canEditOrders && isLiveServerConnected) {
                      return {
                        kind: "reconfigure",
                        label: "Split remaining qty",
                        testId: "so-action-next-step",
                        onClick: () => openOrderRescue("split", activeSelectedOrder, clashLine),
                      };
                    }
                  } else {
                    return {
                      kind: "reconfigure",
                      label: "Reconfigure variant",
                      testId: "so-action-next-step",
                      onClick: () => openOrderRescue("reconfigure", activeSelectedOrder, clashLine),
                    };
                  }
                }
              }
              if (caps.can_write_sales) {
                return {
                  kind: "edit_only",
                  label: "Edit order",
                  testId: "so-action-edit",
                  onClick: openEditSelectedOrder,
                };
              }
              return null;
            };

            const primaryNextStep = resolvePrimaryNextStep();

            return (
              <>
                <div
                  className="drawer-scrim open"
                  onClick={() => setOrderDrawerOpen(false)}
                />
                <aside
                  className="detail-drawer open"
                  role="dialog"
                  aria-label={`Sales Order ${activeSelectedOrder.id}`}
                  data-testid="sales-order-detail-panel"
                  style={{ width: "min(604px, calc(100vw - 40px))" }}
                >
                  <div className="drawer-head">
                    <div style={{ minWidth: 0 }}>
                      <div className="drawer-kicker mono" style={{ gap: 6 }}>
                        <span>{activeSelectedOrder.id}</span>
                        {activeSelectedOrder.customer_po && (
                          <>
                            <span aria-hidden="true">·</span>
                            <span>PO {activeSelectedOrder.customer_po}</span>
                          </>
                        )}
                        <span aria-hidden="true">·</span>
                        <span>Plant {activeSelectedOrder.plant_id}</span>
                      </div>
                      <h2 className="drawer-title">{custName}</h2>
                      <div
                        style={{
                          display: "flex",
                          alignItems: "baseline",
                          gap: 12,
                          flexWrap: "wrap",
                          marginTop: 5,
                        }}
                      >
                        <div className="drawer-amount num" style={{ marginTop: 0 }}>
                          {formatMoney(orderTotal, activeSelectedOrder.currency)}
                        </div>
                        {shipBlocked ? (
                          <div style={{ display: "inline-flex", alignItems: "center", gap: 8, flexWrap: "wrap" }}>
                            <span className="status-signal err">
                              <span className="dot" />
                              <span>
                                {detailErrCount} blocker{detailErrCount === 1 ? "" : "s"}
                              </span>
                            </span>
                            {detailWarnCount > 0 && (
                              <span
                                style={{
                                  fontSize: "var(--fs-sm)",
                                  fontWeight: 500,
                                  color: "var(--warn-ink)",
                                }}
                              >
                                · {detailWarnCount} warning{detailWarnCount === 1 ? "" : "s"}
                              </span>
                            )}
                          </div>
                        ) : !shipClosed && activeDiagnostics?.can_ship && detailWarnCount > 0 ? (
                          <span className="status-signal warn">
                            <span className="dot" />
                            <span>
                              Ready to ship · {detailWarnCount} warning
                              {detailWarnCount === 1 ? "" : "s"}
                            </span>
                          </span>
                        ) : !shipClosed && activeDiagnostics?.can_ship ? (
                          <span className="status-signal ok">
                            <span className="dot" />
                            <span>Ready to ship</span>
                          </span>
                        ) : !shipClosed && detailWarnCount > 0 ? (
                          <span className="status-signal warn">
                            <span className="dot" />
                            <span>
                              {detailWarnCount} warning{detailWarnCount === 1 ? "" : "s"}
                            </span>
                          </span>
                        ) : (
                          <span className="status-signal neutral">
                            <span className="dot" />
                            <span>{statusMeta.label}</span>
                          </span>
                        )}
                      </div>
                    </div>
                    <button
                      type="button"
                      className="icon-btn"
                      onClick={() => setOrderDrawerOpen(false)}
                      title="Close (Esc)"
                      aria-label="Close order drawer"
                      data-testid="so-drawer-close-btn"
                    >
                      <X size={15} />
                    </button>
                  </div>

                  <div className="drawer-body">
                    {/* Drawer action strip */}
                    <div className="drawer-actions-row">
                      {!shipClosed && !shipBlocked && caps.can_post_stock && (
                        <button
                          type="button"
                          className="btn btn-primary"
                          data-testid="so-action-ship"
                          title={shipTooltip}
                          onClick={() => openShipDrawerFor(activeSelectedOrder)}
                        >
                          <Truck size={13} />
                          <span>Ship order</span>
                        </button>
                      )}

                      {!shipClosed && shipBlocked && primaryNextStep && (
                        <button
                          type="button"
                          className="btn btn-primary"
                          data-testid={primaryNextStep.testId}
                          onClick={primaryNextStep.onClick}
                        >
                          {primaryNextStep.kind === "blocks" ? (
                            caps.can_manage_credit_and_blocks ? (
                              <Unlock size={13} />
                            ) : (
                              <Send size={13} />
                            )
                          ) : primaryNextStep.kind === "edit" ||
                            primaryNextStep.kind === "edit_only" ? (
                            <Edit3 size={13} />
                          ) : (
                            <ArrowRight size={13} />
                          )}
                          <span>{primaryNextStep.label}</span>
                        </button>
                      )}

                      {!shipClosed && shipBlocked && !primaryNextStep && (
                        <span
                          className="status-signal err"
                          title={shipTooltip}
                          style={{
                            padding: "5px 10px",
                            borderRadius: "var(--radius-md)",
                            border: "1px solid var(--line-default)",
                            background: "var(--bg-subtle)",
                          }}
                        >
                          <span className="dot" />
                          <span>Shipment blocked</span>
                        </span>
                      )}

                      {canRequestRelease &&
                        !caps.can_manage_credit_and_blocks &&
                        !shipClosed &&
                        hasOrderLevelHoldOrCreditIssue &&
                        primaryNextStep?.kind !== "blocks" && (
                          <button
                            type="button"
                            className={shipBlocked && primaryNextStep ? "btn" : "btn btn-primary"}
                            data-testid="so-action-blocks"
                            onClick={() => openBlocksDrawerFor(activeSelectedOrder)}
                          >
                            <Send size={13} />
                            <span>{orderHoldReleaseCopy.buttonLabel}</span>
                          </button>
                        )}

                      <button
                        type="button"
                        className="btn"
                        data-testid="so-action-ack-pdf"
                        disabled={downloadingAckId === activeSelectedOrder.id}
                        onClick={() => void handleDownloadOrderAckPdf(activeSelectedOrder)}
                      >
                        <Download size={13} />
                        <span>
                          {downloadingAckId === activeSelectedOrder.id
                            ? "Downloading…"
                            : "Acknowledgement PDF"}
                        </span>
                      </button>

                      {caps.can_write_sales &&
                        !shipClosed &&
                        primaryNextStep?.kind !== "edit_only" && (
                          <button
                            type="button"
                            className="btn"
                            data-testid="so-action-edit"
                            onClick={openEditSelectedOrder}
                          >
                            <Edit3 size={13} />
                            <span>Edit</span>
                          </button>
                        )}

                      {caps.can_manage_credit_and_blocks &&
                        !shipClosed &&
                        primaryNextStep?.kind !== "blocks" && (
                          <button
                            type="button"
                            className="btn"
                            data-testid="so-action-blocks"
                            onClick={() => openBlocksDrawerFor(activeSelectedOrder)}
                          >
                            <Unlock size={13} />
                            <span>Manage Holds</span>
                          </button>
                        )}

                      <RowActionMenu
                        overflow={[
                          ...(canRequestRelease &&
                          !caps.can_manage_credit_and_blocks &&
                          !shipClosed &&
                          !hasOrderLevelHoldOrCreditIssue
                            ? [
                                {
                                  label: orderHoldReleaseCopy.buttonLabel,
                                  onClick: () => openBlocksDrawerFor(activeSelectedOrder),
                                  testId: "so-action-blocks",
                                },
                              ]
                            : []),
                          ...(!shipClosed && canRequestEtoException
                            ? [
                                {
                                  label: "Request Engineering ECO",
                                  onClick: () => openEcoRequestForOrder(activeSelectedOrder),
                                  testId: "so-action-request-eco",
                                },
                              ]
                            : []),
                          ...(!shipClosed && caps.can_write_sales
                            ? [
                                {
                                  label: "Reschedule Ship Date",
                                  onClick: () => openRescheduleDrawerFor(activeSelectedOrder),
                                  testId: "so-action-reschedule",
                                },
                              ]
                            : []),
                          {
                            label: "Open in Side Inspector",
                            onClick: () => inspectSalesOrder(activeSelectedOrder, activeDiagnostics),
                          },
                          ...(!shipClosed && caps.can_write_sales
                            ? [
                                {
                                  label: "Cancel Order",
                                  tone: "danger" as const,
                                  dividerBefore: true,
                                  disabled: isPartiallyShippedOrder,
                                  title: isPartiallyShippedOrder
                                    ? PARTIALLY_SHIPPED_CANCEL_TOOLTIP
                                    : undefined,
                                  onClick: () => {
                                    if (isPartiallyShippedOrder) return;
                                    setCancelTarget(activeSelectedOrder);
                                    setCancelReason("");
                                  },
                                  testId: "so-action-cancel",
                                },
                              ]
                            : []),
                        ]}
                        menuLabel={`More actions for ${activeSelectedOrder.id}`}
                      />
                    </div>

                    {/* Staged Approval / ECO / MTO WO Feedback */}
                    {stagedApprovalBanner &&
                      stagedApprovalBanner.orderId === activeSelectedOrder.id && (() => {
                        const stagedIds =
                          stagedApprovalBanner.proposalIds &&
                          stagedApprovalBanner.proposalIds.length > 0
                            ? stagedApprovalBanner.proposalIds
                            : stagedApprovalBanner.proposalId
                              ? [stagedApprovalBanner.proposalId]
                              : [];
                        return (
                          <div className="issue-row warn" data-testid="so-staged-approval-banner">
                            <div className="issue-head">
                              <span>
                                {stagedIds.length > 1
                                  ? `${stagedIds.length} Approval Requests Staged · ${stagedIds.join(", ")}`
                                  : `Approval Request Staged${stagedIds[0] ? ` · ${stagedIds[0]}` : ""}`}
                              </span>
                              <span className="issue-tag">Pending Review</span>
                            </div>
                            <div className="issue-desc">{stagedApprovalBanner.message}</div>
                            <div className="issue-acts">
                              <button
                                type="button"
                                className="btn-link"
                                data-testid="so-open-pending-review-btn"
                                onClick={() => {
                                  if (stagedIds[0]) {
                                    setFocusedProposalId(stagedIds[0]);
                                  }
                                  navigate("ops.review");
                                }}
                              >
                                {stagedIds.length > 1
                                  ? `Open ${stagedIds[0]} →`
                                  : "Open Pending Review →"}
                              </button>
                              {stagedIds.slice(1).map((pid) => (
                                <button
                                  key={pid}
                                  type="button"
                                  className="btn-link"
                                  onClick={() => {
                                    setFocusedProposalId(pid);
                                    navigate("ops.review");
                                  }}
                                >
                                  Open {pid} →
                                </button>
                              ))}
                            </div>
                          </div>
                        );
                      })()}

                    {createdEcoBanner && createdEcoBanner.context === "order" && (
                      <div className="issue-row warn" data-testid="so-created-eco-banner">
                        <div className="issue-head">
                          <span>Engineering Change {createdEcoBanner.ecoId} Created</span>
                          <span className="issue-tag">ECO</span>
                        </div>
                        <div className="issue-desc">{createdEcoBanner.title}</div>
                        <div className="issue-acts">
                          <button
                            type="button"
                            className="btn-link"
                            onClick={() => {
                              emitNavHints({ "bomcad.eco.focusEcoId": createdEcoBanner.ecoId });
                              navigate("eng.eco");
                            }}
                          >
                            Open in Engineering ECO →
                          </button>
                        </div>
                      </div>
                    )}

                    {releasedMtoWoBanner &&
                      releasedMtoWoBanner.orderId === activeSelectedOrder.id && (
                        <div className="issue-row warn" data-testid="so-released-mto-wo-banner">
                          <div className="issue-head">
                            <span>
                              MTO Work Order {releasedMtoWoBanner.woId} ({formatStatusLabel(releasedMtoWoBanner.status)})
                            </span>
                            <span className="issue-tag">Production</span>
                          </div>
                          <div className="issue-desc">
                            Line {releasedMtoWoBanner.lineNo} ({releasedMtoWoBanner.sku}) hydrated
                            with configured BOM &amp; shop routing.
                          </div>
                          <div className="issue-acts">
                            <button
                              type="button"
                              className="btn-link"
                              data-testid="so-open-mto-wo-mes-btn"
                              onClick={() => {
                                emitNavHints({
                                  "bomcad.mes.focusWoId": releasedMtoWoBanner.woId,
                                  "bomcad.mes.focusWorkOrderId": releasedMtoWoBanner.woId,
                                });
                                navigate("ops.mes");
                              }}
                            >
                              Open Work Orders &amp; Shop →
                            </button>
                          </div>
                        </div>
                      )}

                    {/* Order Date vs Requested Ship Date Sanity Warning (only when diagnostics lacks INVALID_REQUESTED_DATE) */}
                    {dateMismatch && !hasBackendDateBlocker && (
                      <div className="issue-row warn" data-testid="so-drawer-date-sanity-warning">
                        <div className="issue-head">
                          <span>Requested ship date precedes order date</span>
                          <span className="issue-tag" style={{ whiteSpace: "nowrap", flexShrink: 0 }}>
                            Schedule Check
                          </span>
                        </div>
                        <div className="issue-desc">
                          Requested ship ({formatShortDate(activeSelectedOrder.requested_date, true)}) is
                          earlier than order date ({formatShortDate(activeSelectedOrder.order_date, true)}
                          ). Confirm delivery date with the customer.
                        </div>
                        {caps.can_write_sales && !shipClosed && (
                          <div className="issue-acts">
                            <button
                              type="button"
                              className="btn-link"
                              onClick={() => openRescheduleDrawerFor(activeSelectedOrder)}
                            >
                              Reschedule ship date →
                            </button>
                          </div>
                        )}
                      </div>
                    )}

                    {/* Real Diagnostics & Open Issues (.issue-row 2px left rule) */}
                    <div
                      data-testid="so-diagnostics-banners"
                      style={{ display: "flex", flexDirection: "column", gap: 10 }}
                    >
                      {isLiveServerConnected && diagnosticsQuery.isLoading ? (
                        <div className="cell-muted">
                          Checking stock availability, credit holds, engineering gates, and shipping
                          details…
                        </div>
                      ) : activeDiagnostics ? (
                        <>
                          {activeDiagnostics.can_ship && (
                            <div
                              data-testid="so-ready-to-ship-banner"
                              style={{
                                display: "flex",
                                alignItems: "center",
                                gap: 8,
                                padding: "8px 10px",
                                borderRadius: "var(--radius-sm)",
                                background: "var(--bg-subtle)",
                                borderLeft: "2px solid var(--ok-dot)",
                              }}
                            >
                              <ShieldCheck
                                size={15}
                                style={{ color: "var(--ok-ink)", flexShrink: 0 }}
                              />
                              <div style={{ fontSize: "12.5px" }}>
                                <strong style={{ color: "var(--ink-primary)" }}>
                                  Ready to ship
                                </strong>{" "}
                                <span style={{ color: "var(--ink-secondary)" }}>
                                  — all stock, credit, and address checks passed.
                                </span>
                              </div>
                            </div>
                          )}

                          {displayBlockers.length > 0 && (
                            <div>
                              <h3 className="drawer-section-title">
                                Open Issues ({displayBlockers.length})
                              </h3>
                              <div style={{ display: "flex", flexDirection: "column", gap: 10 }}>
                                {displayBlockers.map((blocker, idx) => {
                                  const isErr = blocker.severity === "error";
                                  const code = blocker.code.toUpperCase();
                                  const isStockBlocker =
                                    code === "STOCK_SHORTAGE" || code === "STOCK_PARTIAL_SHORTAGE";
                                  const stockLineMatch = isStockBlocker
                                    ? /\bLine\s+(\d+)\b/i.exec(blocker.detail ?? "")
                                    : null;
                                  const stockLineNoFromDetail = stockLineMatch
                                    ? Number(stockLineMatch[1])
                                    : null;
                                  const stockLineForBlocker = isStockBlocker
                                    ? (stockLineNoFromDetail != null
                                        ? (activeSelectedOrder.lines ?? []).find(
                                            (l) => l.line_no === stockLineNoFromDetail,
                                          )
                                        : undefined) ??
                                      (activeSelectedOrder.lines ?? []).find(
                                        (l) =>
                                          l.item_id === blocker.target_id &&
                                          parseDecimal(
                                            activeDiagnostics.line_availability.find(
                                              (a) => a.line_no === l.line_no,
                                            )?.shortfall ?? "0",
                                          ) > 0,
                                      ) ??
                                      (activeSelectedOrder.lines ?? []).find(
                                        (l) => l.item_id === blocker.target_id,
                                      ) ??
                                      activeSelectedOrder.lines?.[0]
                                    : undefined;
                                  const stockAvailForBlocker = stockLineForBlocker
                                    ? activeDiagnostics.line_availability.find(
                                        (a) => a.line_no === stockLineForBlocker.line_no,
                                      )
                                    : undefined;
                                  const isPartStatusBlocker =
                                    code === "MATERIAL_STATUS_BLOCKED" ||
                                    code === "ITEM_INACTIVE" ||
                                    code === "ITEM_DISCONTINUED";
                                  const partLineMatch = isPartStatusBlocker
                                    ? /\bLine\s+(\d+)\b/i.exec(blocker.detail ?? "")
                                    : null;
                                  const partLineNoFromDetail = partLineMatch
                                    ? Number(partLineMatch[1])
                                    : null;
                                  const partLineForBlocker = isPartStatusBlocker
                                    ? (partLineNoFromDetail != null
                                        ? (activeSelectedOrder.lines ?? []).find(
                                            (l) => l.line_no === partLineNoFromDetail,
                                          )
                                        : undefined) ??
                                      (activeSelectedOrder.lines ?? []).find(
                                        (l) => l.item_id === blocker.target_id,
                                      ) ??
                                      activeSelectedOrder.lines?.[0]
                                    : undefined;
                                  const partLineShippedNum = parseDecimal(
                                    partLineForBlocker?.qty_shipped ?? "0",
                                  );
                                  const canSwapBlockedPartLine = Boolean(
                                    isPartStatusBlocker &&
                                      partLineForBlocker &&
                                      canEditOrders &&
                                      !shipClosed &&
                                      isLiveServerConnected,
                                  );

                                  const resolveBlockerAction = (): {
                                    label: string;
                                    run: () => void;
                                  } | null => {
                                    if (code === "CONFIGURED_VARIANT_CLASH") {
                                      const clashLine =
                                        (activeSelectedOrder.lines ?? []).find(
                                          (l) =>
                                            l.configured_sku === blocker.target_id ||
                                            l.item_id === blocker.target_id ||
                                            Boolean(l.is_configured_mto || l.configuration_json),
                                        ) ?? activeSelectedOrder.lines?.[0];
                                        if (
                                          clashLine &&
                                          !caps.is_agent &&
                                          (caps.can_write_sales || caps.can_configure_quote || caps.is_admin) &&
                                          !shipClosed
                                        ) {
                                          const clashShipped = parseDecimal(clashLine.qty_shipped ?? "0");
                                          const clashOpen = Math.max(
                                            0,
                                            parseDecimal(clashLine.qty_ordered) - clashShipped,
                                          );
                                          if (clashShipped > 0) {
                                            if (clashOpen > 0 && canEditOrders && isLiveServerConnected) {
                                              return {
                                                label: "Split remaining qty first →",
                                                run: () =>
                                                  openOrderRescue("split", activeSelectedOrder, clashLine),
                                              };
                                            }
                                            return null;
                                          }
                                          return {
                                            label: "Reconfigure variant →",
                                            run: () =>
                                              openOrderRescue("reconfigure", activeSelectedOrder, clashLine),
                                          };
                                        }
                                      }
                                      if (code === "INVALID_REQUESTED_DATE") {
                                        if (!caps.is_agent && caps.can_write_sales && !shipClosed) {
                                          return {
                                            label: "Reschedule ship date →",
                                            run: () => openRescheduleDrawerFor(activeSelectedOrder),
                                          };
                                        }
                                      }
                                      if (
                                        code === "ENGINEERING_ECO_HOLD" ||
                                        (blocker.target_route === "eng.eco" && code !== "ORDER_DELIVERY_BLOCK")
                                      ) {
                                      return {
                                        label: "Open ECO →",
                                        run: () => {
                                          if (blocker.target_id) {
                                            emitNavHints({
                                              "bomcad.eco.focusEcoId": blocker.target_id,
                                            });
                                          }
                                          navigate("eng.eco");
                                        },
                                      };
                                    }
                                    if (isStockBlocker) {
                                      const matchedLine = stockLineForBlocker;
                                      const matchedAvail =
                                        stockAvailForBlocker ??
                                        activeDiagnostics.line_availability.find(
                                          (a) =>
                                            a.item_id ===
                                            (matchedLine?.item_id ?? blocker.target_id),
                                        );
                                      return {
                                        label: "Check other plants →",
                                        run: () => {
                                          setAtpInitial({
                                            partId:
                                              matchedLine?.item_id ||
                                              blocker.target_id ||
                                              activeSelectedOrder.lines?.[0]?.item_id ||
                                              "",
                                            description: matchedLine?.description,
                                            requestedPlant: resolveLineFulfillmentPlant(
                                              matchedLine,
                                              activeSelectedOrder.plant_id,
                                            ),
                                            qtyRequested:
                                              matchedAvail?.qty_open ||
                                              matchedLine?.qty_ordered ||
                                              "1",
                                            requestedDate:
                                              matchedLine?.requested_date ||
                                              activeSelectedOrder.requested_date,
                                            salesOrderId: activeSelectedOrder.id,
                                          });
                                          setAtpModalOpen(true);
                                        },
                                      };
                                    }
                                    if (
                                      code === "CREDIT_BLOCKED" ||
                                      code === "CUSTOMER_CREDIT_HOLD" ||
                                      code === "CREDIT_LIMIT_EXCEEDED"
                                    ) {
                                      if (!canRequestRelease) return null;
                                      return {
                                        label: caps.can_manage_credit_and_blocks
                                          ? "Release Credit →"
                                          : `${orderHoldReleaseCopy.buttonLabel} →`,
                                        run: () => openBlocksDrawerFor(activeSelectedOrder),
                                      };
                                    }
                                    if (
                                      code === "ORDER_DELIVERY_BLOCK" ||
                                      code === "ORDER_BILLING_BLOCK"
                                    ) {
                                      if (!canRequestRelease) return null;
                                      return {
                                        label: caps.can_manage_credit_and_blocks
                                          ? "Manage Holds →"
                                          : `${orderHoldReleaseCopy.buttonLabel} →`,
                                        run: () => openBlocksDrawerFor(activeSelectedOrder),
                                      };
                                    }
                                    if (
                                      code === "MISSING_TAX_EXEMPTION_CERT" ||
                                      code === "CUSTOMER_DELIVERY_BLOCK" ||
                                      code === "CUSTOMER_BILLING_BLOCK"
                                    ) {
                                      return {
                                        label: "Open Customer 360 →",
                                        run: () => {
                                          setFocusCustomerId(
                                            blocker.target_id || activeSelectedOrder.customer_id,
                                          );
                                          setOrderDrawerOpen(false);
                                          setSubtab("customers");
                                        },
                                      };
                                    }
                                    if (
                                      code === "MISSING_SHIP_TO" ||
                                      code === "MISSING_BILL_TO" ||
                                      code === "MISSING_LINE_ITEMS" ||
                                      code === "INVALID_UNIT_PRICE" ||
                                      code === "BELOW_MARGIN_FLOOR" ||
                                      code === "BELOW_STANDARD_COST"
                                    ) {
                                      if (!caps.can_write_sales) return null;
                                      return {
                                        label:
                                          code === "MISSING_SHIP_TO"
                                            ? "Add ship-to →"
                                            : code === "MISSING_BILL_TO"
                                              ? "Add bill-to →"
                                              : "Edit order →",
                                        run: () => {
                                          setEditingOrderEntry({
                                            id: selectedSoEntry.id,
                                            version: selectedSoEntry.version,
                                            data: activeSelectedOrder,
                                          });
                                          setSoPrefill(null);
                                          setSoModalOpen(true);
                                        },
                                      };
                                    }
                                    if (
                                      code === "UNKNOWN_CUSTOMER" ||
                                      code === "UNKNOWN_PAYER" ||
                                      code === "UNCATALOGED_SKU"
                                    ) {
                                      return {
                                        label: "Open Master Data →",
                                        run: () => navigate("ops.master"),
                                      };
                                    }
                                    if (
                                      code === "MATERIAL_STATUS_BLOCKED" ||
                                      code === "ITEM_INACTIVE" ||
                                      code === "ITEM_DISCONTINUED"
                                    ) {
                                      return {
                                        label: "Inspect Part →",
                                        run: () => navigate("eng.parts"),
                                      };
                                    }
                                    if (blocker.target_route) {
                                      return {
                                        label: "Open →",
                                        run: () => navigate(blocker.target_route as DestinationId),
                                      };
                                    }
                                    return null;
                                  };

                                  const primaryAction = resolveBlockerAction();
                                  const stockLineOrderedNum = parseDecimal(
                                    stockLineForBlocker?.qty_ordered ?? "0",
                                  );
                                  const stockLineShippedNum = parseDecimal(
                                    stockLineForBlocker?.qty_shipped ?? "0",
                                  );
                                  const stockLineOpenNum = Math.max(
                                    0,
                                    stockAvailForBlocker?.qty_open != null
                                      ? parseDecimal(stockAvailForBlocker.qty_open)
                                      : stockLineOrderedNum - stockLineShippedNum,
                                  );
                                  const canSplitShortLine = Boolean(
                                    isStockBlocker &&
                                      stockLineForBlocker &&
                                      canEditOrders &&
                                      !shipClosed &&
                                      isLiveServerConnected &&
                                      stockLineOpenNum > 0 &&
                                      stockLineOrderedNum > 1,
                                  );
                                  const stockLinePlant = resolveLineFulfillmentPlant(
                                    stockLineForBlocker,
                                    activeSelectedOrder.plant_id,
                                  );
                                  const woSupplyForBlocker = stockLineForBlocker
                                    ? scheduledWoSupplyForLine(
                                        stockLineForBlocker.item_id,
                                        stockLinePlant,
                                        stockLineForBlocker.requested_date ||
                                          activeSelectedOrder.requested_date ||
                                          undefined,
                                      )
                                    : null;
                                  const rawShortfallNum = parseDecimal(
                                    stockAvailForBlocker?.shortfall ?? "0",
                                  );
                                  const onHandNum = parseDecimal(
                                    stockAvailForBlocker?.available ?? "0",
                                  );
                                  const openQtyNum = parseDecimal(
                                    stockAvailForBlocker?.qty_open ??
                                      stockLineForBlocker?.qty_ordered ??
                                      "0",
                                  );
                                  const netShortfallNum =
                                    woSupplyForBlocker && woSupplyForBlocker.qty > 0
                                      ? Math.max(0, rawShortfallNum - woSupplyForBlocker.qty)
                                      : rawShortfallNum;
                                  const shipByLabel =
                                    stockLineForBlocker?.requested_date ||
                                    activeSelectedOrder.requested_date
                                      ? formatShortDate(
                                          stockLineForBlocker?.requested_date ||
                                            activeSelectedOrder.requested_date ||
                                            "",
                                        )
                                      : "";
                                  const woRefsText = woSupplyForBlocker?.orders
                                    .map((w) =>
                                      w.dueDate
                                        ? `${w.id}, due ${formatShortDate(w.dueDate)}`
                                        : w.id,
                                    )
                                    .join("; ");
                                  const unifiedStockDesc =
                                    stockLineForBlocker &&
                                    woSupplyForBlocker &&
                                    woSupplyForBlocker.qty > 0
                                      ? netShortfallNum > 0
                                        ? `Line ${stockLineForBlocker.line_no} (${stockLineForBlocker.item_id}) needs ${openQtyNum} ea${shipByLabel ? ` by ${shipByLabel}` : ""} at plant ${stockLinePlant}: ${onHandNum} ea on hand + ${woSupplyForBlocker.qty} ea in production (${woRefsText}) leaves a net shortfall of ${netShortfallNum} ea. Split this line, check other plants, or expedite ${netShortfallNum} ea.`
                                        : `Line ${stockLineForBlocker.line_no} (${stockLineForBlocker.item_id}) needs ${openQtyNum} ea${shipByLabel ? ` by ${shipByLabel}` : ""} at plant ${stockLinePlant}: ${onHandNum} ea on hand + ${woSupplyForBlocker.qty} ea in production (${woRefsText}) covers the order.`
                                      : null;

                                  return (
                                    <div
                                      key={`${blocker.code}-${idx}`}
                                      className={`issue-row${isErr ? "" : " warn"}`}
                                      data-testid={`so-blocker-${blocker.code}`}
                                    >
                                      <div className="issue-head">
                                        <span>{blocker.title}</span>
                                        <span
                                          className="issue-tag"
                                          style={{ whiteSpace: "nowrap", flexShrink: 0 }}
                                        >
                                          {isErr ? "Blocker" : "Warning"} · {blocker.department}
                                        </span>
                                      </div>
                                      <div className="issue-desc">
                                        {unifiedStockDesc ? (
                                          unifiedStockDesc
                                        ) : (
                                          <>
                                            {blocker.detail}
                                            {blocker.suggested_action
                                              ? ` ${blocker.suggested_action}`
                                              : ""}
                                          </>
                                        )}
                                        {(() => {
                                          const ownerName = blocker.owner_name?.trim();
                                          const ownerContact = blocker.owner_contact?.trim();
                                          if (!ownerName) return "";
                                          return ownerContact
                                            ? ` (${ownerName}, ${ownerContact})`
                                            : ` (${ownerName})`;
                                        })()}
                                      </div>
                                      <div className="issue-acts" style={{ flexWrap: "wrap", rowGap: 6 }}>
                                        {code === "BELOW_MARGIN_FLOOR" && canRequestMarginApproval && (
                                          <button
                                            type="button"
                                            className="btn-link"
                                            data-testid="so-blocker-request-pricing-approval"
                                            disabled={requestingPricingApproval}
                                            onClick={() =>
                                              void handleRequestPricingApproval(
                                                activeSelectedOrder,
                                                blocker,
                                              )
                                            }
                                          >
                                            {requestingPricingApproval
                                              ? "Staging…"
                                              : "Request margin approval →"}
                                          </button>
                                        )}
                                        {canSplitShortLine && stockLineForBlocker && (
                                          <button
                                            type="button"
                                            className="btn-link"
                                            data-testid={`so-blocker-split-${blocker.code}`}
                                            onClick={() => {
                                              if (!canEditOrders || shipClosed) return;
                                              openOrderRescue(
                                                "split",
                                                activeSelectedOrder,
                                                stockLineForBlocker,
                                              );
                                            }}
                                          >
                                            Split line →
                                          </button>
                                        )}
                                        {canSwapBlockedPartLine && partLineForBlocker && (
                                          <button
                                            type="button"
                                            className="btn-link"
                                            data-testid={`so-blocker-swap-${blocker.code}`}
                                            disabled={partLineShippedNum > 0}
                                            title={
                                              partLineShippedNum > 0
                                                ? "Split the remaining unshipped quantity before swapping the SKU"
                                                : undefined
                                            }
                                            onClick={() => {
                                              if (!canEditOrders || shipClosed) return;
                                              openOrderRescue(
                                                "swap",
                                                activeSelectedOrder,
                                                partLineForBlocker,
                                              );
                                            }}
                                          >
                                            Swap SKU →
                                          </button>
                                        )}
                                        {primaryAction && (
                                          <button
                                            type="button"
                                            className="btn-link"
                                            data-testid={`so-blocker-action-${blocker.code}`}
                                            onClick={primaryAction.run}
                                          >
                                            {primaryAction.label}
                                          </button>
                                        )}
                                        {canLogEscalation && (
                                          <button
                                            type="button"
                                            className="btn-link"
                                            data-testid={`so-blocker-escalate-${blocker.code}`}
                                            onClick={() =>
                                              handlePrefillEscalationFromBlocker(blocker)
                                            }
                                          >
                                            Log escalation
                                          </button>
                                        )}
                                      </div>
                                    </div>
                                  );
                                })}
                              </div>
                            </div>
                          )}
                        </>
                      ) : null}
                    </div>

                    <hr className="drawer-divider" />

                    {/* Line items */}
                    <div>
                      <h3 className="drawer-section-title">
                        Line items ({(activeSelectedOrder.lines ?? []).length})
                      </h3>
                      <div className="table-wrap">
                        <table
                          className="data-table"
                          data-testid="so-lines-availability-table"
                        >
                          <thead>
                            <tr>
                              <th>Part</th>
                              <th className="r">Qty</th>
                              <th>Stock</th>
                              <th className="r">Amount</th>
                              <th className="r" style={{ width: 46 }}>
                                Action
                              </th>
                            </tr>
                          </thead>
                          <tbody>
                            {(activeSelectedOrder.lines ?? []).map((line) => {
                              const avail = activeDiagnostics?.line_availability?.find(
                                (a) => a.line_no === line.line_no,
                              );
                              const linePlant = resolveLineFulfillmentPlant(
                                line,
                                activeSelectedOrder.plant_id,
                              );
                              const ext =
                                parseDecimal(line.qty_ordered) * parseDecimal(line.unit_price);
                              const woSupply = scheduledWoSupplyForLine(
                                line.item_id,
                                linePlant,
                                line.requested_date || activeSelectedOrder.requested_date || undefined,
                              );
                              const rawShortfall = parseDecimal(avail?.shortfall ?? "0");
                              const netShortfall =
                                woSupply.qty > 0
                                  ? Math.max(0, rawShortfall - woSupply.qty)
                                  : rawShortfall;
                              const stockStatus =
                                avail?.status === "available" || (avail && netShortfall <= 0)
                                  ? "available"
                                  : avail?.status ?? "available";
                              const isConfiguredMto = Boolean(
                                line.is_configured_mto || line.configured_sku,
                              );
                              const mtoKey = `${activeSelectedOrder.id}:${line.line_no}`;
                              const isReleasingMto = releasingMtoLineKey === mtoKey;
                              const firstWoDue = woSupply.orders[0]?.dueDate
                                ? formatShortDate(woSupply.orders[0].dueDate)
                                : "";
                              const lineShippedQty = parseDecimal(line.qty_shipped ?? "0");
                              const lineOrderedQty = parseDecimal(line.qty_ordered ?? "0");
                              const isPartiallyShippedLine = lineShippedQty > 0;
                              const lineOpenQty = Math.max(0, lineOrderedQty - lineShippedQty);
                              const partialShipRewriteHint = "Split remaining qty first";

                              return (
                                <tr
                                  key={line.line_no}
                                  onClick={() =>
                                    inspectSalesOrderLine(activeSelectedOrder, line, avail)
                                  }
                                >
                                  <td style={{ maxWidth: 185 }}>
                                    <div
                                      className="cell-focal mono"
                                      title={line.item_id}
                                      style={{
                                        fontSize: "12px",
                                        overflow: "hidden",
                                        textOverflow: "ellipsis",
                                        whiteSpace: "nowrap",
                                      }}
                                    >
                                      {line.item_id}
                                      {isConfiguredMto && " · 3D MTO"}
                                      {linePlant !== activeSelectedOrder.plant_id &&
                                        ` · ${linePlant}`}
                                    </div>
                                    <div
                                      className="cell-muted"
                                      title={line.description}
                                      style={{
                                        fontSize: "11.5px",
                                        lineHeight: 1.35,
                                      }}
                                    >
                                      {line.description}
                                    </div>
                                  </td>
                                  <td className="r mono num nowrap" style={{ fontSize: "12px" }}>
                                    <div>
                                      {line.qty_ordered} {line.unit.toLowerCase()}
                                    </div>
                                    {isPartiallyShippedLine && (
                                      <div
                                        className="cell-muted num"
                                        style={{ fontSize: 11, marginTop: 1 }}
                                        data-testid={`so-line-shipped-${line.line_no}`}
                                      >
                                        {line.qty_shipped} shipped
                                      </div>
                                    )}
                                  </td>
                                  <td>
                                    <span
                                      className={`status-signal ${
                                        stockStatus === "available"
                                          ? "ok"
                                          : netShortfall > 0 && woSupply.qty > 0
                                            ? "err"
                                            : stockStatus === "partial"
                                              ? "warn"
                                              : "err"
                                      }`}
                                    >
                                      <span className="dot" />
                                      <span>
                                        {avail
                                          ? stockStatus === "available"
                                            ? woSupply.qty > 0
                                              ? "Covered"
                                              : `${avail.available} avail`
                                            : `Short ${netShortfall}`
                                          : "Scheduled"}
                                      </span>
                                    </span>
                                    {woSupply.qty > 0 && (
                                      <div className="cell-muted num" style={{ fontSize: 11, marginTop: 1 }}>
                                        {woSupply.qty} in prod{firstWoDue ? ` · ${firstWoDue}` : ""}
                                      </div>
                                    )}
                                  </td>
                                  <td className="r num money" style={{ fontSize: "12.5px" }}>
                                    {formatMoney(ext, activeSelectedOrder.currency)}
                                  </td>
                                  <td className="r" onClick={(e) => e.stopPropagation()}>
                                    <RowActionMenu
                                      overflow={[
                                        {
                                          label: "Check availability",
                                          testId: `so-line-atp-${line.line_no}`,
                                          onClick: () => {
                                            setAtpInitial({
                                              partId: line.item_id,
                                              description: line.description,
                                              requestedPlant: linePlant,
                                              qtyRequested: avail?.qty_open || line.qty_ordered,
                                              requestedDate:
                                                line.requested_date ||
                                                activeSelectedOrder.requested_date,
                                              salesOrderId: activeSelectedOrder.id,
                                            });
                                            setAtpModalOpen(true);
                                          },
                                        },
                                        ...(!shipClosed &&
                                        isLiveServerConnected &&
                                        canEditOrders
                                          ? [
                                              {
                                                label: "Split Line",
                                                testId: `so-line-split-${line.line_no}`,
                                                disabled: lineOpenQty <= 0,
                                                title:
                                                  lineOpenQty <= 0
                                                    ? "No remaining quantity to split"
                                                    : undefined,
                                                onClick: () =>
                                                  openOrderRescue("split", activeSelectedOrder, line),
                                              },
                                              {
                                                label: "Swap SKU",
                                                testId: `so-line-swap-${line.line_no}`,
                                                disabled: isPartiallyShippedLine,
                                                title: isPartiallyShippedLine
                                                  ? partialShipRewriteHint
                                                  : undefined,
                                                onClick: () =>
                                                  openOrderRescue("swap", activeSelectedOrder, line),
                                              },
                                              {
                                                label: "Change Plant",
                                                testId: `so-line-plant-${line.line_no}`,
                                                onClick: () =>
                                                  openOrderRescue("plant", activeSelectedOrder, line),
                                              },
                                            ]
                                          : []),
                                        ...(!shipClosed &&
                                        isLiveServerConnected &&
                                        !caps.is_agent &&
                                        (caps.can_write_sales ||
                                          caps.can_configure_quote ||
                                          caps.is_admin) &&
                                        (Boolean(line.is_configured_mto) ||
                                          configuratorFamilies.length > 0)
                                          ? [
                                              {
                                                label: "Reconfigure Variant",
                                                testId: `so-line-reconfigure-${line.line_no}`,
                                                disabled: isPartiallyShippedLine,
                                                title: isPartiallyShippedLine
                                                  ? partialShipRewriteHint
                                                  : undefined,
                                                onClick: () =>
                                                  openOrderRescue(
                                                    "reconfigure",
                                                    activeSelectedOrder,
                                                    line,
                                                  ),
                                              },
                                            ]
                                          : []),
                                        ...(isConfiguredMto && canReleaseMto
                                          ? [
                                              {
                                                label: isReleasingMto
                                                  ? "Releasing…"
                                                  : "Release MTO Work Order",
                                                disabled: shipClosed || isReleasingMto,
                                                dividerBefore: true,
                                                testId: `so-line-release-mto-${line.line_no}`,
                                                onClick: () =>
                                                  void handleReleaseMtoWorkOrder(
                                                    activeSelectedOrder,
                                                    line,
                                                  ),
                                              },
                                            ]
                                          : []),
                                      ]}
                                      menuLabel={`Actions for line ${line.line_no}`}
                                    />
                                  </td>
                                </tr>
                              );
                            })}
                          </tbody>
                        </table>
                      </div>
                    </div>

                    <hr className="drawer-divider" />

                    {/* Delivery, credit, and addresses */}
                    <div data-testid="so-partners-addresses-card">
                      <h3 className="drawer-section-title">Delivery, credit &amp; addresses</h3>
                      <div className="kv-list">
                        <span className="kv-k">Order Date</span>
                        <span
                          className="kv-v num"
                          title={activeSelectedOrder.order_date || undefined}
                        >
                          {formatShortDate(activeSelectedOrder.order_date, true)}
                        </span>
                        <span className="kv-k">Requested Ship</span>
                        <span
                          className="kv-v num"
                          title={activeSelectedOrder.requested_date || undefined}
                          style={dateMismatch ? { color: "var(--warn-ink)" } : undefined}
                        >
                          {activeSelectedOrder.requested_date
                            ? formatShortDate(activeSelectedOrder.requested_date, true)
                            : "Not set"}
                        </span>
                        <span className="kv-k">Plant</span>
                        <span className="kv-v mono">{activeSelectedOrder.plant_id}</span>
                        <span className="kv-k">Payment Terms</span>
                        <span className="kv-v">
                          Net {activeSelectedOrder.payment_terms_days ?? 30} days
                        </span>
                        <span className="kv-k">Credit Status</span>
                        <span
                          className="kv-v"
                          style={{
                            color: hasCreditBlocker
                              ? "var(--err-ink)"
                              : activeSelectedOrder.credit_status === "released"
                                ? "var(--ok-ink)"
                                : "var(--ink-primary)",
                          }}
                        >
                          {hasCreditBlocker
                            ? "Blocked — Credit hold / limit"
                            : activeSelectedOrder.credit_status === "released"
                              ? "Finance released"
                              : "Good standing"}
                        </span>
                        {activeDiagnostics?.customer?.credit_limit && (
                          <>
                            <span className="kv-k">Credit Exposure</span>
                            <span className="kv-v num">
                              {formatMoney(
                                activeDiagnostics.customer.total_exposure,
                                activeSelectedOrder.currency,
                              )}{" "}
                              /{" "}
                              {formatMoney(
                                activeDiagnostics.customer.credit_limit,
                                activeSelectedOrder.currency,
                              )}
                            </span>
                          </>
                        )}
                        <span className="kv-k">Delivery Block</span>
                        <span
                          className="kv-v"
                          style={{
                            color: effectiveDeliveryBlock ? "var(--err-ink)" : "var(--ink-secondary)",
                          }}
                        >
                          {effectiveDeliveryBlock ?? "None"}
                        </span>
                        <span className="kv-k">Billing Block</span>
                        <span
                          className="kv-v"
                          style={{
                            color: effectiveBillingBlock ? "var(--warn-ink)" : "var(--ink-secondary)",
                          }}
                        >
                          {effectiveBillingBlock ?? "None"}
                        </span>
                        <span className="kv-k">Sold-To / Payer</span>
                        <span className="kv-v">
                          {activeSelectedOrder.partners?.sold_to || custName}
                          {activeSelectedOrder.partners?.payer_name &&
                          activeSelectedOrder.partners.payer_name !==
                            (activeSelectedOrder.partners?.sold_to || custName)
                            ? ` · Payer: ${activeSelectedOrder.partners.payer_name}`
                            : ""}
                        </span>
                        <span className="kv-k">Ship-To</span>
                        <span className="kv-v">
                          {formatPostalAddress(
                            activeSelectedOrder.ship_to ?? custObj?.shipping_address,
                          ) || "Missing ship-to address"}
                        </span>
                        <span className="kv-k">Bill-To</span>
                        <span className="kv-v">
                          {formatPostalAddress(
                            activeSelectedOrder.bill_to ?? custObj?.billing_address,
                          ) || "Missing bill-to address"}
                        </span>
                      </div>
                    </div>

                    <hr className="drawer-divider" />

                    {/* Unified Escalations Hub Tickets & Composer inside Order Drawer */}
                    <div data-testid="so-escalations-section">
                      <div
                        style={{
                          display: "flex",
                          alignItems: "center",
                          justifyContent: "space-between",
                          gap: 8,
                          marginBottom: 8,
                        }}
                      >
                        <h3 className="drawer-section-title" style={{ margin: 0 }}>
                          Escalations ({activeOrderHubEscalations.length})
                        </h3>
                        <button
                          type="button"
                          className="btn-link"
                          style={{ fontSize: "11.5px" }}
                          onClick={() => {
                            setOrderDrawerOpen(false);
                            selectSubtab("escalations");
                          }}
                        >
                          Open Escalations Hub →
                        </button>
                      </div>

                      {orderHubEscalationsQuery.isLoading && activeOrderHubEscalations.length === 0 ? (
                        <div className="cell-muted" style={{ marginBottom: 10 }}>
                          Loading linked Escalations Hub tickets…
                        </div>
                      ) : activeOrderHubEscalations.length === 0 ? (
                        <div
                          style={{
                            display: "flex",
                            alignItems: "center",
                            justifyContent: "space-between",
                            gap: 8,
                            flexWrap: "wrap",
                            marginBottom: 10,
                          }}
                        >
                          <span className="cell-muted">
                            No escalations linked to this order yet.
                          </span>
                          {canLogEscalation && (
                            <button
                              type="button"
                              className="btn"
                              data-testid="so-drawer-empty-log-escalation-btn"
                              style={{ minHeight: 26, padding: "2px 9px", fontSize: "12px" }}
                              onClick={() => {
                                if (!escTitle.trim()) {
                                  const firstBlocker = primaryErrorBlocker ?? blockers[0];
                                  setEscTitle(
                                    firstBlocker
                                      ? `${activeSelectedOrder.id}: ${firstBlocker.title}`
                                      : `Escalation for ${activeSelectedOrder.id}`,
                                  );
                                }
                                escFormRef.current?.scrollIntoView({ behavior: "smooth", block: "center" });
                                escFormRef.current
                                  ?.querySelector<HTMLInputElement>('[data-testid="so-esc-title-input"]')
                                  ?.focus();
                              }}
                            >
                              <Plus size={12} />
                              <span>Log escalation</span>
                            </button>
                          )}
                        </div>
                      ) : (
                        <div
                          style={{
                            display: "flex",
                            flexDirection: "column",
                            gap: 10,
                            marginBottom: 12,
                          }}
                        >
                          {activeOrderHubEscalations.map((ticket) => {
                            const isClosedTicket =
                              ticket.status === "resolved" || ticket.status === "closed";
                            const slaText = isClosedTicket
                              ? "Completed"
                              : ticket.is_overdue
                                ? `Overdue ${Math.abs(ticket.hours_remaining ?? 0).toFixed(1)}h`
                                : ticket.hours_remaining != null
                                  ? `${ticket.hours_remaining.toFixed(1)}h left`
                                  : "";
                            return (
                              <div
                                key={ticket.id}
                                data-testid={`so-hub-escalation-${ticket.id}`}
                                className={`issue-row${isClosedTicket ? " warn" : ""}`}
                                style={{
                                  borderLeftColor: isClosedTicket
                                    ? "var(--ok-dot)"
                                    : ticket.priority === "urgent" || ticket.is_overdue
                                      ? "var(--err-dot)"
                                      : "var(--warn-dot)",
                                  opacity: isClosedTicket ? 0.78 : 1,
                                }}
                              >
                                <div className="issue-head">
                                  <span>
                                    <span className="mono">{ticket.id}</span> · {ticket.title}
                                  </span>
                                  <div style={{ display: "flex", alignItems: "center", gap: 6, flexShrink: 0 }}>
                                    <span
                                      className="issue-tag"
                                      style={{ whiteSpace: "nowrap", flexShrink: 0 }}
                                    >
                                      {formatHubDepartmentLabel(ticket.department)} ·{" "}
                                      {formatStatusLabel(ticket.priority)}
                                    </span>
                                    {canLogEscalation && !isClosedTicket && (
                                      <select
                                        className="select inline-select"
                                        aria-label={`Status for ${ticket.id}`}
                                        data-testid={`so-esc-status-${ticket.id}`}
                                        disabled={patchingEscId === ticket.id}
                                        value={ticket.status}
                                        style={{ fontSize: "11.5px", padding: "2px 6px" }}
                                        onChange={(e) =>
                                          void handlePatchOrderEscalationStatus(
                                            ticket.id,
                                            e.target.value,
                                          )
                                        }
                                      >
                                        <option value="open">Open</option>
                                        <option value="in_progress">In Progress</option>
                                        <option value="waiting_on_requester">Waiting Requester</option>
                                      </select>
                                    )}
                                  </div>
                                </div>
                                {ticket.summary && (
                                  <div className="issue-desc">{ticket.summary}</div>
                                )}
                                <div
                                  style={{
                                    display: "flex",
                                    justifyContent: "space-between",
                                    alignItems: "center",
                                    gap: 8,
                                    flexWrap: "wrap",
                                    fontSize: "11.5px",
                                    color: "var(--ink-muted)",
                                  }}
                                >
                                  <span>
                                    {ticket.assignee_user_name ||
                                      (ticket.assignee_role
                                        ? formatEnumLabel(ticket.assignee_role)
                                        : "Unassigned")}
                                    {slaText ? ` · ${slaText}` : ""}
                                    {(ticket.comment_count ?? 0) > 0
                                      ? ` · ${ticket.comment_count} comment${ticket.comment_count === 1 ? "" : "s"}`
                                      : ""}
                                    {(ticket.attachment_count ?? 0) > 0
                                      ? ` · ${ticket.attachment_count} file${ticket.attachment_count === 1 ? "" : "s"}`
                                      : ""}
                                  </span>
                                  <button
                                    type="button"
                                    className="btn-link"
                                    style={{ fontSize: "11.5px" }}
                                    data-testid={`so-esc-open-hub-${ticket.id}`}
                                    onClick={() => {
                                      setFocusEscalationId(ticket.id);
                                      setOrderDrawerOpen(false);
                                      selectSubtab("escalations");
                                    }}
                                  >
                                    Open thread →
                                  </button>
                                </div>
                              </div>
                            );
                          })}
                        </div>
                      )}

                      {canLogEscalation && (
                        <form
                          ref={escFormRef}
                          data-testid="so-log-escalation-form"
                          onSubmit={(e) => void handleCreateOrderEscalation(e)}
                          style={{
                            display: "flex",
                            flexDirection: "column",
                            gap: 8,
                            paddingTop: 8,
                            borderTop: "1px solid var(--line-subtle)",
                          }}
                        >
                          <div style={{ display: "grid", gridTemplateColumns: "1fr 1fr 88px", gap: 6 }}>
                            <select
                              className="select"
                              aria-label="Target department"
                              data-testid="so-esc-dept-select"
                              value={escDept}
                              onChange={(e) =>
                                setEscDept(
                                  e.target.value as
                                    | "finance"
                                    | "engineering"
                                    | "operations"
                                    | "quality"
                                    | "sales",
                                )
                              }
                            >
                              <option value="finance">Finance</option>
                              <option value="engineering">Engineering</option>
                              <option value="operations">Operations</option>
                              <option value="quality">Quality</option>
                              <option value="sales">Sales</option>
                            </select>
                            <select
                              className="select"
                              aria-label="Priority"
                              data-testid="so-esc-priority-select"
                              value={escPriority}
                              onChange={(e) =>
                                setEscPriority(
                                  e.target.value as "low" | "normal" | "high" | "urgent",
                                )
                              }
                            >
                              <option value="low">Low Priority</option>
                              <option value="normal">Normal Priority</option>
                              <option value="high">High Priority</option>
                              <option value="urgent">Urgent Priority</option>
                            </select>
                            <input
                              type="number"
                              min={1}
                              max={720}
                              className="input mono num"
                              data-testid="so-esc-sla-input"
                              value={escSlaHours}
                              onChange={(e) => setEscSlaHours(e.target.value)}
                              placeholder="SLA (h)"
                              aria-label="SLA hours"
                              title="Leave blank to use default SLA by priority"
                            />
                          </div>
                          <select
                            className="select"
                            aria-label="Assign team member"
                            data-testid="so-esc-assignee-select"
                            value={escAssigneeUserId}
                            onChange={(e) => setEscAssigneeUserId(e.target.value)}
                          >
                            <option value="">Auto-route to department role</option>
                            {(tenantMembersQuery.data?.members ?? [])
                              .filter((m) => m.is_active !== false)
                              .map((m) => (
                                <option key={m.user_id} value={m.user_id}>
                                  {m.display_name || m.email}
                                  {m.roles?.length
                                    ? ` (${m.roles.map(formatEnumLabel).join(", ")})`
                                    : ""}
                                </option>
                              ))}
                          </select>
                          <input
                            className="input"
                            data-testid="so-esc-title-input"
                            value={escTitle}
                            onChange={(e) => setEscTitle(e.target.value)}
                            placeholder="Escalation subject (e.g. Expedite credit limit review)"
                            aria-label="Escalation subject"
                            required
                          />
                          <textarea
                            className="textarea"
                            rows={2}
                            data-testid="so-esc-summary-input"
                            value={escSummary}
                            onChange={(e) => setEscSummary(e.target.value)}
                            placeholder="Context, blocker details, or requested recovery action…"
                            aria-label="Escalation details"
                          />
                          <div style={{ display: "flex", justifyContent: "flex-end" }}>
                            <button
                              type="submit"
                              className="btn btn-primary"
                              data-testid="so-log-escalation-submit"
                              disabled={submittingEscalation || !escTitle.trim()}
                            >
                              <Send size={12} />
                              <span>
                                {submittingEscalation ? "Creating…" : "Create Escalation Ticket"}
                              </span>
                            </button>
                          </div>
                        </form>
                      )}

                      {(activeSelectedOrder.notes ?? []).length > 0 && (
                        <details
                          style={{
                            marginTop: 12,
                            paddingTop: 8,
                            borderTop: "1px solid var(--line-subtle)",
                          }}
                        >
                          <summary
                            style={{
                              cursor: "pointer",
                              fontSize: "11.5px",
                              color: "var(--ink-muted)",
                              fontWeight: 550,
                            }}
                          >
                            Order Audit Trail ({(activeSelectedOrder.notes ?? []).length})
                          </summary>
                          <div
                            style={{
                              display: "flex",
                              flexDirection: "column",
                              gap: 6,
                              marginTop: 8,
                            }}
                          >
                            {[...(activeSelectedOrder.notes ?? [])].reverse().map((note) => {
                              const kindInfo = noteKindMeta(note.kind);
                              return (
                                <div
                                  key={note.id}
                                  style={{
                                    padding: "6px 8px",
                                    borderRadius: "var(--radius-sm)",
                                    border: "1px solid var(--line-subtle)",
                                    background: "var(--bg-subtle)",
                                    fontSize: "12px",
                                  }}
                                >
                                  <div
                                    style={{
                                      display: "flex",
                                      justifyContent: "space-between",
                                      gap: 6,
                                    }}
                                  >
                                    <strong>
                                      {kindInfo.label}
                                      {note.department ? ` · ${note.department}` : ""}
                                    </strong>
                                    {note.proposal_id && (
                                      <button
                                        type="button"
                                        className="btn-link mono"
                                        style={{ fontSize: "11.5px" }}
                                        onClick={() => {
                                          setFocusedProposalId(note.proposal_id!);
                                          navigate("ops.review");
                                        }}
                                      >
                                        {note.proposal_id} →
                                      </button>
                                    )}
                                  </div>
                                  <div style={{ marginTop: 2, color: "var(--ink-secondary)" }}>
                                    {note.body}
                                  </div>
                                  <div
                                    style={{
                                      marginTop: 2,
                                      fontSize: "11px",
                                      color: "var(--ink-muted)",
                                    }}
                                  >
                                    {note.author} · {formatNoteTimestamp(note.created_at)}
                                  </div>
                                </div>
                              );
                            })}
                          </div>
                        </details>
                      )}
                    </div>
                  </div>
                </aside>
              </>
            );
          })()}
        </div>
      )}

      {/* =====================================================================
       * TAB 1B: CENTRAL ESCALATIONS & WORKAROUNDS QUEUE
       * ===================================================================== */}
      {subtab === "escalations" && (
        <SalesEscalationsPanel
          tenant={activeTenant}
          company={activeCompany}
          isLiveServerConnected={isLiveServerConnected}
          focusEscalationId={focusEscalationId}
          onFocusConsumed={() => setFocusEscalationId(null)}
          autoOpenCreate={autoOpenEscalationCreate}
          initialCreateDepartment={initialEscalationDept}
          onAutoOpenCreateConsumed={() => {
            setAutoOpenEscalationCreate(false);
            setInitialEscalationDept(null);
          }}
          onOpenOrder={(orderId) => {
            setSelectedSoId(orderId);
            setOrderDrawerOpen(true);
            selectSubtab("orders");
          }}
          onOpenProposal={(proposalId) => {
            setFocusedProposalId(proposalId);
            navigate("ops.review");
          }}
          onInspect={inspect}
          onToast={pushToast}
          onError={reportApiError}
        />
      )}

      {/* =====================================================================
       * TAB 1C: B2B CUSTOMERS (360)
       * ===================================================================== */}
      {subtab === "customers" && (
        <SalesCustomer360Panel
          tenant={activeTenant}
          company={activeCompany}
          isLiveServerConnected={isLiveServerConnected}
          showHanaTabs={profileConfig.showHanaTabs}
          customers={liveCustomers}
          focusCustomerId={focusCustomerId}
          onFocusConsumed={() => setFocusCustomerId(null)}
          onOpenOrder={(orderId) => {
            setSelectedSoId(orderId);
            setOrderDrawerOpen(true);
            selectSubtab("orders");
          }}
          onOpenQuote={(quoteId) => {
            setFocusedQuoteId(quoteId);
            setSubtab("quotes");
          }}
          onCreateOrderForCustomer={(custId) => {
            setEditingOrderEntry(null);
            setSoPrefill({ customerId: custId, lines: [] });
            setSoModalOpen(true);
          }}
          onOpenBooksReceivables={() => navigate("books.money-in")}
          onRequestFinanceRelease={(custId, custName) => {
            const cust = customerMap.get(custId);
            const heldOrder = salesOrderEntries.find((e) => {
              if (e.data.customer_id !== custId || isOrderClosedStatus(e.data.status)) {
                return false;
              }
              const cs = (e.data.credit_status ?? "").toLowerCase();
              return (
                cs === "blocked" ||
                Boolean(cust?.credit_hold && cs !== "released") ||
                Boolean(e.data.delivery_block?.trim()) ||
                Boolean(e.data.billing_block?.trim())
              );
            });
            if (heldOrder) {
              setSelectedSoId(heldOrder.id);
              setSubtab("orders");
              setOrderDrawerOpen(true);
              openBlocksDrawerFor(heldOrder.data);
            } else if (!isLiveServerConnected) {
              pushToast({
                tone: "info",
                title: "Connect to your workspace to submit a Finance release escalation",
              });
            } else {
              void (async () => {
                try {
                  const res = await bomcadApi.createHubEscalation(activeTenant, {
                    company: activeCompany,
                    department: "finance",
                    title: `Finance release requested for ${custName}`,
                    summary: `Customer account ${custName} (${custId}) has no open orders on hold; requesting Finance review of account credit hold, credit limit, or customer-level blocks.`,
                    priority: "high",
                    pre_order: true,
                    entity_kind: "customer",
                    entity_id: custId,
                    customer_id: custId,
                    customer_name: custName,
                  });
                  const ticketId = String(
                    res.id ?? (res.escalation as Record<string, unknown> | undefined)?.id ?? "",
                  );
                  await Promise.all([
                    queryClient.invalidateQueries({ queryKey: ["hub-escalations-summary", activeTenant] }),
                    queryClient.invalidateQueries({ queryKey: ["hub-escalations", activeTenant] }),
                  ]);
                  pushToast({
                    tone: "ok",
                    title: ticketId
                      ? `Created Finance Escalation ${ticketId}`
                      : `Created Finance escalation for ${custName}`,
                    detail: "Logged in Escalations Hub for Finance account review.",
                  });
                  if (ticketId) {
                    setFocusEscalationId(ticketId);
                    selectSubtab("escalations");
                  }
                } catch (err) {
                  reportApiError(`Request Finance release for ${custName}`, err);
                }
              })();
            }
          }}
          onInspect={inspect}
          onToast={pushToast}
          onError={reportApiError}
        />
      )}

      {/* =====================================================================
       * TAB 2: QUOTES (STANDARD MULTI-LINE OR CNC QUANTITY-BREAK + UNIFIED LIST)
       * ===================================================================== */}
      {subtab === "quotes" && (
        <div
          data-testid="sales-quotes-panel"
          style={{ display: "flex", flexDirection: "column", gap: "var(--gap-md)" }}
        >
          {/* Quote Mode Toggle */}
          <div
            style={{
              display: "flex",
              alignItems: "center",
              justifyContent: "space-between",
              flexWrap: "wrap",
              gap: 10,
            }}
          >
            <div className="segmented" role="group" aria-label="Quote builder mode">
              <button
                type="button"
                className={quoteMode === "standard" ? "active" : undefined}
                data-testid="quote-mode-standard"
                onClick={() => setQuoteMode("standard")}
              >
                <FileText size={13} />
                <span>Standard Multi-Line Quote</span>
              </button>
              <button
                type="button"
                className={quoteMode === "cnc" ? "active" : undefined}
                data-testid="quote-mode-cnc"
                onClick={() => setQuoteMode("cnc")}
              >
                <Calculator size={13} />
                <span>CNC Quantity-Break Quote</span>
              </button>
            </div>
            <div style={{ display: "flex", alignItems: "center", gap: 10, flexWrap: "wrap" }}>
              <span style={{ fontSize: "var(--text-xs)", color: "var(--text-muted)" }}>
                {quoteMode === "standard"
                  ? "Build a multi-line customer quote and convert it directly into a Sales Order."
                  : "Amortize setup, NRE, and outside processing across mutually exclusive quantity tiers."}
              </span>
            </div>
          </div>

          {/* Standard Multi-Line Quote Builder */}
          {quoteMode === "standard" && (
            <div className="card" data-testid="standard-quote-builder">
              <div className="card-header">
                <h2 className="card-title">
                  <FileText size={14} />
                  <span>New Standard Quote</span>
                </h2>
                <span className="badge badge-teal mono">{stdQuoteNumber}</span>
              </div>
              <div
                className="card-body"
                style={{ display: "flex", flexDirection: "column", gap: "var(--gap-md)" }}
              >
                <div className="form-grid">
                  <div className="field">
                    <label htmlFor="std-quote-no">Quote Number</label>
                    <input
                      id="std-quote-no"
                      className="input mono"
                      value={stdQuoteNumber}
                      onChange={(e) => setStdQuoteNumber(e.target.value)}
                    />
                  </div>
                  <div className="field">
                    <label htmlFor="std-quote-customer">Customer</label>
                    {liveCustomers.length > 0 ? (
                      <select
                        id="std-quote-customer"
                        data-testid="std-quote-customer-select"
                        className="select"
                        value={stdCustomerId}
                        onChange={(e) => {
                          const nextCustId = e.target.value;
                          setStdCustomerId(nextCustId);
                          const c = customerMap.get(nextCustId);
                          if (c) setStdCustomerName(c.name);
                          if (isLiveServerConnected) {
                            for (const row of stdLines) {
                              if (row.item_id.trim()) {
                                void lookupStandardQuoteLinePrice(
                                  row.key,
                                  row.item_id,
                                  row.qty,
                                  nextCustId,
                                  true,
                                );
                              }
                            }
                          }
                        }}
                      >
                        <option value="">Select customer…</option>
                        {liveCustomers.map((c) => (
                          <option key={c.id} value={c.id}>
                            {c.data.name} ({c.data.code || c.id})
                            {c.data.customer_tier ? ` · ${c.data.customer_tier}` : ""}
                          </option>
                        ))}
                      </select>
                    ) : (
                      <input
                        id="std-quote-customer"
                        className="input"
                        value={stdCustomerName}
                        onChange={(e) => {
                          setStdCustomerName(e.target.value);
                          setStdCustomerId(e.target.value);
                        }}
                        placeholder="Customer name or ID"
                      />
                    )}
                  </div>
                  <div className="field">
                    <label htmlFor="std-quote-title">Quote Title / Reference</label>
                    <input
                      id="std-quote-title"
                      className="input"
                      value={stdTitle}
                      onChange={(e) => setStdTitle(e.target.value)}
                      placeholder="e.g. Q3 Spare Parts Package"
                    />
                  </div>
                  <div className="field">
                    <label htmlFor="std-quote-valid">Valid Until</label>
                    <input
                      id="std-quote-valid"
                      type="date"
                      className="input mono"
                      value={stdValidUntil}
                      onChange={(e) => setStdValidUntil(e.target.value)}
                    />
                  </div>
                </div>

                <div className="table-wrap">
                  <table className="data-table">
                    <thead>
                      <tr>
                        <th style={{ minWidth: 165 }}>Part (Optional)</th>
                        <th style={{ minWidth: 195 }}>Description</th>
                        <th className="align-right" style={{ width: 84 }}>Qty</th>
                        <th style={{ width: 80 }}>Unit</th>
                        <th className="align-right" style={{ width: 110 }}>Unit Price</th>
                        <th className="align-right" style={{ width: 110 }}>Extended</th>
                        <th style={{ width: 40 }} aria-label="Remove line" />
                      </tr>
                    </thead>
                    <tbody>
                      {stdLines.map((l, idx) => {
                        const ext = parseDecimal(l.qty) * parseDecimal(l.unit_price);
                        const lookup = stdLinePriceLookups[l.key];
                        const enteredPriceNum = parseDecimal(l.unit_price);
                        const floorNum = lookup ? parseDecimal(lookup.floor_unit_price) : 0;
                        const breachesFloor =
                          Boolean(lookup) &&
                          (lookup.below_margin_floor ||
                            lookup.requires_pricing_approval ||
                            (floorNum > 0 && enteredPriceNum > 0 && enteredPriceNum < floorNum));
                        const appliedDiscPct = lookup
                          ? parseDecimal(lookup.applied_discount_pct)
                          : 0;
                        const selectedStdCustomer = stdCustomerId
                          ? customerMap.get(stdCustomerId)
                          : undefined;

                        return (
                          <tr key={l.key} style={{ cursor: "default" }}>
                            <td>
                              {liveItems.length > 0 ? (
                                <select
                                  className="select"
                                  aria-label={`Quote line ${idx + 1} part`}
                                  data-testid={`std-quote-line-item-${idx}`}
                                  value={l.item_id}
                                  onChange={(e) => {
                                    const val = e.target.value;
                                    const found = liveItems.find(
                                      (it) => it.id === val || it.data.sku === val,
                                    );
                                    const nextPartId = found ? found.data.id || found.id : val;
                                    setStdLines((prev) =>
                                      prev.map((row) =>
                                        row.key !== l.key
                                          ? row
                                          : found
                                            ? {
                                                ...row,
                                                item_id: nextPartId,
                                                description: found.data.name || found.data.sku,
                                                unit: normalizeOrderUnit(found.data.base_unit),
                                                unit_price:
                                                  parseDecimal(found.data.default_sell_price) > 0
                                                    ? parseDecimal(
                                                        found.data.default_sell_price,
                                                      ).toFixed(2)
                                                    : row.unit_price,
                                              }
                                            : { ...row, item_id: val },
                                      ),
                                    );
                                    if (nextPartId && isLiveServerConnected) {
                                      void lookupStandardQuoteLinePrice(
                                        l.key,
                                        nextPartId,
                                        l.qty,
                                        stdCustomerId,
                                        true,
                                      );
                                    } else {
                                      setStdLinePriceLookups((prev) => {
                                        const next = { ...prev };
                                        delete next[l.key];
                                        return next;
                                      });
                                    }
                                  }}
                                >
                                  <option value="">Custom item…</option>
                                  {liveItems.map((it) => (
                                    <option key={it.id} value={it.data.id || it.id}>
                                      {it.data.sku || it.id} — {it.data.name}
                                    </option>
                                  ))}
                                </select>
                              ) : (
                                <input
                                  className="input mono"
                                  value={l.item_id}
                                  onChange={(e) =>
                                    setStdLines((prev) =>
                                      prev.map((row) =>
                                        row.key === l.key
                                          ? { ...row, item_id: e.target.value }
                                          : row,
                                      ),
                                    )
                                  }
                                  placeholder="Part / SKU"
                                />
                              )}
                            </td>
                            <td>
                              <input
                                className="input"
                                value={l.description}
                                onChange={(e) =>
                                  setStdLines((prev) =>
                                    prev.map((row) =>
                                      row.key === l.key
                                        ? { ...row, description: e.target.value }
                                        : row,
                                    ),
                                  )
                                }
                                placeholder="Product or service description"
                              />
                            </td>
                            <td className="align-right">
                              <input
                                type="number"
                                min={1}
                                step="any"
                                className="input mono num"
                                data-testid={`std-quote-line-qty-${idx}`}
                                value={l.qty}
                                onChange={(e) => {
                                  const nextQty = e.target.value;
                                  setStdLines((prev) =>
                                    prev.map((row) =>
                                      row.key === l.key ? { ...row, qty: nextQty } : row,
                                    ),
                                  );
                                  if (l.item_id.trim() && isLiveServerConnected) {
                                    void lookupStandardQuoteLinePrice(
                                      l.key,
                                      l.item_id,
                                      nextQty,
                                      stdCustomerId,
                                      true,
                                    );
                                  }
                                }}
                              />
                            </td>
                            <td>
                              <input
                                className="input mono"
                                value={l.unit}
                                onChange={(e) =>
                                  setStdLines((prev) =>
                                    prev.map((row) =>
                                      row.key === l.key ? { ...row, unit: e.target.value } : row,
                                    ),
                                  )
                                }
                              />
                            </td>
                            <td className="align-right">
                              <input
                                type="number"
                                min={0}
                                step="0.01"
                                className="input mono num"
                                data-testid={`std-quote-line-price-${idx}`}
                                value={l.unit_price}
                                onChange={(e) => {
                                  const nextPrice = e.target.value;
                                  setStdLines((prev) =>
                                    prev.map((row) =>
                                      row.key === l.key
                                        ? { ...row, unit_price: nextPrice }
                                        : row,
                                    ),
                                  );
                                  if (l.item_id.trim() && isLiveServerConnected) {
                                    void lookupStandardQuoteLinePrice(
                                      l.key,
                                      l.item_id,
                                      l.qty,
                                      stdCustomerId,
                                      false,
                                      nextPrice,
                                    );
                                  }
                                }}
                              />
                              {lookup && (
                                <div style={{ marginTop: 4, textAlign: "right" }}>
                                  {breachesFloor ? (
                                    <div
                                      data-testid={`std-quote-line-margin-alert-${idx}`}
                                      style={{
                                        display: "inline-flex",
                                        flexDirection: "column",
                                        alignItems: "flex-end",
                                        gap: 2,
                                      }}
                                    >
                                      <span className="badge badge-red mono">
                                        Below floor (
                                        {formatMoney(lookup.floor_unit_price, lookup.currency)})
                                      </span>
                                      <button
                                        type="button"
                                        className="btn btn-ghost"
                                        style={{ fontSize: "11px", padding: "1px 4px" }}
                                        onClick={() =>
                                          setStdLines((prev) =>
                                            prev.map((row) =>
                                              row.key === l.key
                                                ? {
                                                    ...row,
                                                    unit_price: parseDecimal(
                                                      lookup.net_unit_price,
                                                    ).toFixed(2),
                                                  }
                                                : row,
                                            ),
                                          )
                                        }
                                      >
                                        Use {formatMoney(lookup.net_unit_price, lookup.currency)}
                                      </button>
                                    </div>
                                  ) : (
                                    <span
                                      className={`badge ${
                                        appliedDiscPct > 0 || lookup.price_list_id
                                          ? "badge-teal"
                                          : "badge-neutral"
                                      } mono`}
                                      data-testid={`std-quote-line-vk11-${idx}`}
                                      style={{ fontSize: "10.5px", padding: "1px 6px" }}
                                      title={
                                        lookup.applied_rules.length > 0
                                          ? `${showSapCodes ? "VK11 " : ""}Applied: ${lookup.applied_rules
                                              .map((r) =>
                                                showSapCodes
                                                  ? r
                                                  : r.replace(/^VK11:\s*/i, ""),
                                              )
                                              .join(", ")}`
                                          : lookup.price_list_id
                                            ? `Price List ${lookup.price_list_id}`
                                            : showSapCodes
                                              ? "VK11 Pricing Lookup"
                                              : "Price List Lookup"
                                      }
                                    >
                                      <Tag size={9} />
                                      <span>
                                        {[
                                          lookup.price_list_id ||
                                            (showSapCodes ? "VK11" : "Price List"),
                                          selectedStdCustomer?.customer_tier || "",
                                          appliedDiscPct > 0
                                            ? `-${lookup.applied_discount_pct}%`
                                            : "",
                                          lookup.applied_rules[0] && appliedDiscPct === 0
                                            ? showSapCodes
                                              ? lookup.applied_rules[0]
                                              : lookup.applied_rules[0].replace(/^VK11:\s*/i, "")
                                            : "",
                                          `${parseDecimal(lookup.margin_pct).toFixed(0)}% GM`,
                                        ]
                                          .filter(Boolean)
                                          .join(" · ")}
                                      </span>
                                    </span>
                                  )}
                                </div>
                              )}
                            </td>
                            <td className="align-right money" style={{ fontWeight: 650 }}>
                              {formatMoney(ext)}
                            </td>
                            <td className="align-right">
                              {caps.can_write_sales && (
                                <button
                                  type="button"
                                  className="btn btn-icon btn-ghost"
                                  disabled={stdLines.length <= 1}
                                  onClick={() =>
                                    setStdLines((prev) =>
                                      prev.length > 1 ? prev.filter((row) => row.key !== l.key) : prev,
                                    )
                                  }
                                  aria-label="Remove quote line"
                                >
                                  <Trash2 size={13} />
                                </button>
                              )}
                            </td>
                          </tr>
                        );
                      })}
                    </tbody>
                    <tfoot>
                      <tr>
                        <td colSpan={2}>
                          {caps.can_write_sales && (
                            <button
                              type="button"
                              className="btn"
                              onClick={() =>
                                setStdLines((prev) => [
                                  ...prev,
                                  {
                                    key: `sq-${Date.now()}`,
                                    line_no: (prev.length + 1) * 10,
                                    item_id: "",
                                    description: "",
                                    qty: "1",
                                    unit: "ea",
                                    unit_price: "0.00",
                                  },
                                ])
                              }
                            >
                              <Plus size={12} />
                              <span>Add Line</span>
                            </button>
                          )}
                        </td>
                        <td colSpan={3} style={{ textAlign: "right", color: "var(--text-secondary)" }}>
                          Quote Total
                        </td>
                        <td className="align-right money">{formatMoney(stdQuoteGrandTotal)}</td>
                        <td />
                      </tr>
                    </tfoot>
                  </table>
                </div>

                <div className="field">
                  <label htmlFor="std-quote-notes">Customer Scope Notes (Optional)</label>
                  <input
                    id="std-quote-notes"
                    className="input"
                    value={stdNotes}
                    onChange={(e) => setStdNotes(e.target.value)}
                    placeholder="Lead time, shipping terms, or special notes shown on the PDF"
                  />
                </div>
              </div>
            </div>
          )}

          {/* CNC quantity-break quote builder */}
          {quoteMode === "cnc" && (
            <>
              <div className="card">
                <div className="card-header">
                  <h2 className="card-title">
                    <Calculator size={14} />
                    <span>CNC Quantity-Break Cost Model</span>
                  </h2>
                  <span className="badge badge-teal mono">{quoteNumber}</span>
                </div>
                <div className="card-body form-grid">
                  <div className="field">
                    <label htmlFor="cpq-quote-no">Quote Number</label>
                    <input
                      id="cpq-quote-no"
                      className="input mono"
                      value={quoteNumber}
                      onChange={(e) => setQuoteNumber(e.target.value)}
                    />
                  </div>
                  <div className="field">
                    <label htmlFor="cpq-customer">Customer</label>
                    <input
                      id="cpq-customer"
                      list="cpq-customer-list"
                      className="input"
                      value={customer}
                      onChange={(e) => {
                        const val = e.target.value;
                        setCustomer(val);
                        const match = liveCustomers.find(
                          (c) => c.data.name === val || c.id === val,
                        );
                        if (match) {
                          setCustomerId(match.id);
                          const addr = match.data.billing_address ?? match.data.shipping_address;
                          if (addr) {
                            if (addr.street) setCustomerStreet(addr.street);
                            if (addr.city) setCustomerCity(addr.city);
                            if (addr.state) setCustomerState(addr.state);
                            if (addr.postal_code) setCustomerPostal(addr.postal_code);
                            if (addr.country_iso2) setCustomerCountry(addr.country_iso2);
                          }
                        }
                      }}
                    />
                    <datalist id="cpq-customer-list">
                      {liveCustomers.map((c) => (
                        <option key={c.id} value={c.data.name || c.id} />
                      ))}
                    </datalist>
                  </div>
                  <div className="field">
                    <label htmlFor="cpq-part">Part ID</label>
                    <input
                      id="cpq-part"
                      className="input mono"
                      value={partId}
                      onChange={(e) => setPartId(e.target.value)}
                    />
                  </div>
                  <div className="field">
                    <label htmlFor="cpq-breaks">Quantity Breaks (comma-separated)</label>
                    <input
                      id="cpq-breaks"
                      className="input mono"
                      value={qtyBreaksInput}
                      onChange={(e) => {
                        setQtyBreaksInput(e.target.value);
                        setLiveMatrixTiers(null);
                      }}
                      placeholder="1, 10, 50, 250"
                    />
                  </div>
                  <div className="field">
                    <label htmlFor="cpq-setup">Setup &amp; Programming ($)</label>
                    <input
                      id="cpq-setup"
                      type="number"
                      className="input mono num"
                      value={setupCost}
                      onChange={(e) => {
                        setSetupCost(Number(e.target.value) || 0);
                        setLiveMatrixTiers(null);
                      }}
                    />
                  </div>
                  <div className="field">
                    <label htmlFor="cpq-cam-nre">CAM / Fixturing NRE ($)</label>
                    <input
                      id="cpq-cam-nre"
                      type="number"
                      className="input mono num"
                      value={camNreFlat}
                      onChange={(e) => {
                        setCamNreFlat(Number(e.target.value) || 0);
                        setLiveMatrixTiers(null);
                      }}
                    />
                  </div>
                  <div className="field">
                    <label htmlFor="cpq-mat-pc">Material / pc incl. Kerf ($)</label>
                    <input
                      id="cpq-mat-pc"
                      type="number"
                      step={0.5}
                      className="input mono num"
                      value={materialPerPc}
                      onChange={(e) => {
                        setMaterialPerPc(Number(e.target.value) || 0);
                        setLiveMatrixTiers(null);
                      }}
                    />
                  </div>
                  <div className="field">
                    <label htmlFor="cpq-cycle-min">Cycle Time (min / pc) @ $/hr</label>
                    <div style={{ display: "flex", gap: 6 }}>
                      <input
                        id="cpq-cycle-min"
                        type="number"
                        className="input mono num"
                        value={cycleMinutesPerPc}
                        onChange={(e) => {
                          setCycleMinutesPerPc(Number(e.target.value) || 0);
                          setLiveMatrixTiers(null);
                        }}
                        aria-label="Cycle minutes per piece"
                      />
                      <input
                        type="number"
                        className="input mono num"
                        value={machineRatePerHr}
                        onChange={(e) => {
                          setMachineRatePerHr(Number(e.target.value) || 0);
                          setLiveMatrixTiers(null);
                        }}
                        aria-label="Machine rate per hour"
                      />
                    </div>
                  </div>
                  <div className="field">
                    <label htmlFor="cpq-outside-min">Outside Process Min Lot / Per-Pc ($)</label>
                    <div style={{ display: "flex", gap: 6 }}>
                      <input
                        id="cpq-outside-min"
                        type="number"
                        className="input mono num"
                        value={outsideMinLot}
                        onChange={(e) => {
                          setOutsideMinLot(Number(e.target.value) || 0);
                          setLiveMatrixTiers(null);
                        }}
                        aria-label="Outside process minimum lot charge"
                      />
                      <input
                        type="number"
                        step={0.25}
                        className="input mono num"
                        value={outsidePerPc}
                        onChange={(e) => {
                          setOutsidePerPc(Number(e.target.value) || 0);
                          setLiveMatrixTiers(null);
                        }}
                        aria-label="Outside process per-piece rate"
                      />
                    </div>
                  </div>
                  <div className="field">
                    <label htmlFor="cpq-margin">Target Gross Margin (%) / Scrap (%)</label>
                    <div style={{ display: "flex", gap: 6 }}>
                      <input
                        id="cpq-margin"
                        type="number"
                        min={5}
                        max={75}
                        className="input mono num"
                        value={marginPct}
                        onChange={(e) => {
                          setMarginPct(Math.min(75, Math.max(5, Number(e.target.value) || 30)));
                          setLiveMatrixTiers(null);
                        }}
                      />
                      <input
                        type="number"
                        min={0}
                        max={40}
                        className="input mono num"
                        value={scrapPct}
                        onChange={(e) => {
                          setScrapPct(Math.min(40, Math.max(0, Number(e.target.value) || 0)));
                          setLiveMatrixTiers(null);
                        }}
                        aria-label="Scrap allowance percent"
                      />
                    </div>
                  </div>
                  <div className="field">
                    <label htmlFor="cpq-spec">Material &amp; Finish Spec</label>
                    <div style={{ display: "flex", gap: 6 }}>
                      <input
                        id="cpq-spec"
                        className="input"
                        value={materialSpec}
                        onChange={(e) => setMaterialSpec(e.target.value)}
                        placeholder="6061-T6"
                      />
                      <input
                        className="input"
                        value={finishSpec}
                        onChange={(e) => setFinishSpec(e.target.value)}
                        placeholder="Type III Anodize"
                        aria-label="Finish specification"
                      />
                    </div>
                  </div>
                  <div className="field">
                    <label htmlFor="cpq-address">Customer Address</label>
                    <div style={{ display: "flex", gap: 6 }}>
                      <input
                        id="cpq-address"
                        className="input"
                        value={customerStreet}
                        onChange={(e) => setCustomerStreet(e.target.value)}
                        placeholder="Street"
                      />
                      <input
                        className="input"
                        style={{ width: 96 }}
                        value={customerCity}
                        onChange={(e) => setCustomerCity(e.target.value)}
                        placeholder="City"
                        aria-label="Customer city"
                      />
                      <input
                        className="input mono"
                        style={{ width: 54 }}
                        value={customerState}
                        onChange={(e) => setCustomerState(e.target.value)}
                        placeholder="ST"
                        aria-label="Customer state"
                      />
                      <input
                        className="input mono"
                        style={{ width: 76 }}
                        value={customerPostal}
                        onChange={(e) => setCustomerPostal(e.target.value)}
                        placeholder="ZIP"
                        aria-label="Customer postal code"
                      />
                    </div>
                  </div>
                  <div className="field" style={{ display: "none" }}>
                    <input value={partDescription} onChange={(e) => setPartDescription(e.target.value)} />
                    <input value={revision} onChange={(e) => setRevision(e.target.value)} />
                    <input
                      value={leadDaysBase}
                      onChange={(e) => setLeadDaysBase(Number(e.target.value) || 7)}
                    />
                  </div>
                </div>
              </div>

              <div className="card">
                <div className="card-header">
                  <h2 className="card-title">
                    <ShoppingCart size={14} />
                    <span>Mutually Exclusive Quantity-Break Matrix</span>
                  </h2>
                  <div style={{ display: "flex", gap: 6 }}>
                    {liveMatrixTiers && <span className="badge badge-green">Active Price Matrix</span>}
                    <span className="badge badge-neutral">Independent quantity options</span>
                  </div>
                </div>
                <div className="table-wrap">
                  <table className="data-table">
                    <thead>
                      <tr>
                        <th className="align-right">Break Qty</th>
                        <th className="align-right">Setup / pc</th>
                        <th className="align-right">Material / pc</th>
                        <th className="align-right">Machining / pc</th>
                        <th className="align-right">Outside / pc</th>
                        <th className="align-right">Quoted Unit Price</th>
                        <th className="align-right">Extended Option Total</th>
                        <th className="align-right">Lead Time</th>
                      </tr>
                    </thead>
                    <tbody>
                      {tiers.map((tier) => (
                        <tr
                          key={tier.qty}
                          onClick={() =>
                            inspect({
                              id: `${quoteNumber}@QTY-${tier.qty}`,
                              kind: "Quantity Break Option",
                              area: "operations",
                              title: `${partId} · ${tier.qty} pcs for ${customer}`,
                              status: { label: `${tier.grossMarginPct.toFixed(1)}% GM`, tone: "teal" },
                              deepLink: `bomcad://${activeTenant}/operations/sales/${quoteNumber}?qty=${tier.qty}`,
                              sections: [
                                {
                                  title: "Pricing Breakdown",
                                  items: [
                                    { label: "Unit Price", value: formatMoney(tier.unitPrice), mono: true },
                                    { label: "Option Total", value: formatMoney(tier.extPrice), mono: true },
                                    { label: "Setup + NRE Amortized", value: formatMoney(tier.setupAlloc), mono: true },
                                    { label: "Outside Process / pc", value: formatMoney(tier.outsideUnit), mono: true },
                                    { label: "Lead Time", value: `${tier.leadDays} business days`, mono: true },
                                  ],
                                },
                              ],
                            })
                          }
                        >
                          <td className="align-right mono num" style={{ fontWeight: 700 }}>
                            {tier.qty} EA
                          </td>
                          <td className="align-right money">{formatMoney(tier.setupAlloc)}</td>
                          <td className="align-right money">{formatMoney(tier.materialUnit)}</td>
                          <td className="align-right money">{formatMoney(tier.machiningUnit)}</td>
                          <td className="align-right money">{formatMoney(tier.outsideUnit)}</td>
                          <td className="align-right money" style={{ fontWeight: 700, color: "var(--accent)" }}>
                            {formatMoney(tier.unitPrice)}
                          </td>
                          <td className="align-right money" style={{ fontWeight: 650 }}>
                            {formatMoney(tier.extPrice)}
                          </td>
                          <td className="align-right mono">{tier.leadDays}d</td>
                        </tr>
                      ))}
                    </tbody>
                  </table>
                </div>
              </div>
            </>
          )}

          {/* Unified Quotes & Mirrored Books Estimates Table */}
          <div className="card" data-testid="unified-quotes-card">
            <div className="card-header">
              <h2 className="card-title">
                <FileText size={14} />
                <span>Saved Quotes &amp; Customer Estimates</span>
              </h2>
              <span className="badge badge-teal mono">{unifiedQuotes.length} total</span>
            </div>
            {unifiedQuotes.length === 0 ? (
              <div
                className="card-body"
                style={{
                  display: "flex",
                  alignItems: "center",
                  justifyContent: "space-between",
                  flexWrap: "wrap",
                  gap: 12,
                }}
              >
                <span style={{ color: "var(--text-muted)", fontSize: "var(--text-sm)" }}>
                  No quotes or estimates saved yet. Save a quote above or create an estimate in Books → Money In.
                </span>
                <div style={{ display: "flex", alignItems: "center", gap: 8, flexWrap: "wrap" }}>
                  <button
                    type="button"
                    className="btn"
                    onClick={() => setPriceListsOpen(true)}
                  >
                    <Tag size={12} />
                    <span>Price Lists</span>
                  </button>
                  {caps.can_write_sales && (
                    <button
                      type="button"
                      className="btn btn-primary"
                      data-testid="quotes-empty-focus-builder-btn"
                      onClick={() => {
                        setQuoteMode("standard");
                        window.setTimeout(() => {
                          document.getElementById("std-quote-no")?.focus();
                        }, 20);
                      }}
                    >
                      <Plus size={13} />
                      <span>New Quote</span>
                    </button>
                  )}
                </div>
              </div>
            ) : (
              <div className="table-wrap">
                <table className="data-table">
                  <thead>
                    <tr>
                      <th>Quote #</th>
                      <th>Customer &amp; Title</th>
                      <th>Type</th>
                      <th className="align-right">Value / Tiers</th>
                      <th>Status</th>
                      <th className="align-right">Actions</th>
                    </tr>
                  </thead>
                  <tbody>
                    {unifiedQuotes.map((q) => {
                      const todayIso = todayIsoDate();
                      const statusLower = q.status.trim().toLowerCase();
                      const alreadyConverted =
                        statusLower === "converted" || Boolean(q.convertedSoId);
                      const isSuperseded = statusLower === "superseded";
                      const isDeclined = statusLower === "declined";
                      const isExpired =
                        statusLower === "expired" ||
                        (!alreadyConverted &&
                          !isSuperseded &&
                          !isDeclined &&
                          isIsoDateStrictlyBefore(q.validUntil, todayIso));
                      const isAccepted =
                        !isExpired && (statusLower === "accepted" || statusLower === "approved");
                      const displayStatusLabel = isExpired
                        ? "Expired"
                        : formatQuoteStatusDisplay(q.status);
                      const awardBlockReason = getQuoteAwardBlockReason(q, todayIso);
                      return (
                        <tr
                          key={q.id}
                          className={q.id === focusedQuoteId ? "selected" : undefined}
                          data-testid={`quote-row-${q.id}`}
                          onClick={() => {
                            setFocusedQuoteId(q.id);
                            inspect({
                              id: q.id,
                              kind:
                                q.source === "books_estimate"
                                  ? "Customer Estimate"
                                  : "Sales Quote",
                              area: "operations",
                              title: q.title,
                              subtitle: q.customerName,
                              status: {
                                label: displayStatusLabel,
                                tone: quoteInspectorTone(
                                  isExpired ? "expired" : q.status,
                                  alreadyConverted,
                                ),
                              },
                              deepLink: `bomcad://${activeTenant}/operations/sales/quotes/${q.id}`,
                              sections: [
                                {
                                  title: "Quote Details",
                                  items: [
                                    { label: "Customer", value: q.customerName },
                                    { label: "Quote Date", value: q.date || "—", mono: true },
                                    { label: "Valid Until", value: q.validUntil || "—", mono: true },
                                    { label: "Pricing", value: q.totalDisplay, mono: true },
                                    ...(q.convertedSoId
                                      ? [{ label: "Linked Sales Order", value: q.convertedSoId, mono: true }]
                                      : []),
                                  ],
                                },
                              ],
                            });
                          }}
                        >
                          <td className="mono" style={{ fontWeight: 700 }}>
                            {q.id}
                          </td>
                          <td>
                            <div style={{ fontWeight: 600 }}>{q.title}</div>
                            <div style={{ fontSize: "var(--text-xs)", color: "var(--text-muted)" }}>
                              {q.customerName}
                              {q.date ? (
                                <>
                                  {" · "}
                                  <span className="date-cell">{q.date}</span>
                                </>
                              ) : null}
                              {q.convertedSoId ? ` · Order ${q.convertedSoId}` : ""}
                            </div>
                          </td>
                          <td>
                            <span
                              className={`badge ${
                                q.source === "books_estimate"
                                  ? "badge-blue"
                                  : q.mode === "mutually_exclusive_qty_breaks"
                                    ? "badge-teal"
                                    : "badge-neutral"
                              }`}
                            >
                              {q.source === "books_estimate"
                                ? "Books Estimate"
                                : q.mode === "mutually_exclusive_qty_breaks"
                                  ? "Qty-Break Quote"
                                  : "Standard Quote"}
                            </span>
                          </td>
                          <td className="align-right mono money">{q.totalDisplay}</td>
                          <td>
                            <span
                              className={`status-signal ${
                                alreadyConverted || isAccepted
                                  ? "ok"
                                  : isExpired
                                    ? "warn"
                                    : isDeclined
                                      ? "err"
                                      : "neutral"
                              }`}
                              data-testid={`quote-status-${q.id}`}
                            >
                              <span
                                className={`dot${
                                  alreadyConverted || isAccepted ? "" : " hollow"
                                }`}
                              />
                              <span>{displayStatusLabel}</span>
                            </span>
                          </td>
                          <td className="r" onClick={(e) => e.stopPropagation()}>
                            <RowActionMenu
                              primary={
                                caps.can_write_sales
                                  ? {
                                      label: "Award",
                                      testId: `quote-award-${q.id}`,
                                      disabled: Boolean(awardBlockReason) || !isLiveServerConnected,
                                      title:
                                        awardBlockReason ??
                                        (!isLiveServerConnected
                                          ? "Connect to your workspace to award quotes"
                                          : undefined),
                                      onClick: () => {
                                        if (awardBlockReason || !isLiveServerConnected) return;
                                        setAwardQuoteTarget({
                                          id: q.id,
                                          title: q.title,
                                          source: q.source,
                                          mode: q.mode,
                                          customerId: q.customerId,
                                          status: isExpired ? "expired" : q.status,
                                          validUntil: q.validUntil,
                                          convertedSoId: q.convertedSoId,
                                          lines: q.lines,
                                          options: q.qtyOptions,
                                        });
                                        setAwardCustomerPo("");
                                        setAwardDepositPct("0");
                                        if (q.qtyOptions[0]) setAwardSelectedQty(q.qtyOptions[0].qty);
                                        else setAwardSelectedQty(q.lines[0]?.qty ?? "1");
                                        setAwardCreateWo(q.mode === "mutually_exclusive_qty_breaks");
                                      },
                                    }
                                  : undefined
                              }
                              secondary={{
                                label: "PDF",
                                onClick: () => {
                                  void (async () => {
                                    try {
                                      const isMaster = (quotesQuery.data?.quotes ?? []).some(
                                        (mq) => String(mq.id ?? "") === q.id,
                                      );
                                      if (isMaster) {
                                        const pdf = await bomcadApi.downloadSalesQuotePdf(
                                          activeTenant,
                                          q.id,
                                          { company: activeCompany },
                                        );
                                        triggerBlobDownload(pdf.blob, pdf.filename);
                                        pushToast({ tone: "ok", title: `Downloaded ${pdf.filename}` });
                                      } else {
                                        const custObj = customerMap.get(q.customerId);
                                        const addr =
                                          custObj?.billing_address ?? custObj?.shipping_address;
                                        if (!addr?.street?.trim() && !addr?.city?.trim()) {
                                          pushToast({
                                            tone: "warn",
                                            title: "Customer address missing on file",
                                            detail:
                                              "Quote PDF will omit blank address fields — update the customer profile to include a mailing address.",
                                          });
                                        }
                                        const pdf = await bomcadApi.downloadQuotePdf(activeTenant, {
                                          quote_number: q.id,
                                          quote_date: q.date || todayIsoDate(),
                                          valid_until: q.validUntil || addDaysIso(todayIsoDate(), 30),
                                          currency: "USD",
                                          customer: {
                                            name: q.customerName || custObj?.name || "Customer",
                                            street: addr?.street?.trim() || "",
                                            city: addr?.city?.trim() || "",
                                            state: addr?.state?.trim() || "",
                                            postal_code: addr?.postal_code?.trim() || "",
                                            country_iso2: addr?.country_iso2?.trim() || "",
                                          },
                                          project_title: q.title,
                                          pricing: {
                                            mode: "line_items",
                                            lines: q.lines.map((l, idx) => ({
                                              line_no: l.line_no || (idx + 1) * 10,
                                              item_code: l.item_id,
                                              description: l.description || q.title,
                                              quantity: l.qty || "1",
                                              unit: l.unit.toUpperCase(),
                                              unit_price: parseDecimal(l.unit_price).toFixed(2),
                                              taxable: true,
                                            })),
                                          },
                                        });
                                        triggerBlobDownload(pdf.blob, pdf.filename);
                                        pushToast({ tone: "ok", title: `Downloaded ${pdf.filename}` });
                                      }
                                    } catch (err) {
                                      reportApiError(`Download quote ${q.id} PDF`, err);
                                    }
                                  })();
                                },
                              }}
                              overflow={
                                q.source === "sales_quote" && isLiveServerConnected
                                  ? [
                                      ...(!caps.is_agent &&
                                      (caps.can_write_sales ||
                                        caps.can_configure_quote ||
                                        caps.is_admin)
                                        ? [
                                            {
                                              label: "Revise",
                                              disabled:
                                                quoteLifecycleBusyId === q.id ||
                                                alreadyConverted ||
                                                isSuperseded ||
                                                isAccepted,
                                              testId: `quote-revise-${q.id}`,
                                              onClick: () => openQuoteReviseModal(q),
                                            },
                                          ]
                                        : []),
                                      ...(!caps.is_agent && (caps.can_write_sales || caps.is_admin)
                                        ? [
                                            {
                                              label: "Send",
                                              disabled:
                                                quoteLifecycleBusyId === q.id ||
                                                q.status.toLowerCase() !== "draft",
                                              testId: `quote-send-${q.id}`,
                                              onClick: () =>
                                                void handleQuoteLifecycleAction(
                                                  q.id,
                                                  "send",
                                                  customerMap.get(q.customerId)?.email,
                                                ),
                                            },
                                            {
                                              label: "Accept",
                                              disabled:
                                                quoteLifecycleBusyId === q.id ||
                                                alreadyConverted ||
                                                isExpired ||
                                                ["accepted", "approved", "expired", "declined", "superseded"].includes(
                                                  statusLower,
                                                ),
                                              testId: `quote-accept-${q.id}`,
                                              onClick: () =>
                                                void handleQuoteLifecycleAction(q.id, "accept"),
                                            },
                                            {
                                              label: "Expire",
                                              tone: "danger" as const,
                                              disabled:
                                                quoteLifecycleBusyId === q.id ||
                                                alreadyConverted ||
                                                isExpired ||
                                                ["accepted", "approved", "expired", "declined", "superseded"].includes(
                                                  statusLower,
                                                ),
                                              testId: `quote-expire-${q.id}`,
                                              onClick: () =>
                                                void handleQuoteLifecycleAction(q.id, "expire"),
                                            },
                                          ]
                                        : []),
                                      {
                                        label: "Revision History",
                                        dividerBefore: true,
                                        testId: `quote-revisions-${q.id}`,
                                        onClick: () => setQuoteRevisionsModalId(q.id),
                                      },
                                    ]
                                  : []
                              }
                              menuLabel={`Actions for quote ${q.id}`}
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
        </div>
      )}

      {/* =====================================================================
       * TAB 3: 3D VARIANT CONFIGURATOR (2-COLUMN ABOVE-THE-FOLD SPLIT)
       * ===================================================================== */}
      {subtab === "configurator" && (
        <div
          data-testid="sales-configurator-panel"
          style={{ display: "flex", flexDirection: "column", gap: "var(--gap-sm)" }}
        >
          {!isLiveServerConnected ? (
            <div className="card">
              <div className="card-body" style={{ color: "var(--text-secondary)", fontSize: "var(--text-sm)" }}>
                Connect to your workspace to configure product variants, run 3D fit and clearance checks, and create configured sales orders.
              </div>
            </div>
          ) : configuratorFamiliesQuery.isLoading ? (
            <div className="card">
              <div className="card-body" style={{ color: "var(--text-muted)", fontSize: "var(--text-sm)" }}>
                Loading configurable product families…
              </div>
            </div>
          ) : (
            <>
              {/* Compact Product Family Strip + Custom Family Button */}
              <div
                style={{
                  display: "flex",
                  alignItems: "center",
                  justifyContent: "space-between",
                  flexWrap: "wrap",
                  gap: 8,
                }}
              >
                <div style={{ display: "flex", gap: 6, flexWrap: "wrap", alignItems: "center" }}>
                  {configuratorFamilies.map((fam) => {
                    const selected = fam.family_id === activeFamily?.family_id;
                    return (
                      <button
                        key={fam.family_id}
                        type="button"
                        className={`btn${selected ? " btn-primary" : ""}`}
                        data-testid={`configurator-family-${fam.family_id}`}
                        onClick={() => handleSelectFamily(fam.family_id)}
                        title={`${fam.description} · Base ${formatMoney(fam.base_price, fam.currency)}`}
                      >
                        <Box size={13} />
                        <span className="mono" style={{ fontWeight: 700 }}>
                          {fam.family_id}
                        </span>
                        <span>· {fam.name}</span>
                        <span className="badge badge-neutral mono">
                          {formatMoney(fam.base_price, fam.currency)}
                        </span>
                      </button>
                    );
                  })}
                </div>
                {canManageCustomFamilies && (
                  <button
                    type="button"
                    className="btn"
                    data-testid="configurator-custom-family-btn"
                    onClick={() => setCustomFamilyOpen(true)}
                  >
                    <Plus size={13} />
                    <span>Custom Product Family</span>
                  </button>
                )}
              </div>

              {configuratorFamilies.length === 0 ? (
                <div className="card">
                  <div
                    className="card-body"
                    style={{
                      display: "flex",
                      alignItems: "center",
                      justifyContent: "space-between",
                      flexWrap: "wrap",
                      gap: 12,
                    }}
                  >
                    <span style={{ color: "var(--text-muted)", fontSize: "var(--text-sm)" }}>
                      {canManageCustomFamilies
                        ? "No configurable product families are available yet. Define one to launch 3D quoting."
                        : "No configurable product families are available yet. Engineering manages configurable product families."}
                    </span>
                    {canManageCustomFamilies ? (
                      <button
                        type="button"
                        className="btn btn-primary"
                        data-testid="configurator-empty-create-btn"
                        onClick={() => setCustomFamilyOpen(true)}
                      >
                        <Plus size={13} />
                        <span>New Product Family</span>
                      </button>
                    ) : canLogEscalation ? (
                      <button
                        type="button"
                        className="btn btn-primary"
                        data-testid="configurator-empty-escalate-btn"
                        onClick={() => openNewEscalationInHub("engineering")}
                      >
                        <Plus size={13} />
                        <span>Log escalation</span>
                      </button>
                    ) : null}
                  </div>
                </div>
              ) : (
                activeFamily && (
                  <>
                    {/* Two-column layout: option pickers on left, 3D model and pricing on right */}
                    <div
                      style={{
                        display: "grid",
                        gridTemplateColumns: "minmax(290px, 390px) minmax(0, 1fr)",
                        gap: "var(--gap-sm)",
                        alignItems: "start",
                      }}
                    >
                      {/* LEFT COLUMN: Option Pickers with Live Domain Pruning */}
                      <div className="card" data-testid="configurator-options-card">
                        <div className="card-header" style={{ padding: "8px 12px" }}>
                          <div>
                            <h2 className="card-title" style={{ fontSize: "var(--text-sm)" }}>
                              <Sliders size={14} />
                              <span>{activeFamily.name}</span>
                            </h2>
                            <div style={{ fontSize: "11px", color: "var(--text-muted)", marginTop: 1 }}>
                              Rev {activeFamily.revision} · {activeFamily.super_bom_items} BOM parts ·{" "}
                              {activeFamily.super_routing_ops} ops
                            </div>
                          </div>
                          {configuratorDomainsQuery.isFetching && (
                            <span className="badge badge-neutral">Checking rules…</span>
                          )}
                        </div>
                        <div
                          className="card-body"
                          style={{ display: "flex", flexDirection: "column", gap: 6, padding: "10px 12px" }}
                        >
                          {parsedFamilyCharacteristics.map((ch) => {
                            const curVal = configSelections[ch.name] ?? ch.defaultValue;
                            const prunedMap = prunedByCharacteristic.get(ch.name);
                            const prunedList = prunedMap ? Array.from(prunedMap.entries()) : [];
                            const useEnumPills = ch.kind === "enum" && ch.enumOptions.length <= 5;

                            return (
                              <div className="field" key={ch.name} style={{ gap: 3 }}>
                                <label
                                  id={`cfg-opt-label-${ch.name}`}
                                  htmlFor={useEnumPills ? undefined : `cfg-opt-${ch.name}`}
                                  style={{ fontSize: "11.5px", lineHeight: 1.2 }}
                                >
                                  {ch.label}
                                  {ch.unit ? ` (${ch.unit})` : ""}
                                </label>
                                {ch.kind === "enum" ? (
                                  <>
                                    {useEnumPills ? (
                                      <div
                                        role="group"
                                        aria-labelledby={`cfg-opt-label-${ch.name}`}
                                        data-testid={`cfg-opt-${ch.name}`}
                                        style={{ display: "flex", gap: 4, flexWrap: "wrap" }}
                                      >
                                        {ch.enumOptions.map((opt) => {
                                          const pruned = prunedMap?.get(opt);
                                          const isPicked = String(curVal) === opt;
                                          return (
                                            <button
                                              key={opt}
                                              type="button"
                                              aria-pressed={isPicked}
                                              data-testid={`cfg-pill-${ch.name}-${opt}`}
                                              title={
                                                pruned
                                                  ? `Unavailable (${pruned.ruleId}): ${pruned.reason}`
                                                  : `Select ${opt}`
                                              }
                                              onClick={() =>
                                                setConfigSelections((prev) => ({
                                                  ...prev,
                                                  [ch.name]: opt,
                                                }))
                                              }
                                              style={{
                                                fontSize: "11.5px",
                                                lineHeight: 1.25,
                                                padding: "3px 8px",
                                                borderRadius: "var(--radius-sm)",
                                                border: isPicked
                                                  ? "1px solid var(--accent)"
                                                  : pruned
                                                    ? "1px dashed var(--border-strong)"
                                                    : "1px solid var(--border-hairline)",
                                                background: isPicked ? "var(--accent-soft)" : "var(--bg-panel)",
                                                color: isPicked
                                                  ? "var(--accent)"
                                                  : pruned
                                                    ? "var(--text-muted)"
                                                    : "var(--text-primary)",
                                                opacity: pruned ? 0.48 : 1,
                                                textDecoration: pruned ? "line-through" : "none",
                                                cursor: "pointer",
                                                fontWeight: isPicked ? 700 : 500,
                                              }}
                                            >
                                              {opt}
                                            </button>
                                          );
                                        })}
                                      </div>
                                    ) : (
                                      <select
                                        id={`cfg-opt-${ch.name}`}
                                        data-testid={`cfg-opt-${ch.name}`}
                                        className="select"
                                        value={String(curVal)}
                                        onChange={(e) =>
                                          setConfigSelections((prev) => ({
                                            ...prev,
                                            [ch.name]: e.target.value,
                                          }))
                                        }
                                      >
                                        {ch.enumOptions.map((opt) => {
                                          const pruned = prunedMap?.get(opt);
                                          return (
                                            <option key={opt} value={opt}>
                                              {pruned ? `${opt} (Incompatible — ${pruned.ruleId})` : opt}
                                            </option>
                                          );
                                        })}
                                      </select>
                                    )}
                                    {prunedList.length > 0 && (
                                      <div
                                        data-testid={`cfg-pruned-info-${ch.name}`}
                                        style={{
                                          fontSize: "11px",
                                          lineHeight: 1.3,
                                          color: "var(--text-muted)",
                                          marginTop: 2,
                                        }}
                                      >
                                        {prunedList.slice(0, 2).map(([val, info]) => (
                                          <div key={val}>
                                            <span className="mono">{val}</span> dimmed ({info.ruleId}): {info.reason}
                                          </div>
                                        ))}
                                      </div>
                                    )}
                                  </>
                                ) : ch.kind === "bool" ? (
                                  <label
                                    style={{
                                      display: "inline-flex",
                                      alignItems: "center",
                                      gap: 8,
                                      paddingTop: 2,
                                      fontWeight: 500,
                                      color: "var(--text-primary)",
                                    }}
                                  >
                                    <input
                                      id={`cfg-opt-${ch.name}`}
                                      data-testid={`cfg-opt-${ch.name}`}
                                      type="checkbox"
                                      checked={Boolean(curVal)}
                                      onChange={(e) =>
                                        setConfigSelections((prev) => ({
                                          ...prev,
                                          [ch.name]: e.target.checked,
                                        }))
                                      }
                                    />
                                    <span>{Boolean(curVal) ? "Included" : "Not included"}</span>
                                    {prunedMap?.get(String(!curVal)) && (
                                      <span
                                        className="badge badge-neutral"
                                        title={prunedMap.get(String(!curVal))?.reason}
                                      >
                                        Rule {prunedMap.get(String(!curVal))?.ruleId}
                                      </span>
                                    )}
                                  </label>
                                ) : (
                                  <div>
                                    <input
                                      id={`cfg-opt-${ch.name}`}
                                      data-testid={`cfg-opt-${ch.name}`}
                                      type="number"
                                      min={ch.min}
                                      max={ch.max}
                                      step={ch.step ?? (ch.kind === "int_range" ? 1 : "any")}
                                      className="input mono num"
                                      value={String(curVal)}
                                      onChange={(e) => {
                                        const raw = e.target.value;
                                        setConfigSelections((prev) => ({
                                          ...prev,
                                          [ch.name]:
                                            ch.kind === "int_range"
                                              ? Number.parseInt(raw, 10) || ch.min || 0
                                              : Number.parseFloat(raw) || ch.min || 0,
                                        }));
                                      }}
                                    />
                                    {ch.min !== undefined && ch.max !== undefined && (
                                      <div
                                        style={{
                                          fontSize: "var(--text-xs)",
                                          color: "var(--text-muted)",
                                          marginTop: 2,
                                        }}
                                      >
                                        Range: {ch.min} – {ch.max}
                                        {ch.unit ? ` ${ch.unit}` : ""}
                                      </div>
                                    )}
                                  </div>
                                )}
                              </div>
                            );
                          })}

                          <div style={{ display: "grid", gridTemplateColumns: "92px 1fr", gap: 8, marginTop: 2 }}>
                            <div className="field" style={{ gap: 3 }}>
                              <label htmlFor="cfg-qty" style={{ fontSize: "11.5px", lineHeight: 1.2 }}>
                                Quantity
                              </label>
                              <input
                                id="cfg-qty"
                                data-testid="configurator-qty-input"
                                type="number"
                                min={1}
                                className="input mono num"
                                value={configQty}
                                onChange={(e) => setConfigQty(Math.max(1, Number(e.target.value) || 1))}
                              />
                            </div>
                            <div className="field" style={{ gap: 3 }}>
                              <label htmlFor="cfg-customer" style={{ fontSize: "11.5px", lineHeight: 1.2 }}>
                                Customer
                              </label>
                              <select
                                id="cfg-customer"
                                data-testid="configurator-customer-select"
                                className="select"
                                value={configCustomerId}
                                onChange={(e) => {
                                  const nextCustId = e.target.value;
                                  setConfigCustomerId(nextCustId);
                                  if (activeFamily && configResult && isLiveServerConnected) {
                                    void handleRunConfigurator({
                                      silent: true,
                                      overrideCustomerId: nextCustId,
                                    });
                                  }
                                }}
                              >
                                <option value="">Select later…</option>
                                {liveCustomers.map((c) => (
                                  <option key={c.id} value={c.id}>
                                    {c.data.name}
                                    {c.data.customer_tier ? ` · ${c.data.customer_tier}` : ""}
                                  </option>
                                ))}
                              </select>
                            </div>
                          </div>

                          <button
                            type="button"
                            className="btn btn-primary"
                            data-testid="configurator-run-btn"
                            disabled={configuringVariant}
                            onClick={() => void handleRunConfigurator()}
                            style={{ width: "100%", justifyContent: "center", marginTop: 2 }}
                          >
                            <Box size={14} />
                            <span>
                              {configuringVariant ? "Checking 3D Fit…" : "Configure & Check 3D Fit"}
                            </span>
                          </button>
                        </div>
                      </div>

                      {/* Right column: 3D viewer, fit verdict, and pricing */}
                      <div
                        style={{ display: "flex", flexDirection: "column", gap: "var(--gap-sm)" }}
                        data-testid={configResult ? "configurator-result-panel" : "configurator-stage-panel"}
                      >
                        {/* Verdict & Action Banner */}
                        {configResult &&
                          (configResult.status === "verified" ? (
                            <div
                              className="blocker-banner blocker-banner--ok"
                              data-testid="configurator-verdict-verified"
                            >
                              <div style={{ display: "flex", alignItems: "center", gap: 8, flex: "1 1 240px" }}>
                                <ShieldCheck size={16} style={{ color: "var(--status-green)", flexShrink: 0 }} />
                                <div>
                                  <div className="blocker-banner-title">
                                    3D Fit &amp; Rules Passed —{" "}
                                    <span className="mono" data-testid="configurator-sku">
                                      {configResult.configured_sku}
                                    </span>
                                  </div>
                                  <div className="blocker-banner-detail">
                                    {(configResult.fit_results ?? []).length > 0
                                      ? `${(configResult.fit_results ?? []).length} clearance check${(configResult.fit_results ?? []).length === 1 ? "" : "s"} passed. Ready to quote or order.`
                                      : "All configuration rules passed. Ready to quote or order."}
                                  </div>
                                </div>
                              </div>
                              <div className="blocker-banner-actions">
                                {caps.can_configure_quote && caps.can_write_sales && (
                                  <>
                                    <button
                                      type="button"
                                      className="btn"
                                      data-testid="configurator-save-quote-btn"
                                      disabled={savingConfigQuote}
                                      onClick={() => void handleSaveConfigAsQuote()}
                                    >
                                      <FileText size={13} />
                                      <span>{savingConfigQuote ? "Saving…" : "Save as Quote"}</span>
                                    </button>
                                    <button
                                      type="button"
                                      className="btn btn-primary"
                                      data-testid="configurator-create-order-btn"
                                      onClick={handleCreateOrderFromConfig}
                                    >
                                      <ShoppingCart size={13} />
                                      <span>Create Order from Configuration</span>
                                    </button>
                                  </>
                                )}
                              </div>
                            </div>
                          ) : (
                            <div
                              className="blocker-banner blocker-banner--error"
                              data-testid="configurator-verdict-blocked"
                            >
                              <div style={{ flex: "1 1 260px" }}>
                                <div style={{ display: "flex", alignItems: "center", gap: 6 }}>
                                  <AlertTriangle size={15} style={{ color: "var(--status-red)" }} />
                                  <span className="blocker-banner-title">
                                    {configResult.status === "blocked_by_geometry"
                                      ? "3D Fit Issue Found — Assembly Blocked"
                                      : "Incompatible Option Combination"}
                                  </span>
                                </div>
                                {configResult.error && (
                                  <div className="blocker-banner-detail">{configResult.error}</div>
                                )}
                                {(configResult.violations ?? []).map((v, idx) => (
                                  <div key={idx} className="blocker-banner-detail" style={{ marginTop: 3 }}>
                                    <strong>{String(v.name ?? v.rule_id ?? "Issue")}:</strong>{" "}
                                    {String(v.summary ?? v.explanation ?? "")}
                                    {v.recommendation ? ` — ${String(v.recommendation)}` : ""}
                                  </div>
                                ))}
                              </div>
                              {canRequestEtoException && (
                                <div className="blocker-banner-actions">
                                  <button
                                    type="button"
                                    className="btn btn-primary"
                                    data-testid="configurator-request-eto-btn"
                                    onClick={handleRequestConfigEtoEco}
                                  >
                                    <Wrench size={13} />
                                    <span>Request ETO / Engineering Exception</span>
                                  </button>
                                </div>
                              )}
                            </div>
                          ))}

                        {savedConfigQuote && (
                          <div className="blocker-banner blocker-banner--ok" data-testid="configurator-saved-quote-banner">
                            <div>
                              <div className="blocker-banner-title">
                                Saved Quote {savedConfigQuote.quoteId} ({savedConfigQuote.sku})
                              </div>
                              <div className="blocker-banner-detail">
                                Saved to Quotes — download a PDF or convert to a Sales Order anytime.
                              </div>
                            </div>
                            <div className="blocker-banner-actions">
                              <button
                                type="button"
                                className="btn"
                                onClick={async () => {
                                  try {
                                    const pdf = await bomcadApi.downloadSalesQuotePdf(
                                      activeTenant,
                                      savedConfigQuote.quoteId,
                                      { company: activeCompany },
                                    );
                                    triggerBlobDownload(pdf.blob, pdf.filename);
                                    pushToast({ tone: "ok", title: `Downloaded ${pdf.filename}` });
                                  } catch (err) {
                                    reportApiError("Download configured quote PDF", err);
                                  }
                                }}
                              >
                                <Download size={12} />
                                <span>Download PDF</span>
                              </button>
                              <button
                                type="button"
                                className="btn btn-primary"
                                onClick={() => setSubtab("quotes")}
                              >
                                <span>View in Quotes</span>
                                <ArrowRight size={12} />
                              </button>
                            </div>
                          </div>
                        )}

                        {createdEcoBanner && createdEcoBanner.context === "configurator" && (
                          <div className="blocker-banner blocker-banner--ok" data-testid="configurator-created-eco-banner">
                            <div>
                              <div className="blocker-banner-title">
                                ETO Engineering Change {createdEcoBanner.ecoId} Created
                              </div>
                              <div className="blocker-banner-detail">{createdEcoBanner.title}</div>
                            </div>
                            <div className="blocker-banner-actions">
                              <button
                                type="button"
                                className="btn btn-primary"
                                onClick={() => {
                                  emitNavHints({ "bomcad.eco.focusEcoId": createdEcoBanner.ecoId });
                                  navigate("eng.eco");
                                }}
                              >
                                <span>Open in Engineering ECO</span>
                                <ArrowRight size={12} />
                              </button>
                            </div>
                          </div>
                        )}

                        {/* 3D Assembly Viewport Card */}
                        <div className="card">
                          <div className="card-header" style={{ padding: "8px 12px" }}>
                            <h3 className="card-title" style={{ fontSize: "var(--text-sm)" }}>
                              <Box size={13} />
                              <span>3D Configured Assembly</span>
                            </h3>
                            <div style={{ display: "flex", gap: 6, alignItems: "center" }}>
                              <span
                                className={`badge ${
                                  configuringVariant
                                    ? "badge-neutral"
                                    : configResult
                                      ? configResult.status === "verified"
                                        ? "badge-green"
                                        : "badge-red"
                                      : "badge-teal"
                                } mono`}
                                data-testid="configurator-viewer-status-pill"
                              >
                                {configResult?.configured_sku || activeFamily.family_id} ·{" "}
                                {configuringVariant
                                  ? "Checking…"
                                  : configResult
                                    ? configResult.status === "verified"
                                      ? "Ready"
                                      : configResult.status === "blocked_by_geometry"
                                        ? "Fit Issue"
                                        : "Incompatible"
                                    : "Ready"}
                              </span>
                            </div>
                          </div>
                          <div className="card-body" style={{ padding: 0 }}>
                            {configResult?.mesh_url || configResult?.file_id ? (
                              <BomcadViewer3D
                                src={configResult.mesh_url ?? undefined}
                                tenant={activeTenant}
                                fileId={configResult.file_id ?? undefined}
                                fileName={`${configResult.configured_sku ?? configResult.family_id}.mesh`}
                                theme={theme}
                                selectedSolid={selectedConfigSolid}
                                hideBuiltinToolbar
                                height={340}
                                onSelectSolid={(detail) => {
                                  setSelectedConfigSolid(detail.solid);
                                  if (detail.solid) {
                                    inspect({
                                      id: `${configResult.configured_sku ?? configResult.family_id}:${detail.solid}`,
                                      kind: "Configured 3D Solid",
                                      area: "operations",
                                      title: detail.solid,
                                      status: {
                                        label: configResult.status === "verified" ? "Verified" : "Check Fit",
                                        tone: configResult.status === "verified" ? "green" : "red",
                                      },
                                      deepLink: `bomcad://${activeTenant}/operations/sales/configurator/${configResult.family_id}/${detail.solid}`,
                                      sections: [
                                        {
                                          title: "3D Component",
                                          items: [
                                            { label: "Solid Name", value: detail.solid, mono: true },
                                            {
                                              label: "Triangles",
                                              value: String(detail.triangles ?? "—"),
                                              mono: true,
                                            },
                                          ],
                                        },
                                      ],
                                    });
                                  }
                                }}
                              />
                            ) : (
                              <div
                                style={{
                                  height: 300,
                                  display: "flex",
                                  flexDirection: "column",
                                  alignItems: "center",
                                  justifyContent: "center",
                                  gap: 10,
                                  padding: 24,
                                  color: "var(--text-muted)",
                                  fontSize: "var(--text-sm)",
                                  textAlign: "center",
                                }}
                              >
                                <Box size={28} style={{ opacity: 0.45 }} />
                                <div>
                                  {configuringVariant
                                    ? `Generating 3D ${activeFamily.name} assembly and checking clearances…`
                                    : configResult
                                      ? "No 3D mesh generated for this option combination (adjust conflicting options or request an ETO exception)."
                                      : `Choose options on the left and click Configure & Check 3D Fit to preview the 3D ${activeFamily.name} assembly.`}
                                </div>
                              </div>
                            )}
                          </div>
                        </div>

                        {/* Compact Commercial Pricing & Lead-Time KPI Strip */}
                        {configResult && (
                          <div className="kpi-grid">
                            <div className="kpi-card" style={{ cursor: "default" }}>
                              <span className="kpi-label">Unit Price</span>
                              <span className="kpi-value mono money">
                                {configResult.unit_price
                                  ? fmtCcy(configResult.unit_price, configResult.currency)
                                  : "—"}
                              </span>
                              <span className="kpi-sub">
                                {parseDecimal(String(configResult.applied_discount_pct ?? "0")) > 0 ? (
                                  <span
                                    className="badge badge-green mono"
                                    data-testid="configurator-vk11-badge"
                                  >
                                    {showSapCodes
                                      ? "VK11 "
                                      : typeof configResult.customer_tier === "string"
                                        ? ""
                                        : "Discount "}
                                    {typeof configResult.customer_tier === "string"
                                      ? `${configResult.customer_tier} `
                                      : ""}
                                    -{String(configResult.applied_discount_pct)}%
                                  </span>
                                ) : (
                                  <>
                                    Qty {configResult.qty} {configResult.currency}
                                  </>
                                )}
                              </span>
                            </div>
                            <div className="kpi-card" style={{ cursor: "default" }}>
                              <span className="kpi-label">Extended Price</span>
                              <span className="kpi-value mono money" style={{ color: "var(--accent)" }}>
                                {configResult.extended_price
                                  ? fmtCcy(configResult.extended_price, configResult.currency)
                                  : "—"}
                              </span>
                              <span className="kpi-sub">
                                {configResult.extended_cost
                                  ? `Est. Cost ${fmtCcy(configResult.extended_cost, configResult.currency)}`
                                  : "Configured total"}
                              </span>
                            </div>
                            <div className="kpi-card" style={{ cursor: "default" }}>
                              <span className="kpi-label">Gross Margin</span>
                              <span className="kpi-value mono num" style={{ color: "var(--status-green)" }}>
                                {configResult.margin_pct
                                  ? `${parseDecimal(configResult.margin_pct).toFixed(1)}%`
                                  : "—"}
                              </span>
                              <span className="kpi-sub">BOM + routing roll-up</span>
                            </div>
                            <div className="kpi-card" style={{ cursor: "default" }}>
                              <span className="kpi-label">Lead Time</span>
                              <span className="kpi-value mono num">
                                {configResult.lead_days != null ? `${configResult.lead_days}d` : "—"}
                              </span>
                              <span className="kpi-sub">
                                {configResult.shop_lead_days != null
                                  ? `${configResult.shop_lead_days}d shop floor`
                                  : "Material + shop"}
                              </span>
                            </div>
                          </div>
                        )}
                      </div>
                    </div>

                    {/* Detailed Results Below the Fold: Fit Checks, Option Pricing Surcharges, Routing Ops & Exploded BOM */}
                    {configResult && (() => {
                      const pricingObj = (configResult.pricing ?? null) as Record<string, unknown> | null;
                      const rawPricingLines = Array.isArray(pricingObj?.breakdown)
                        ? (pricingObj!.breakdown as Array<Record<string, unknown>>)
                        : Array.isArray(pricingObj?.lines)
                          ? (pricingObj!.lines as Array<Record<string, unknown>>)
                          : [];
                      const vk11PriceListId =
                        typeof configResult.price_list_id === "string"
                          ? configResult.price_list_id
                          : null;
                      const vk11PriceListName =
                        typeof configResult.price_list_name === "string"
                          ? configResult.price_list_name
                          : null;
                      const vk11CustomerTier =
                        typeof configResult.customer_tier === "string"
                          ? configResult.customer_tier
                          : null;
                      const vk11DiscountPct = parseDecimal(
                        String(configResult.applied_discount_pct ?? "0"),
                      );
                      const vk11DiscountAmt = parseDecimal(
                        String(configResult.discount_amount ?? "0"),
                      );
                      const vk11Rules = Array.isArray(configResult.applied_discount_rules)
                        ? (configResult.applied_discount_rules as unknown[]).map((r) => String(r))
                        : [];
                      const hasVk11Discount = vk11DiscountPct > 0 || vk11DiscountAmt > 0;
                      const breakdownHasVk11Row = rawPricingLines.some((pl) =>
                        String(pl.rule_id ?? "")
                          .toUpperCase()
                          .startsWith("VK11:"),
                      );
                      const routingObj = (configResult.routing ?? null) as Record<string, unknown> | null;
                      const rawRoutingOps = Array.isArray(routingObj?.operations)
                        ? (routingObj!.operations as Array<Record<string, unknown>>)
                        : Array.isArray(routingObj?.ops)
                          ? (routingObj!.ops as Array<Record<string, unknown>>)
                          : [];
                      const componentAtp = (
                        configResult.component_atp && typeof configResult.component_atp === "object"
                          ? configResult.component_atp
                          : null
                      ) as ConfiguratorComponentAtpView | null;

                      return (
                        <div style={{ display: "flex", flexDirection: "column", gap: "var(--gap-md)" }}>
                          {/* Live Multi-Plant Component ATP */}
                          {componentAtp && (
                            <div className="card" data-testid="configurator-component-atp-card">
                              <div className="card-header">
                                <h3 className="card-title" style={{ fontSize: "var(--text-sm)" }}>
                                  <Truck size={13} />
                                  <span>Multi-Plant Component ATP &amp; Promise</span>
                                </h3>
                                <div style={{ display: "flex", gap: 6, flexWrap: "wrap", alignItems: "center" }}>
                                  {componentAtp.recommended_plant_id && (
                                    <span className="badge badge-teal mono" data-testid="configurator-atp-plant">
                                      Recommended: {componentAtp.recommended_plant_id}
                                    </span>
                                  )}
                                  {componentAtp.earliest_ship_date && (
                                    <span className="badge badge-neutral mono" data-testid="configurator-atp-ship-date">
                                      Earliest Ship: {componentAtp.earliest_ship_date}
                                    </span>
                                  )}
                                  {componentAtp.total_lead_time_days != null && (
                                    <span className="badge badge-neutral mono">
                                      {componentAtp.total_lead_time_days}d lead
                                    </span>
                                  )}
                                  <span
                                    className={`status-signal ${
                                      componentAtp.all_components_available ? "ok" : "warn"
                                    }`}
                                  >
                                    <span className="dot" />
                                    <span>
                                      {componentAtp.all_components_available
                                        ? "All components in stock"
                                        : "Component lead time applies"}
                                    </span>
                                  </span>
                                </div>
                              </div>

                              {(componentAtp.per_plant_summary ?? []).length > 0 && (
                                <div
                                  className="card-body"
                                  style={{
                                    display: "flex",
                                    gap: 8,
                                    flexWrap: "wrap",
                                    borderBottom: "1px solid var(--border-hairline)",
                                  }}
                                >
                                  {(componentAtp.per_plant_summary ?? []).map((ps) => {
                                    const isRec = ps.plant_id === componentAtp.recommended_plant_id;
                                    return (
                                      <div
                                        key={ps.plant_id}
                                        style={{
                                          padding: "6px 10px",
                                          borderRadius: "var(--radius-sm)",
                                          border: isRec
                                            ? "1px solid var(--accent)"
                                            : "1px solid var(--border-hairline)",
                                          background: "var(--bg-panel)",
                                          fontSize: "var(--text-xs)",
                                        }}
                                      >
                                        <div style={{ fontWeight: 650 }}>
                                          <span className="mono">{ps.plant_id}</span>
                                          {ps.plant_name && ps.plant_name !== ps.plant_id
                                            ? ` · ${ps.plant_name}`
                                            : ""}
                                        </div>
                                        <div className="cell-muted" style={{ marginTop: 2 }}>
                                          {ps.all_components_in_stock
                                            ? "All parts in stock"
                                            : `${ps.missing_components_count} short`}
                                          {" · "}Ship {ps.estimated_ship_date} ({ps.total_lead_time_days}d)
                                        </div>
                                      </div>
                                    );
                                  })}
                                </div>
                              )}

                              {(componentAtp.per_component ?? []).length > 0 && (
                                <div className="table-wrap">
                                  <table className="data-table">
                                    <thead>
                                      <tr>
                                        <th>Component</th>
                                        <th className="align-right">Required</th>
                                        <th className="align-right">Available</th>
                                        <th className="align-right">Shortage</th>
                                        <th>Best Plant</th>
                                        <th className="align-right">Item Lead</th>
                                        <th>Status</th>
                                      </tr>
                                    </thead>
                                    <tbody>
                                      {(componentAtp.per_component ?? []).map((comp) => (
                                        <tr key={comp.part_id} style={{ cursor: "default" }}>
                                          <td>
                                            <div className="mono" style={{ fontWeight: 600 }}>
                                              {comp.part_id}
                                            </div>
                                            <div className="cell-muted" style={{ fontSize: "11px" }}>
                                              {comp.description}
                                            </div>
                                          </td>
                                          <td className="r mono num">{comp.required_qty}</td>
                                          <td className="r mono num">{comp.total_available}</td>
                                          <td className="r mono num">{comp.shortage_qty}</td>
                                          <td className="mono">{comp.best_plant_id || "—"}</td>
                                          <td className="r mono num">{comp.item_lead_time_days}d</td>
                                          <td>
                                            <span
                                              className={`status-signal ${
                                                comp.component_ready ? "ok" : "warn"
                                              }`}
                                            >
                                              <span className="dot" />
                                              <span>
                                                {comp.component_ready ? "In Stock" : "Short"}
                                              </span>
                                            </span>
                                          </td>
                                        </tr>
                                      ))}
                                    </tbody>
                                  </table>
                                </div>
                              )}
                            </div>
                          )}

                          {/* 3D Fit Checks Table */}
                          {(configResult.fit_results ?? []).length > 0 && (
                            <div className="card">
                              <div className="card-header">
                                <h3 className="card-title" style={{ fontSize: "var(--text-sm)" }}>
                                  <ShieldCheck size={13} />
                                  <span>3D Fit &amp; Clearance Checks</span>
                                </h3>
                                <span className="badge badge-neutral mono">
                                  {(configResult.fit_results ?? []).length} check
                                  {(configResult.fit_results ?? []).length === 1 ? "" : "s"}
                                </span>
                              </div>
                              <div className="table-wrap">
                                <table className="data-table">
                                  <thead>
                                    <tr>
                                      <th>Check</th>
                                      <th>Components</th>
                                      <th className="align-right">Measured Gap</th>
                                      <th>Verdict</th>
                                      <th>Summary</th>
                                    </tr>
                                  </thead>
                                  <tbody>
                                    {(configResult.fit_results ?? []).map((f, idx) => {
                                      const passed = Boolean(f.passed);
                                      const gapMm = Number(f.gap_mm ?? 0);
                                      const sideA = Array.isArray(f.side_a) ? f.side_a.join(", ") : "";
                                      const sideB = Array.isArray(f.side_b) ? f.side_b.join(", ") : "";
                                      return (
                                        <tr key={`${String(f.spec_id ?? idx)}`}>
                                          <td style={{ fontWeight: 600 }}>
                                            {String(f.name ?? f.spec_id ?? `Check ${idx + 1}`)}
                                          </td>
                                          <td className="mono" style={{ fontSize: "var(--text-xs)" }}>
                                            {sideA} ↔ {sideB}
                                          </td>
                                          <td className="align-right mono num">{gapMm.toFixed(2)} mm</td>
                                          <td>
                                            <span className={`badge ${passed ? "badge-green" : "badge-red"}`}>
                                              {passed ? "Pass" : String(f.fit_state ?? "Clash")}
                                            </span>
                                          </td>
                                          <td style={{ fontSize: "var(--text-xs)", color: "var(--text-secondary)" }}>
                                            {String(f.summary ?? "")}
                                          </td>
                                        </tr>
                                      );
                                    })}
                                  </tbody>
                                </table>
                              </div>
                            </div>
                          )}

                          {/* Option Pricing Surcharges & Exploded Routing Operations */}
                          {(pricingObj || rawRoutingOps.length > 0) && (
                            <div className="grid-2">
                              {pricingObj && (
                                <div className="card" data-testid="configurator-pricing-breakdown">
                                  <div className="card-header">
                                    <h3 className="card-title" style={{ fontSize: "var(--text-sm)" }}>
                                      <Calculator size={13} />
                                      <span>Option Pricing Surcharges &amp; Cost Roll-Up</span>
                                    </h3>
                                    <div style={{ display: "flex", gap: 6, flexWrap: "wrap", alignItems: "center" }}>
                                      {vk11PriceListId && (
                                        <span
                                          className="badge badge-green mono"
                                          data-testid="configurator-vk11-pricing-badge"
                                        >
                                          {showSapCodes
                                            ? `VK11 ${vk11PriceListId}`
                                            : vk11PriceListId}
                                          {vk11CustomerTier ? ` · ${vk11CustomerTier}` : ""}
                                          {vk11DiscountPct > 0 ? ` (-${vk11DiscountPct}%)` : ""}
                                        </span>
                                      )}
                                      <span className="badge badge-teal mono">
                                        {rawPricingLines.length} line
                                        {rawPricingLines.length === 1 ? "" : "s"}
                                      </span>
                                    </div>
                                  </div>
                                  <div className="table-wrap">
                                    <table className="data-table">
                                      <thead>
                                        <tr>
                                          <th>Rule</th>
                                          <th>Option / Description</th>
                                          <th className="align-right">Amount</th>
                                        </tr>
                                      </thead>
                                      <tbody>
                                        <tr style={{ cursor: "default" }}>
                                          <td className="mono">BASE</td>
                                          <td>Base Family Price</td>
                                          <td className="align-right money">
                                            {fmtCcy(pricingObj.base_price, configResult.currency)}
                                          </td>
                                        </tr>
                                        {rawPricingLines.map((pl, idx) => {
                                          const ruleCode = String(pl.rule_id ?? `OPT-${idx + 1}`);
                                          const isVk11Line = ruleCode.toUpperCase().startsWith("VK11:");
                                          const displayRuleCode =
                                            isVk11Line && !showSapCodes
                                              ? ruleCode.replace(/^VK11:/i, "").trim() || "PRICE-LIST"
                                              : ruleCode;
                                          return (
                                            <tr
                                              key={`${ruleCode}-${idx}`}
                                              data-testid={
                                                isVk11Line
                                                  ? "configurator-vk11-discount-row"
                                                  : undefined
                                              }
                                              style={{ cursor: "default" }}
                                            >
                                              <td className="mono">
                                                {isVk11Line ? (
                                                  <span className="badge badge-green mono">
                                                    {displayRuleCode}
                                                  </span>
                                                ) : (
                                                  ruleCode
                                                )}
                                              </td>
                                              <td>
                                                {String(
                                                  pl.description ?? pl.label ?? "Option Surcharge",
                                                )}
                                              </td>
                                              <td
                                                className="align-right money"
                                                style={
                                                  isVk11Line
                                                    ? { color: "var(--status-green)", fontWeight: 650 }
                                                    : undefined
                                                }
                                              >
                                                {fmtCcy(pl.amount, configResult.currency, !isVk11Line)}
                                              </td>
                                            </tr>
                                          );
                                        })}
                                        {hasVk11Discount && !breakdownHasVk11Row && (
                                          <tr
                                            data-testid="configurator-vk11-discount-row"
                                            style={{ cursor: "default" }}
                                          >
                                            <td className="mono">
                                              <span className="badge badge-green mono">
                                                {showSapCodes
                                                  ? `VK11:${vk11PriceListId || "TIER"}`
                                                  : vk11PriceListId || "PRICE-LIST"}
                                              </span>
                                            </td>
                                            <td>
                                              {vk11PriceListName || vk11PriceListId
                                                ? `Price list ${vk11PriceListName || vk11PriceListId} `
                                                : showSapCodes
                                                  ? "Price list VK11 "
                                                  : "Price list "}
                                              discount ({vk11DiscountPct}% —{" "}
                                              {vk11Rules.length > 0
                                                ? vk11Rules
                                                    .map((r) =>
                                                      showSapCodes
                                                        ? r
                                                        : r.replace(/^VK11:\s*/i, ""),
                                                    )
                                                    .join(", ")
                                                : `${vk11CustomerTier || "Customer"} tier`}
                                              )
                                            </td>
                                            <td
                                              className="align-right money"
                                              style={{ color: "var(--status-green)", fontWeight: 650 }}
                                            >
                                              {fmtCcy(-Math.abs(vk11DiscountAmt), configResult.currency)}
                                            </td>
                                          </tr>
                                        )}
                                        <tr className="stmt-grand-row" style={{ cursor: "default" }}>
                                          <td className="mono">{hasVk11Discount ? "NET" : "LIST"}</td>
                                          <td>
                                            {hasVk11Discount
                                              ? "Net Configured Unit Selling Price"
                                              : "Configured Unit Selling Price"}
                                          </td>
                                          <td className="align-right money" style={{ fontWeight: 700 }}>
                                            {fmtCcy(
                                              pricingObj.list_price ?? configResult.unit_price,
                                              configResult.currency,
                                            )}
                                          </td>
                                        </tr>
                                      </tbody>
                                    </table>
                                  </div>
                                  <div
                                    className="card-body mono"
                                    style={{
                                      display: "flex",
                                      justifyContent: "space-between",
                                      flexWrap: "wrap",
                                      gap: 8,
                                      fontSize: "var(--text-xs)",
                                      color: "var(--text-secondary)",
                                      borderTop: "1px solid var(--border-hairline)",
                                    }}
                                  >
                                    <span>
                                      Material {fmtCcy(pricingObj.material_cost, configResult.currency)}
                                    </span>
                                    <span>
                                      Conversion {fmtCcy(pricingObj.conversion_cost, configResult.currency)}
                                    </span>
                                    <span>
                                      Total Cost {fmtCcy(pricingObj.total_cost, configResult.currency)}
                                    </span>
                                    <span style={{ color: "var(--status-green)", fontWeight: 650 }}>
                                      Margin {fmtCcy(pricingObj.gross_margin, configResult.currency)}
                                    </span>
                                  </div>
                                </div>
                              )}

                              {rawRoutingOps.length > 0 && (
                                <div className="card" data-testid="configurator-routing-table">
                                  <div className="card-header">
                                    <h3 className="card-title" style={{ fontSize: "var(--text-sm)" }}>
                                      <Wrench size={13} />
                                      <span>Exploded Shop Routing Operations</span>
                                    </h3>
                                    <span className="badge badge-neutral mono">
                                      {rawRoutingOps.length} op{rawRoutingOps.length === 1 ? "" : "s"}
                                    </span>
                                  </div>
                                  <div className="table-wrap">
                                    <table className="data-table">
                                      <thead>
                                        <tr>
                                          <th>Seq</th>
                                          <th>Work Center</th>
                                          <th>Operation</th>
                                          <th className="align-right">Setup (m)</th>
                                          <th className="align-right">Run (m/ea)</th>
                                        </tr>
                                      </thead>
                                      <tbody>
                                        {rawRoutingOps.map((op, idx) => (
                                          <tr key={`${String(op.seq ?? op.op_seq ?? idx)}`} style={{ cursor: "default" }}>
                                            <td className="mono">{String(op.seq ?? op.op_seq ?? (idx + 1) * 10)}</td>
                                            <td className="mono" style={{ fontWeight: 650 }}>
                                              {String(op.work_center_id ?? "WC")}
                                            </td>
                                            <td>{String(op.description ?? op.name ?? "Operation")}</td>
                                            <td className="align-right mono num">
                                              {String(op.setup_minutes ?? "0")}
                                            </td>
                                            <td className="align-right mono num">
                                              {String(op.run_minutes_per_unit ?? op.run_minutes ?? "0")}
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

                          {/* Exploded BOM Lines */}
                          {(configResult.bom_lines ?? []).length > 0 && (
                            <div className="card">
                              <div className="card-header">
                                <h3 className="card-title" style={{ fontSize: "var(--text-sm)" }}>
                                  <Layers size={13} />
                                  <span>Exploded Variant Bill of Materials</span>
                                </h3>
                                <span className="badge badge-teal mono">
                                  {(configResult.bom_lines ?? []).length} component
                                  {(configResult.bom_lines ?? []).length === 1 ? "" : "s"}
                                </span>
                              </div>
                              <div className="table-wrap">
                                <table className="data-table">
                                  <thead>
                                    <tr>
                                      <th>Item</th>
                                      <th>Part</th>
                                      <th>Description</th>
                                      <th>Category</th>
                                      <th className="align-right">Qty</th>
                                      <th className="align-right">Unit Cost</th>
                                      <th className="align-right">Extended Cost</th>
                                      <th className="align-right">Lead</th>
                                    </tr>
                                  </thead>
                                  <tbody>
                                    {(configResult.bom_lines ?? []).map((bl, idx) => {
                                      const solidName =
                                        typeof bl.solid_name === "string" ? bl.solid_name : null;
                                      return (
                                        <tr
                                          key={`${String(bl.item_no ?? idx)}-${String(bl.part_id ?? idx)}`}
                                          onClick={() => {
                                            if (solidName) setSelectedConfigSolid(solidName);
                                          }}
                                        >
                                          <td className="mono">{String(bl.item_no ?? (idx + 1) * 10)}</td>
                                          <td className="mono" style={{ fontWeight: 650 }}>
                                            {String(bl.part_id ?? "")}
                                          </td>
                                          <td>{String(bl.description ?? "")}</td>
                                          <td>
                                            <span className="badge badge-neutral">
                                              {String(bl.category ?? "Component")}
                                            </span>
                                          </td>
                                          <td className="align-right mono num">{formatQtyField(bl.qty)}</td>
                                          <td className="align-right money">
                                            {fmtCcy(bl.unit_cost, configResult.currency)}
                                          </td>
                                          <td className="align-right money" style={{ fontWeight: 650 }}>
                                            {fmtCcy(bl.extended_cost, configResult.currency)}
                                          </td>
                                          <td className="align-right mono">
                                            {bl.lead_time_days != null ? `${String(bl.lead_time_days)}d` : "—"}
                                          </td>
                                        </tr>
                                      );
                                    })}
                                  </tbody>
                                </table>
                              </div>
                            </div>
                          )}
                        </div>
                      );
                    })()}
                  </>
                )
              )}
            </>
          )}
        </div>
      )}

      {/* =====================================================================
       * TAB 4: SAP SD SANDBOX (ONLY WHEN profileConfig.showHanaTabs IS TRUE)
       * ===================================================================== */}
      {subtab === "hana-sd" && profileConfig.showHanaTabs && (
        <div
          data-testid="hana-sales-panel"
          style={{ display: "flex", flexDirection: "column", gap: "var(--gap-md)" }}
        >
          {hanaOrders.length === 0 || !selectedHanaOrder ? (
            <div className="card">
              <div className="card-body" style={{ color: "var(--text-muted)", fontSize: "var(--text-sm)" }}>
                {hanaSalesQuery.isLoading
                  ? "Loading SAP HANA SD orders, pricing waterfalls, VBPA partners & VBFA flow…"
                  : "No SAP HANA Sales Orders imported in this tenant snapshot."}
              </div>
            </div>
          ) : (
            <>
              {/* Order Selector Cards */}
              <div className="grid-3">
                {hanaOrders.map((order) => {
                  const active = order.vbeln === selectedHanaOrder.vbeln;
                  const released = isCreditReleased(order);
                  return (
                    <div
                      key={order.vbeln}
                      className={`kpi-card${active ? " selected" : ""}`}
                      data-testid={`hana-so-card-${order.vbeln}`}
                      onClick={() => {
                        setSelectedOrderId(order.vbeln);
                        const firstPosnr = order.lines[0]?.posnr ?? "000010";
                        setSelectedHanaLinePosnr(firstPosnr);
                        if (order.lines[0]) inspectHanaOrderLine(order, firstPosnr);
                      }}
                    >
                      <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 6 }}>
                        <span className="mono" style={{ fontWeight: 700, fontSize: "var(--text-md)" }}>
                          {order.auart === "RE" ? `RE ${order.vbeln}` : `SO ${order.vbeln}`}
                        </span>
                        <span className={`badge ${order.auart === "RE" ? "badge-orange" : "badge-teal"} mono`}>
                          {order.auart === "RE" ? "RETURN (RE)" : `${order.company} · ${order.currency}`}
                        </span>
                      </div>
                      <div style={{ fontSize: "var(--text-sm)", fontWeight: 600 }}>
                        {order.customerName}
                      </div>
                      <div className="mono num" style={{ fontSize: "var(--text-lg)", fontWeight: 700 }}>
                        {order.orderNetTotal}
                      </div>
                      <div style={{ display: "flex", gap: 4, flexWrap: "wrap", marginTop: 2 }}>
                        {order.creditBlocked && !released && (
                          <span className="badge badge-red">
                            Credit {order.creditOverLimit ?? "Blocked"}
                          </span>
                        )}
                        {(order.cmgst || order.creditBlocked) && released && (
                          <span className="badge badge-green">Credit Released (Sandbox)</span>
                        )}
                        {order.lifsk && <span className="badge badge-orange">LIFSK {order.lifsk}</span>}
                        {order.faksk && <span className="badge badge-amber">FAKSK {order.faksk}</span>}
                        {order.kmatConfig && <span className="badge badge-blue">KMAT · 4-Party VBPA</span>}
                        {order.returnInfo && (
                          <span className="badge badge-orange">BWART 651 · ABGRU 04</span>
                        )}
                      </div>
                    </div>
                  );
                })}
              </div>

              {/* Selected Order Header + Hold Badges + Honest Simulate Release */}
              <div className="card">
                <div className="card-header">
                  <div>
                    <h2 className="card-title">
                      <ShoppingCart size={14} />
                      <span>
                        {selectedHanaOrder.auart === "RE"
                          ? `Return Order ${selectedHanaOrder.vbeln}`
                          : `Sales Order ${selectedHanaOrder.vbeln}`}{" "}
                        — {selectedHanaOrder.customerName}
                      </span>
                    </h2>
                    <div style={{ fontSize: "var(--text-xs)", color: "var(--text-secondary)", marginTop: 2 }}>
                      VKORG {selectedHanaOrder.vkorg} · KNUMV {selectedHanaOrder.knumv}
                      {selectedHanaOrder.vgbel ? ` · Ref Doc ${selectedHanaOrder.vgbel}` : ""}
                      {selectedHanaOrder.zzEndUseProject
                        ? ` · ZZ_END_USE_PROJECT=${selectedHanaOrder.zzEndUseProject}`
                        : ""}
                    </div>
                  </div>
                  <div style={{ display: "flex", alignItems: "center", gap: 6, flexWrap: "wrap" }}>
                    {(selectedHanaOrder.cmgst || selectedHanaOrder.creditBlocked) &&
                      (isCreditReleased(selectedHanaOrder) ? (
                        <span className="badge badge-green" data-testid="hana-credit-status-badge">
                          <CheckCircle2 size={12} />
                          <span>CREDIT RELEASED (SANDBOX)</span>
                        </span>
                      ) : selectedHanaOrder.creditBlocked ? (
                        <span className="badge badge-red" data-testid="hana-credit-status-badge">
                          <ShieldAlert size={12} />
                          <span>
                            CREDIT BLOCKED
                            {selectedHanaOrder.creditOverLimit
                              ? ` (${selectedHanaOrder.creditOverLimit} over ${selectedHanaOrder.creditLimit ?? ""})`
                              : ""}
                          </span>
                        </span>
                      ) : null)}
                    {selectedHanaOrder.lifsk && (
                      <span className="badge badge-orange">
                        DELIVERY BLOCK {selectedHanaOrder.lifsk}
                      </span>
                    )}
                    {selectedHanaOrder.faksk && (
                      <span className="badge badge-amber">
                        BILLING BLOCK {selectedHanaOrder.faksk}
                      </span>
                    )}
                    {(selectedHanaOrder.cmgst || selectedHanaOrder.creditBlocked) && (
                      <button
                        type="button"
                        className="btn btn-primary"
                        data-testid={`simulate-credit-release-${selectedHanaOrder.vbeln}`}
                        disabled={
                          isCreditReleased(selectedHanaOrder) ||
                          releasingId === selectedHanaOrder.vbeln
                        }
                        onClick={() => void handleSimulateRelease(selectedHanaOrder)}
                      >
                        <Unlock size={13} />
                        <span>
                          {isCreditReleased(selectedHanaOrder)
                            ? "Credit Released"
                            : releasingId === selectedHanaOrder.vbeln
                              ? "Releasing…"
                              : "Simulate Release"}
                        </span>
                      </button>
                    )}
                  </div>
                </div>

                {/* Order lines table; selecting a line updates the pricing waterfall */}
                <div className="table-wrap">
                  <table className="data-table">
                    <thead>
                      <tr>
                        <th>Line</th>
                        <th>Material</th>
                        <th>Description</th>
                        <th className="align-right">Ordered</th>
                        <th className="align-right">Shipped</th>
                        <th className="align-right">Open</th>
                        <th className="align-right">Net Value</th>
                        <th>Status / Tags</th>
                      </tr>
                    </thead>
                    <tbody>
                      {selectedHanaOrder.lines.map((line) => {
                        const isLineSelected = activeHanaLine?.posnr === line.posnr;
                        const rowClasses = [
                          line.rejectionCode ? "row-rejected" : "",
                          isLineSelected ? "selected" : "",
                        ]
                          .filter(Boolean)
                          .join(" ");
                        return (
                          <tr
                            key={line.posnr}
                            className={rowClasses || undefined}
                            data-testid={`hana-so-line-${selectedHanaOrder.vbeln}-${line.posnr}`}
                            onClick={() => inspectHanaOrderLine(selectedHanaOrder, line.posnr)}
                          >
                            <td className="mono">{line.posnr}</td>
                            <td className="mono" style={{ fontWeight: 700 }}>
                              {line.matnr}
                            </td>
                            <td>{line.description}</td>
                            <td className="align-right mono num">
                              {line.orderedQty} {line.unit}
                            </td>
                            <td className="align-right mono num">
                              {line.shippedQty} {line.unit}
                            </td>
                            <td className="align-right mono num" style={{ fontWeight: 700 }}>
                              {line.openQty} {line.unit}
                            </td>
                            <td className="align-right money" style={{ fontWeight: 700 }}>
                              {line.netValue}
                            </td>
                            <td>
                              <div className="no-strike" style={{ gap: 4, flexWrap: "wrap" }}>
                                {line.rejectionCode && (
                                  <span className="badge badge-red mono">{line.rejectionLabel}</span>
                                )}
                                {line.deliveryBlock && (
                                  <span className="badge badge-orange mono">
                                    {line.deliveryBlock}
                                  </span>
                                )}
                                {line.zzTagNo && (
                                  <span className="badge badge-teal mono">
                                    ZZ_TAG_NO={line.zzTagNo}
                                  </span>
                                )}
                                {!line.rejectionCode && !line.deliveryBlock && !line.zzTagNo && (
                                  <span
                                    className={`badge ${isLineSelected ? "badge-teal" : "badge-green"}`}
                                  >
                                    {isLineSelected ? "Viewing Waterfall" : "Click for Waterfall"}
                                  </span>
                                )}
                              </div>
                            </td>
                          </tr>
                        );
                      })}
                    </tbody>
                  </table>
                </div>
              </div>

              {/* Return & Credit Memo Dispute Card */}
              {selectedHanaOrder.returnInfo && (
                <div className="card" data-testid="hana-return-dispute-card">
                  <div className="card-header">
                    <h2 className="card-title">
                      <AlertTriangle size={14} style={{ color: "var(--status-orange)" }} />
                      <span>
                        Return Disposition (BWART {selectedHanaOrder.returnInfo.bwart}) &amp;
                        Disputed Credit Memo ({selectedHanaOrder.returnInfo.creditMemoId})
                      </span>
                    </h2>
                    <span className="badge badge-green mono">
                      Outbound MRP Demand: {selectedHanaOrder.returnInfo.mrpOutboundDemand}
                    </span>
                  </div>
                  <div className="card-body grid-3">
                    <div className="kpi-card">
                      <span className="kpi-label">Returns Stock Bucket</span>
                      <span className="kpi-value" style={{ fontSize: "var(--text-md)" }}>
                        {selectedHanaOrder.returnInfo.stockBucket}
                      </span>
                      <span className="kpi-sub mono">
                        Return Delivery {selectedHanaOrder.returnInfo.returnDelivery} · Ref Invoice{" "}
                        {selectedHanaOrder.returnInfo.originalInvoice}
                      </span>
                    </div>
                    <div className="kpi-card">
                      <span className="kpi-label">Claimed vs Approved Net</span>
                      <span className="kpi-value mono num">
                        {selectedHanaOrder.returnInfo.claimedAmount} →{" "}
                        {selectedHanaOrder.returnInfo.netAfterRestock}
                      </span>
                      <span className="kpi-sub mono">
                        {selectedHanaOrder.returnInfo.restockCondition}
                      </span>
                    </div>
                    <div className="kpi-card">
                      <span className="kpi-label">
                        Active ZRSK Dispute ({selectedHanaOrder.returnInfo.creditMemoFaksk})
                      </span>
                      <span className="kpi-value mono num" style={{ color: "var(--status-red)" }}>
                        {selectedHanaOrder.returnInfo.disputeAmount}
                      </span>
                      <span className="kpi-sub mono">
                        Pending QA verdict → VBRK {selectedHanaOrder.returnInfo.pendingVbrk}
                      </span>
                    </div>
                  </div>
                </div>
              )}

              {/* Per-Line PRCD_ELEMENTS Pricing Waterfall + 4-Party VBPA Partner Strip */}
              <div className="grid-2">
                <div className="card" data-testid="hana-pricing-waterfall">
                  <div className="card-header">
                    <h2 className="card-title">
                      <Layers size={14} />
                      <span>
                        PRCD_ELEMENTS Pricing Waterfall (KNUMV {selectedHanaOrder.knumv}
                        {activeHanaLine ? ` · Line ${activeHanaLine.posnr}` : ""})
                      </span>
                    </h2>
                    <div style={{ display: "flex", gap: 6, flexWrap: "wrap", alignItems: "center" }}>
                      {activeHanaVprsCost && (
                        <span className="badge badge-neutral mono">VPRS {activeHanaVprsCost}</span>
                      )}
                      {activeHanaMarginPct && (
                        <span className="badge badge-green mono num">
                          VPRS Margin {activeHanaMarginPct} ({activeHanaMarginAmount})
                        </span>
                      )}
                    </div>
                  </div>
                  <div className="table-wrap">
                    <table className="data-table">
                      <thead>
                        <tr>
                          <th>Step</th>
                          <th>Cond</th>
                          <th>Condition Description</th>
                          <th className="align-right">Rate</th>
                          <th className="align-right">Amount</th>
                        </tr>
                      </thead>
                      <tbody>
                        {activeHanaWaterfall.map((step, idx) => {
                          const isInactive = Boolean(step.inactiveReason);
                          return (
                            <tr
                              key={`${activeHanaLine?.posnr ?? "0"}-${step.step}-${step.kschl}-${idx}`}
                              className={step.isTotal ? "stmt-grand-row" : undefined}
                              style={
                                isInactive
                                  ? { opacity: 0.56, textDecoration: "line-through" }
                                  : undefined
                              }
                              onClick={() =>
                                activeHanaLine &&
                                inspectHanaOrderLine(selectedHanaOrder, activeHanaLine.posnr)
                              }
                            >
                              <td className="mono num">{step.step}</td>
                              <td className="mono" style={{ fontWeight: 700 }}>
                                {step.kschl}
                                {step.statistical && (
                                  <span
                                    className="badge badge-neutral"
                                    style={{ marginLeft: 5, textDecoration: "none", display: "inline-flex" }}
                                  >
                                    KSTAT=X
                                  </span>
                                )}
                                {step.inactiveReason && (
                                  <span
                                    className="badge badge-amber mono"
                                    data-testid={`hana-cond-inactive-${step.kschl}`}
                                    style={{ marginLeft: 5, textDecoration: "none", display: "inline-flex" }}
                                    title={`SAP KINAK=${step.inactiveReason} (Inactive condition excluded from totals)`}
                                  >
                                    KINAK={step.inactiveReason}
                                  </span>
                                )}
                              </td>
                              <td>{step.label}</td>
                              <td className="align-right mono num">{step.rate}</td>
                              <td
                                className={`align-right money ${
                                  isInactive
                                    ? ""
                                    : step.amount.startsWith("-")
                                      ? "money-neg"
                                      : step.isTotal
                                        ? "money-pos"
                                        : ""
                                }`}
                                style={{ fontWeight: step.isTotal ? 750 : 600 }}
                              >
                                {step.amount}
                              </td>
                            </tr>
                          );
                        })}
                      </tbody>
                    </table>
                  </div>
                </div>

                {/* 4-Party VBPA Partner Strip */}
                <div className="card" data-testid="hana-vbpa-strip">
                  <div className="card-header">
                    <h2 className="card-title">
                      <Users size={14} />
                      <span>4-Party VBPA Partner Functions (AG / WE / RE / RG)</span>
                    </h2>
                    <span className="badge badge-teal mono">
                      {selectedHanaOrder.partners.length} roles
                    </span>
                  </div>
                  <div className="card-body" style={{ display: "flex", flexDirection: "column", gap: 8 }}>
                    {selectedHanaOrder.partners.map((p, idx) => (
                      <div
                        key={`${p.parvw}-${p.partnerId}-${idx}`}
                        onClick={() =>
                          inspect({
                            id: `${selectedHanaOrder.vbeln}:${p.parvw}:${p.partnerId}`,
                            kind: `VBPA Partner · ${p.role}`,
                            area: "operations",
                            title: `${p.parvw} ${p.role} — ${p.name}`,
                            status: { label: p.city, tone: "teal" },
                            deepLink: `bomcad://${activeTenant}/operations/sales/vbpa/${selectedHanaOrder.vbeln}/${p.parvw}`,
                            hanaLineageRef: isLiveServerConnected
                              ? { entity: "sales_order", id: selectedHanaOrder.vbeln }
                              : undefined,
                            sapLineage: {
                              sourceTable: "VBPA / BUT000 / KNA1",
                              sapKey: `${selectedHanaOrder.vbeln} / ${p.parvw} / ${p.partnerId}`,
                              mandt: isLiveServerConnected ? hanaMeta.mandt || "—" : "100",
                              zzExtensions: {
                                PARVW: p.parvw,
                                KUNNR: p.partnerId,
                              },
                            },
                            sections: [
                              {
                                title: "Partner Provenance",
                                items: [
                                  { label: "Function", value: `${p.parvw} (${p.role})`, mono: true },
                                  { label: "Partner ID", value: p.partnerId, mono: true },
                                  { label: "Location", value: p.city },
                                  { label: "Tax / AR Impact", value: p.provenance },
                                ],
                              },
                            ],
                          })
                        }
                        style={{
                          display: "flex",
                          justifyContent: "space-between",
                          alignItems: "center",
                          gap: 10,
                          padding: "8px 10px",
                          borderRadius: "var(--radius-sm)",
                          border: "1px solid var(--border-hairline)",
                          cursor: "pointer",
                        }}
                      >
                        <div>
                          <div style={{ display: "flex", alignItems: "center", gap: 6 }}>
                            <span className="badge badge-teal mono">{p.parvw}</span>
                            <strong>{p.role}</strong>
                            <span
                              className="mono"
                              style={{ fontSize: "var(--text-xs)", color: "var(--text-muted)" }}
                            >
                              {p.partnerId}
                            </span>
                          </div>
                          <div style={{ fontWeight: 600, marginTop: 2 }}>{p.name}</div>
                          <div style={{ fontSize: "var(--text-xs)", color: "var(--text-secondary)" }}>
                            {p.city} · {p.provenance}
                          </div>
                        </div>
                      </div>
                    ))}
                  </div>
                </div>
              </div>

              {/* Customer Sales Area (KNVV) Card */}
              {selectedHanaOrder.customerSalesArea && (
                <div className="card" data-testid="hana-knvv-sales-area">
                  <div className="card-header">
                    <h2 className="card-title">
                      <Users size={14} />
                      <span>
                        Customer Sales Area (KNVV) — {selectedHanaOrder.customerSalesArea.kunnr}
                      </span>
                    </h2>
                    <span className="badge badge-teal mono">
                      {selectedHanaOrder.customerSalesArea.vkorg} /{" "}
                      {selectedHanaOrder.customerSalesArea.vtweg} /{" "}
                      {selectedHanaOrder.customerSalesArea.spart}
                    </span>
                  </div>
                  <div className="card-body kpi-grid">
                    <div className="kpi-card" style={{ cursor: "default" }}>
                      <span className="kpi-label">Sales Area (VKORG / VTWEG / SPART)</span>
                      <span className="kpi-value mono" style={{ fontSize: "var(--text-md)" }}>
                        {selectedHanaOrder.customerSalesArea.vkorg} ·{" "}
                        {selectedHanaOrder.customerSalesArea.vtweg} ·{" "}
                        {selectedHanaOrder.customerSalesArea.spart}
                      </span>
                      <span className="kpi-sub mono">
                        Currency {selectedHanaOrder.customerSalesArea.currency}
                      </span>
                    </div>
                    <div className="kpi-card" style={{ cursor: "default" }}>
                      <span className="kpi-label">Incoterms &amp; Payment Terms</span>
                      <span className="kpi-value mono" style={{ fontSize: "var(--text-md)" }}>
                        {selectedHanaOrder.customerSalesArea.incoterms || "—"}
                      </span>
                      <span className="kpi-sub mono">
                        Terms {selectedHanaOrder.customerSalesArea.paymentTerms || "Standard"}
                      </span>
                    </div>
                    <div className="kpi-card" style={{ cursor: "default" }}>
                      <span className="kpi-label">Price Group &amp; Priority</span>
                      <span className="kpi-value mono" style={{ fontSize: "var(--text-md)" }}>
                        {selectedHanaOrder.customerSalesArea.priceGroup || "Standard"}
                      </span>
                      <span className="kpi-sub mono">
                        Delivery Priority {selectedHanaOrder.customerSalesArea.deliveryPriority || "02"}
                      </span>
                    </div>
                    <div className="kpi-card" style={{ cursor: "default" }}>
                      <span className="kpi-label">Blocks (AUFSD / LIFSD / FAKSD)</span>
                      <span className="kpi-value mono" style={{ fontSize: "var(--text-md)" }}>
                        {selectedHanaOrder.customerSalesArea.aufsd || "—"} /{" "}
                        {selectedHanaOrder.customerSalesArea.lifsd || "—"} /{" "}
                        {selectedHanaOrder.customerSalesArea.faksd || "—"}
                      </span>
                      <span className="kpi-sub mono">
                        {selectedHanaOrder.customerSalesArea.partnerFunctions.length} KNVP partner function
                        {selectedHanaOrder.customerSalesArea.partnerFunctions.length === 1 ? "" : "s"}
                      </span>
                    </div>
                  </div>
                </div>
              )}

              {/* VBEP Schedule Lines + VBRK/VBRP Billing + FPLA/FPLT Milestones */}
              {(selectedHanaOrder.scheduleLines.length > 0 ||
                selectedHanaOrder.billingDocs.length > 0 ||
                selectedHanaOrder.milestonePlans.length > 0) && (
                <div className="grid-2">
                  {selectedHanaOrder.scheduleLines.length > 0 && (
                    <div className="card" data-testid="hana-vbep-schedule">
                      <div className="card-header">
                        <h2 className="card-title">
                          <Calendar size={14} />
                          <span>VBEP Schedule Lines</span>
                        </h2>
                        <span className="badge badge-teal mono">
                          {selectedHanaOrder.scheduleLines.length} lines
                        </span>
                      </div>
                      <div className="table-wrap">
                        <table className="data-table">
                          <thead>
                            <tr>
                              <th>Item / Sched</th>
                              <th>Delivery Date</th>
                              <th className="align-right">Order (WMENG)</th>
                              <th className="align-right">Confirmed (BMENG)</th>
                              <th className="align-right">Shipped</th>
                            </tr>
                          </thead>
                          <tbody>
                            {selectedHanaOrder.scheduleLines.map((sl, idx) => (
                              <tr key={`${sl.posnr}-${sl.etenr}-${idx}`}>
                                <td className="mono">
                                  {sl.posnr} / {sl.etenr}
                                </td>
                                <td className="mono date-cell">{sl.edatu}</td>
                                <td className="align-right mono num">{sl.wmeng}</td>
                                <td className="align-right mono num">{sl.bmeng}</td>
                                <td className="align-right mono num">{sl.shippedQty}</td>
                              </tr>
                            ))}
                          </tbody>
                        </table>
                      </div>
                    </div>
                  )}

                  {(selectedHanaOrder.billingDocs.length > 0 ||
                    selectedHanaOrder.milestonePlans.length > 0) && (
                    <div className="card" data-testid="hana-billing-milestones">
                      <div className="card-header">
                        <h2 className="card-title">
                          <FileText size={14} />
                          <span>VBRK / VBRP Billing &amp; FPLA / FPLT Milestones</span>
                        </h2>
                        <span className="badge badge-neutral mono">
                          {selectedHanaOrder.billingDocs.length} VBRK ·{" "}
                          {selectedHanaOrder.milestonePlans.length} FPLT
                        </span>
                      </div>
                      <div className="table-wrap">
                        <table className="data-table">
                          <thead>
                            <tr>
                              <th>Doc / Milestone</th>
                              <th>Type / Description</th>
                              <th>Date</th>
                              <th className="align-right">Amount</th>
                              <th>Status</th>
                            </tr>
                          </thead>
                          <tbody>
                            {selectedHanaOrder.billingDocs.map((b) => (
                              <tr key={b.vbeln}>
                                <td className="mono" style={{ fontWeight: 650 }}>
                                  {b.vbeln}
                                </td>
                                <td>VBRK {b.fkart}</td>
                                <td className="mono date-cell">{b.fkdat}</td>
                                <td className="align-right money">{b.netwr}</td>
                                <td>
                                  <span className="status-signal ok">
                                    <span className="dot" />
                                    <span>{formatStatusLabel(b.status)}</span>
                                  </span>
                                </td>
                              </tr>
                            ))}
                            {selectedHanaOrder.milestonePlans.map((m) => (
                              <tr key={`${m.fplnr}-${m.fpltr}`}>
                                <td className="mono" style={{ fontWeight: 650 }}>
                                  {m.fplnr}/{m.fpltr}
                                </td>
                                <td>
                                  {m.description} ({m.pct})
                                </td>
                                <td className="mono date-cell">{m.afdat}</td>
                                <td className="align-right money">{m.amount}</td>
                                <td>
                                  <span className="status-signal neutral">
                                    <span className="dot" />
                                    <span>{formatStatusLabel(m.status)}</span>
                                  </span>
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

              {/* KMAT Variant Configuration */}
              {selectedHanaOrder.kmatConfig && (
                <div className="card" data-testid="hana-kmat-config">
                  <div className="card-header">
                    <h2 className="card-title">
                      <Sliders size={14} />
                      <span>
                        CUOBJ / AUSP Variant Configuration — {selectedHanaOrder.kmatConfig.material}
                      </span>
                    </h2>
                    <div style={{ display: "flex", gap: 6 }}>
                      <span className="badge badge-blue mono">
                        CUOBJ {selectedHanaOrder.kmatConfig.cuobj}
                      </span>
                      <span className="badge badge-teal mono">
                        ZZ_TAG_NO={selectedHanaOrder.kmatConfig.zzTagNo}
                      </span>
                    </div>
                  </div>
                  <div className="card-body kpi-grid">
                    {selectedHanaOrder.kmatConfig.characteristics.map((ch) => (
                      <div
                        key={ch.name}
                        className="kpi-card"
                        onClick={() =>
                          inspect({
                            id: `${selectedHanaOrder.kmatConfig!.cuobj}:${ch.name}`,
                            kind: "KMAT Characteristic (AUSP)",
                            area: "operations",
                            title: `${ch.name} = ${ch.value}`,
                            status: {
                              label: ch.surcharge ?? "Standard Spec",
                              tone: ch.surcharge ? "orange" : "teal",
                            },
                            deepLink: `bomcad://${activeTenant}/operations/sales/kmat/${selectedHanaOrder.kmatConfig!.cuobj}/${ch.name}`,
                            hanaLineageRef: isLiveServerConnected
                              ? { entity: "sales_order", id: selectedHanaOrder.vbeln }
                              : undefined,
                            sapLineage: {
                              sourceTable: "CABN / AUSP / INOB",
                              sapKey: `CUOBJ ${selectedHanaOrder.kmatConfig!.cuobj} · ${ch.name}`,
                              mandt: isLiveServerConnected ? hanaMeta.mandt || "—" : "100",
                              zzExtensions: {
                                ZZ_TAG_NO: selectedHanaOrder.kmatConfig!.zzTagNo,
                                ...(selectedHanaOrder.zzEndUseProject
                                  ? { ZZ_END_USE_PROJECT: selectedHanaOrder.zzEndUseProject }
                                  : {}),
                                [ch.name]: ch.value,
                              },
                            },
                            sections: [
                              {
                                title: "Variant Pricing & Config",
                                items: [
                                  { label: "Characteristic", value: ch.name, mono: true },
                                  { label: "Assigned Value", value: ch.value, mono: true },
                                  { label: "VA00 Surcharge", value: ch.surcharge ?? "None", mono: true },
                                ],
                              },
                            ],
                          })
                        }
                      >
                        <span className="kpi-label mono">{ch.name}</span>
                        <span className="kpi-value mono" style={{ fontSize: "var(--text-md)" }}>
                          {ch.value}
                        </span>
                        <span className="kpi-sub mono">{ch.surcharge ?? "Included in base spec"}</span>
                      </div>
                    ))}
                  </div>
                </div>
              )}

              {/* Clickable VBFA Document Flow Graph */}
              <div className="card" data-testid="hana-vbfa-flow">
                <div className="card-header">
                  <h2 className="card-title">
                    <GitBranch size={14} />
                    <span>
                      VBFA Document Flow ({selectedHanaOrder.vbfaFlow.length}-Hop Clickable Chain)
                    </span>
                  </h2>
                  <span className="badge badge-neutral">
                    Click any node to load SAP Lineage in Inspector
                  </span>
                </div>
                <div className="card-body">
                  <div className="vbfa-chain">
                    {selectedHanaOrder.vbfaFlow.map((hop, idx) => (
                      <div key={`${hop.docNumber}-${idx}`} style={{ display: "contents" }}>
                        <button
                          type="button"
                          className={`vbfa-node${selectedVbfaDoc === hop.docNumber ? " active" : ""}`}
                          data-testid={`vbfa-node-${hop.docNumber}`}
                          onClick={() => inspectVbfaNode(selectedHanaOrder, hop)}
                        >
                          <div
                            style={{
                              display: "flex",
                              justifyContent: "space-between",
                              alignItems: "center",
                              gap: 4,
                            }}
                          >
                            <span className="badge badge-teal mono">
                              #{hop.seq} · {hop.vbtyp}
                            </span>
                            <span
                              className="mono"
                              style={{ fontSize: "var(--text-xs)", color: "var(--text-muted)" }}
                            >
                              {hop.table}
                            </span>
                          </div>
                          <div className="mono" style={{ fontWeight: 700, fontSize: "var(--text-sm)" }}>
                            {hop.docNumber}
                          </div>
                          <div style={{ fontWeight: 600, fontSize: "var(--text-xs)" }}>
                            {hop.docType}
                          </div>
                          <div style={{ fontSize: "var(--text-xs)", color: "var(--text-secondary)" }}>
                            {hop.detail}
                          </div>
                        </button>
                        {idx < selectedHanaOrder.vbfaFlow.length - 1 && (
                          <span className="vbfa-arrow" aria-hidden="true">
                            →
                          </span>
                        )}
                      </div>
                    ))}
                  </div>
                </div>
              </div>
            </>
          )}
        </div>
      )}

      {/* =====================================================================
       * MODALS & DRAWERS
       * ===================================================================== */}

      {/* Create / Edit Multi-Line Sales Order Modal */}
      <SalesOrderModal
        open={soModalOpen}
        onClose={() => {
          setSoModalOpen(false);
          setEditingOrderEntry(null);
          setSoPrefill(null);
        }}
        tenant={activeTenant}
        company={activeCompany}
        isLiveServerConnected={isLiveServerConnected}
        customers={liveCustomers}
        items={liveItems}
        plants={livePlants}
        editingOrder={editingOrderEntry}
        prefill={soPrefill}
        existingOrderCount={salesOrderEntries.length}
        showHanaTabs={profileConfig.showHanaTabs}
        onSaved={(savedOrder, isEdit) => {
          if (!isLiveServerConnected) {
            setPreviewOrders((prev) =>
              isEdit
                ? prev.map((o) => (o.id === savedOrder.id ? savedOrder : o))
                : [savedOrder, ...prev],
            );
          } else {
            void Promise.all([
              queryClient.invalidateQueries({ queryKey: ["master-sales-orders", activeTenant] }),
              queryClient.invalidateQueries({
                queryKey: ["sales-order-diagnostics", activeTenant],
              }),
              queryClient.invalidateQueries({ queryKey: ["sales-orders-readiness", activeTenant] }),
              queryClient.invalidateQueries({ queryKey: ["sales-escalations", activeTenant] }),
              queryClient.invalidateQueries({ queryKey: ["overview", activeTenant] }),
            ]);
          }
          setSelectedSoId(savedOrder.id);
          setOrderDrawerOpen(true);
          setSubtab("orders");
          pushToast({
            tone: "ok",
            title: isEdit
              ? `Updated Sales Order ${savedOrder.id}`
              : `Created Sales Order ${savedOrder.id}`,
            detail: `${savedOrder.lines.length} line(s) · ${formatMoney(
              computeOrderTotal(savedOrder),
              savedOrder.currency,
            )}`,
          });
        }}
        onError={reportApiError}
      />

      {/* Manage blocks and credit hold drawer */}
      {(() => {
        const blocksCust = blocksTarget ? customerMap.get(blocksTarget.customer_id) : undefined;
        const blocksDiag =
          blocksTarget && activeDiagnostics?.order?.id === blocksTarget.id
            ? activeDiagnostics
            : null;
        const blocksHoldScope = classifyOrderHoldReleaseScope(
          blocksTarget,
          blocksCust,
          (blocksDiag?.blockers ?? []) as ExtendedSalesOrderBlocker[],
        );
        const blocksHoldCopy = holdReleaseCopy(blocksHoldScope);
        const blocksCreditLower = (blocksTarget?.credit_status ?? "").trim().toLowerCase();
        const liveHoldsGovernRouting = Boolean(
          blocksTarget &&
            (Boolean(blocksTarget.delivery_block?.trim()) ||
              Boolean(blocksTarget.billing_block?.trim()) ||
              blocksCreditLower === "blocked" ||
              Boolean(blocksCust?.credit_hold && blocksCreditLower !== "released") ||
              Boolean(blocksCust?.delivery_block?.trim()) ||
              Boolean(blocksCust?.billing_block?.trim()) ||
              (blocksDiag?.blockers ?? []).some((b) =>
                [
                  "CREDIT_BLOCKED",
                  "CUSTOMER_CREDIT_HOLD",
                  "CREDIT_LIMIT_EXCEEDED",
                  "ORDER_DELIVERY_BLOCK",
                  "ORDER_BILLING_BLOCK",
                  "CUSTOMER_DELIVERY_BLOCK",
                  "CUSTOMER_BILLING_BLOCK",
                ].includes(b.code.toUpperCase()),
              )),
        );

        return (
          <DrawerModal
            open={Boolean(blocksTarget)}
            onClose={() => setBlocksTarget(null)}
            title={
              caps.can_manage_credit_and_blocks
                ? `Release Credit & Manage Holds — ${blocksTarget?.id ?? ""}`
                : `${blocksHoldCopy.modalTitlePrefix} — ${blocksTarget?.id ?? ""}`
            }
            subtitle={
              caps.can_manage_credit_and_blocks
                ? "Update delivery block, billing block, or credit release status. Every change is logged automatically in the order's notes."
                : blocksHoldCopy.modalSubtitle
            }
            width="sm"
            testId="so-blocks-drawer"
            footer={
              <div style={{ display: "flex", gap: 8, justifyContent: "flex-end", flexWrap: "wrap" }}>
                <button type="button" className="btn" onClick={() => setBlocksTarget(null)}>
                  Cancel
                </button>
                {canRequestRelease && (
                  <button
                    type="button"
                    className={caps.can_manage_credit_and_blocks ? "btn" : "btn btn-primary"}
                    data-testid="so-blocks-request-approval-btn"
                    disabled={submittingBlocks}
                    onClick={() => void submitBlocksUpdate(true)}
                  >
                    <Send size={13} />
                    <span>
                      {submittingBlocks
                        ? "Submitting…"
                        : caps.can_manage_credit_and_blocks
                          ? "Request Approval (Finance / Engineering)"
                          : blocksHoldCopy.buttonLabel}
                    </span>
                  </button>
                )}
                {caps.can_manage_credit_and_blocks && (
                  <button
                    type="submit"
                    form="so-blocks-form"
                    className="btn btn-primary"
                    data-testid="so-blocks-save-btn"
                    disabled={submittingBlocks}
                  >
                    <Unlock size={13} />
                    <span>{submittingBlocks ? "Saving…" : "Save Hold Changes"}</span>
                  </button>
                )}
              </div>
            }
          >
            <form
              id="so-blocks-form"
              onSubmit={(e) => void handleSaveBlocks(e)}
              style={{ display: "flex", flexDirection: "column", gap: 12 }}
            >
              {caps.can_manage_credit_and_blocks ? (
                <>
                  <div style={{ display: "flex", justifyContent: "flex-end" }}>
                    <button
                      type="button"
                      className="btn"
                      data-testid="so-blocks-clear-all-btn"
                      onClick={() => {
                        setBlockDeliveryInput("");
                        setBlockBillingInput("");
                        setBlockCreditStatus("released");
                        setBlockDepartment("Finance");
                        if (!blockReason.trim()) {
                          setBlockReason("Cleared delivery/billing blocks and approved credit release.");
                        }
                      }}
                    >
                      <ShieldCheck size={13} />
                      <span>Clear All Holds &amp; Release Credit</span>
                    </button>
                  </div>
                  <div className="field">
                    <label htmlFor="so-block-credit-select">Credit Status</label>
                    <select
                      id="so-block-credit-select"
                      data-testid="so-block-credit-select"
                      className="select"
                      value={blockCreditStatus}
                      onChange={(e) =>
                        setBlockCreditStatus(e.target.value as "" | "ok" | "blocked" | "released")
                      }
                    >
                      <option value="">Default (Check customer credit limit)</option>
                      <option value="ok">OK — Clear order credit hold</option>
                      <option value="released">Released — Finance approved override</option>
                      <option value="blocked">Blocked — Hold order for credit review</option>
                    </select>
                  </div>

                  <div className="field">
                    <label htmlFor="so-block-delivery-input">Delivery Block</label>
                    <input
                      id="so-block-delivery-input"
                      data-testid="so-block-delivery-input"
                      className="input"
                      value={blockDeliveryInput}
                      onChange={(e) => setBlockDeliveryInput(e.target.value)}
                      placeholder="Leave blank to clear delivery block"
                    />
                    <div style={{ display: "flex", gap: 6, marginTop: 4, flexWrap: "wrap" }}>
                      <button
                        type="button"
                        className="btn btn-ghost"
                        style={{ fontSize: "var(--text-xs)", padding: "2px 6px" }}
                        onClick={() => setBlockDeliveryInput("")}
                      >
                        Clear block
                      </button>
                      <button
                        type="button"
                        className="btn btn-ghost"
                        style={{ fontSize: "var(--text-xs)", padding: "2px 6px" }}
                        onClick={() => setBlockDeliveryInput("Engineering Sign-Off Required")}
                      >
                        Engineering Sign-Off
                      </button>
                    </div>
                  </div>

                  <div className="field">
                    <label htmlFor="so-block-billing-input">Billing Block</label>
                    <input
                      id="so-block-billing-input"
                      data-testid="so-block-billing-input"
                      className="input"
                      value={blockBillingInput}
                      onChange={(e) => setBlockBillingInput(e.target.value)}
                      placeholder="Leave blank to clear billing block"
                    />
                  </div>
                </>
              ) : (
                <div className="issue-row warn" data-testid="so-blocks-readonly-summary">
                  <div className="issue-head">
                    <span>Current Order Holds (Read-Only)</span>
                    <span className="issue-tag">{blocksHoldCopy.readonlyTag}</span>
                  </div>
                  <div className="kv-list" style={{ marginTop: 6 }}>
                    <span className="kv-k">Credit Status</span>
                    <span className="kv-v">
                      {blocksTarget?.credit_status
                        ? formatStatusLabel(blocksTarget.credit_status)
                        : "Subject to credit check"}
                    </span>
                    <span className="kv-k">Delivery Block</span>
                    <span className="kv-v">{blocksTarget?.delivery_block?.trim() || "None"}</span>
                    <span className="kv-k">Billing Block</span>
                    <span className="kv-v">{blocksTarget?.billing_block?.trim() || "None"}</span>
                    {blocksTarget && blocksCust?.delivery_block?.trim() && (
                      <>
                        <span className="kv-k">Account Delivery Block</span>
                        <span className="kv-v">
                          {blocksCust.delivery_block.trim()} (Customer 360)
                        </span>
                      </>
                    )}
                    {blocksTarget && blocksCust?.billing_block?.trim() && (
                      <>
                        <span className="kv-k">Account Billing Block</span>
                        <span className="kv-v">
                          {blocksCust.billing_block.trim()} (Customer 360)
                        </span>
                      </>
                    )}
                  </div>
                </div>
              )}

              {!liveHoldsGovernRouting && (
                <div className="field">
                  <label htmlFor="so-block-dept">Route To Department</label>
                  <select
                    id="so-block-dept"
                    className="select"
                    value={blockDepartment}
                    onChange={(e) => setBlockDepartment(e.target.value)}
                  >
                    <option value="Finance">Finance</option>
                    <option value="Operations">Operations</option>
                    <option value="Sales">Sales</option>
                    <option value="Engineering">Engineering</option>
                    <option value="Master Data">Master Data</option>
                    <option value="Pricing">Pricing</option>
                  </select>
                </div>
              )}

              <div className="field">
                <label htmlFor="so-block-reason">Reason / Supporting Notes</label>
                <textarea
                  id="so-block-reason"
                  data-testid="so-block-reason-input"
                  className="textarea"
                  rows={3}
                  value={blockReason}
                  onChange={(e) => setBlockReason(e.target.value)}
                  placeholder={blocksHoldCopy.placeholder}
                />
              </div>
            </form>
          </DrawerModal>
        );
      })()}

      {/* Reschedule Sales Order Drawer */}
      <DrawerModal
        open={Boolean(rescheduleTarget)}
        onClose={() => setRescheduleTarget(null)}
        title={`Reschedule ${rescheduleTarget?.id ?? ""}`}
        subtitle="Update the requested ship date across this order and its line items."
        width="sm"
        testId="so-reschedule-drawer"
        footer={
          <div style={{ display: "flex", gap: 8, justifyContent: "flex-end" }}>
            <button type="button" className="btn" onClick={() => setRescheduleTarget(null)}>
              Cancel
            </button>
            <button
              type="submit"
              form="so-reschedule-form"
              className="btn btn-primary"
              data-testid="so-reschedule-save-btn"
              disabled={submittingReschedule}
            >
              <Calendar size={13} />
              <span>{submittingReschedule ? "Saving…" : "Update Ship Date"}</span>
            </button>
          </div>
        }
      >
        <form
          id="so-reschedule-form"
          onSubmit={(e) => void handleRescheduleOrder(e)}
          style={{ display: "flex", flexDirection: "column", gap: 12 }}
        >
          <div className="field">
            <label htmlFor="so-resched-date">New Requested Ship Date</label>
            <input
              id="so-resched-date"
              data-testid="so-reschedule-date-input"
              type="date"
              className="input mono"
              required
              value={rescheduleDate}
              onChange={(e) => setRescheduleDate(e.target.value)}
            />
          </div>
          <div className="field">
            <label htmlFor="so-resched-reason">Reason (Optional)</label>
            <input
              id="so-resched-reason"
              className="input"
              value={rescheduleReason}
              onChange={(e) => setRescheduleReason(e.target.value)}
              placeholder="e.g. Customer requested later dock delivery"
            />
          </div>
        </form>
      </DrawerModal>

      {/* Cancel Sales Order Confirmation Drawer */}
      <DrawerModal
        open={Boolean(cancelTarget)}
        onClose={() => setCancelTarget(null)}
        title={`Cancel Sales Order ${cancelTarget?.id ?? ""}`}
        subtitle="Marks this order as cancelled. Orders with already-shipped quantities cannot be cancelled."
        width="sm"
        testId="so-cancel-drawer"
        footer={
          <div style={{ display: "flex", gap: 8, justifyContent: "flex-end" }}>
            <button type="button" className="btn" onClick={() => setCancelTarget(null)}>
              Keep Order
            </button>
            <button
              type="submit"
              form="so-cancel-form"
              className="btn btn-danger"
              data-testid="so-cancel-confirm-btn"
              disabled={submittingCancel}
            >
              <XCircle size={13} />
              <span>{submittingCancel ? "Cancelling…" : "Confirm Cancel Order"}</span>
            </button>
          </div>
        }
      >
        <form
          id="so-cancel-form"
          onSubmit={(e) => void handleCancelOrder(e)}
          style={{ display: "flex", flexDirection: "column", gap: 12 }}
        >
          <div className="field">
            <label htmlFor="so-cancel-reason">Cancellation Reason</label>
            <input
              id="so-cancel-reason"
              className="input"
              value={cancelReason}
              onChange={(e) => setCancelReason(e.target.value)}
              placeholder="e.g. Customer cancelled purchase order"
            />
          </div>
        </form>
      </DrawerModal>

      {/* Award Quote -> Sales Order + Optional Work Order Drawer */}
      <DrawerModal
        open={Boolean(awardQuoteTarget)}
        onClose={() => setAwardQuoteTarget(null)}
        title={`Award Quote ${awardQuoteTarget?.id ?? ""}`}
        subtitle="Converts this quote into a Sales Order with customer addresses and optional production work order."
        width="sm"
        testId="award-quote-drawer"
        footer={
          <div style={{ display: "flex", gap: 8, justifyContent: "flex-end" }}>
            <button type="button" className="btn" onClick={() => setAwardQuoteTarget(null)}>
              Cancel
            </button>
            <button
              type="submit"
              form="award-quote-form"
              className="btn btn-primary"
              disabled={
                submittingAward ||
                Boolean(
                  awardQuoteTarget &&
                    getQuoteAwardBlockReason(awardQuoteTarget, todayIsoDate()),
                )
              }
            >
              <Award size={13} />
              <span>
                {submittingAward
                  ? "Awarding…"
                  : awardCreateWo
                    ? "Award & Create SO + WO"
                    : "Award & Create Sales Order"}
              </span>
            </button>
          </div>
        }
      >
        <form id="award-quote-form" onSubmit={(e) => void handleAwardQuote(e)} className="form-grid">
          {awardQuoteTarget && awardQuoteTarget.options.length > 0 ? (
            <div className="field" style={{ gridColumn: "1 / -1" }}>
              <label htmlFor="award-qty">Selected Break Quantity</label>
              <select
                id="award-qty"
                className="input mono"
                value={awardSelectedQty}
                onChange={(e) => setAwardSelectedQty(e.target.value)}
              >
                {awardQuoteTarget.options.map((opt) => (
                  <option key={opt.qty} value={opt.qty}>
                    {opt.qty} EA @ {formatMoney(opt.unitPrice)} (Total {formatMoney(opt.totalPrice)})
                  </option>
                ))}
              </select>
            </div>
          ) : (
            <div className="field" style={{ gridColumn: "1 / -1" }}>
              <label htmlFor="award-qty">Order Summary</label>
              <div
                style={{
                  padding: "8px 10px",
                  borderRadius: "var(--radius-sm)",
                  background: "var(--bg-elevated)",
                  border: "1px solid var(--border-hairline)",
                  fontSize: "var(--text-sm)",
                }}
              >
                {awardQuoteTarget?.title} ({awardQuoteTarget?.lines.length ?? 0} line
                {(awardQuoteTarget?.lines.length ?? 0) === 1 ? "" : "s"})
              </div>
              <input
                id="award-qty"
                type="hidden"
                value={awardSelectedQty}
                onChange={(e) => setAwardSelectedQty(e.target.value)}
              />
            </div>
          )}

          <div className="field" style={{ gridColumn: "1 / -1" }}>
            <label htmlFor="award-po">Customer PO Number</label>
            <input
              id="award-po"
              className="input mono"
              value={awardCustomerPo}
              onChange={(e) => setAwardCustomerPo(e.target.value)}
              placeholder="Optional customer PO #"
            />
          </div>

          {canPostDeposit ? (
            <div className="field">
              <label htmlFor="award-deposit">Customer Deposit (%)</label>
              <input
                id="award-deposit"
                type="number"
                min={0}
                max={100}
                className="input mono num"
                value={awardDepositPct}
                onChange={(e) => setAwardDepositPct(e.target.value)}
              />
            </div>
          ) : (
            <div
              className="field"
              style={{ gridColumn: "1 / -1" }}
              data-testid="award-deposit-finance-note"
            >
              <span className="cell-muted" style={{ fontSize: "var(--text-xs)" }}>
                Customer deposits are posted by Finance after order award.
              </span>
            </div>
          )}

          <div className="field" style={{ gridColumn: "1 / -1" }}>
            <label style={{ display: "inline-flex", alignItems: "center", gap: 8 }}>
              <input
                type="checkbox"
                checked={awardCreateWo}
                onChange={(e) => setAwardCreateWo(e.target.checked)}
              />
              <span>Create linked Work Order on award</span>
            </label>
          </div>
        </form>
      </DrawerModal>

      {/* Ship Sales Order Drawer */}
      <DrawerModal
        open={Boolean(shipOrderTarget)}
        onClose={() => {
          setShipOrderTarget(null);
          setShipErrorBanner(null);
        }}
        title={`Ship Sales Order ${shipOrderTarget?.id ?? ""}`}
        subtitle="Posts outbound shipment, reduces on-hand inventory, and records cost of goods sold."
        width="lg"
        testId="ship-sales-order-drawer"
        footer={
          <div style={{ display: "flex", gap: 8, justifyContent: "flex-end" }}>
            <button
              type="button"
              className="btn"
              onClick={() => {
                setShipOrderTarget(null);
                setShipErrorBanner(null);
              }}
            >
              Cancel
            </button>
            <button
              type="submit"
              form="ship-so-form"
              className="btn btn-primary"
              data-testid="ship-so-submit-btn"
              disabled={submittingShip || !caps.can_post_stock}
              title={!caps.can_post_stock ? "Warehouse or shipping permission required to post goods issue" : undefined}
            >
              <Truck size={13} />
              <span>{submittingShip ? "Shipping…" : "Post Shipment"}</span>
            </button>
          </div>
        }
      >
        <form id="ship-so-form" onSubmit={(e) => void handleShipSalesOrder(e)} className="form-grid">
          {shipErrorBanner && (
            <div
              className="blocker-banner blocker-banner--error"
              role="alert"
              style={{ gridColumn: "1 / -1" }}
              data-testid="ship-order-error-banner"
            >
              <div style={{ display: "flex", alignItems: "flex-start", gap: 8 }}>
                <AlertTriangle
                  size={15}
                  style={{ color: "var(--status-red)", marginTop: 2, flexShrink: 0 }}
                />
                <div>
                  <div className="blocker-banner-title">Shipment cannot be posted yet</div>
                  <div className="blocker-banner-detail">{shipErrorBanner}</div>
                </div>
              </div>
            </div>
          )}

          <div className="field">
            <label htmlFor="ship-date">Ship Date</label>
            <input
              id="ship-date"
              type="date"
              className="input mono"
              value={shipDate}
              onChange={(e) => setShipDate(e.target.value)}
            />
          </div>
          <div className="field">
            <label htmlFor="ship-sloc">Default Storage Location</label>
            <input
              id="ship-sloc"
              list="ship-sloc-options"
              className="input mono"
              value={shipSloc}
              onChange={(e) => {
                const nextSloc = e.target.value;
                const prevSloc = shipSloc;
                setShipSloc(nextSloc);
                if (shipOrderTarget) {
                  const uniquePlants = new Set(
                    (shipOrderTarget.lines ?? []).map((l) =>
                      resolveLineFulfillmentPlant(l, shipOrderTarget.plant_id),
                    ),
                  );
                  if (uniquePlants.size <= 1) {
                    setShipLineSlocs((prev) => {
                      const next = { ...prev };
                      for (const l of shipOrderTarget.lines ?? []) {
                        if (!next[l.line_no] || next[l.line_no] === prevSloc) {
                          next[l.line_no] = nextSloc;
                        }
                      }
                      return next;
                    });
                  }
                }
              }}
            />
            <datalist id="ship-sloc-options">
              {plantWarehouseIndex.allWarehouses.map((wh) => (
                <option key={wh} value={wh} />
              ))}
            </datalist>
          </div>
          {shipOrderTarget &&
            (() => {
              const shipLines = shipOrderTarget.lines ?? [];
              const distinctPlants = Array.from(
                new Set(
                  shipLines.map((l) => resolveLineFulfillmentPlant(l, shipOrderTarget.plant_id)),
                ),
              );
              return (
                <div style={{ gridColumn: "1 / -1", display: "flex", flexDirection: "column", gap: 8 }}>
                  {distinctPlants.length > 1 && (
                    <div
                      className="banner banner-info"
                      data-testid="ship-mixed-plant-banner"
                      style={{ fontSize: "12px" }}
                    >
                      Mixed-plant shipment ({distinctPlants.join(", ")}): each line ships from its
                      assigned fulfillment plant warehouse.
                    </div>
                  )}
                  <table className="data-table">
                    <thead>
                      <tr>
                        <th>Line</th>
                        <th>Part</th>
                        <th>Plant</th>
                        <th>Warehouse</th>
                        <th className="align-right">Ordered</th>
                        <th className="align-right">Shipped</th>
                        <th className="align-right">Ship Now</th>
                      </tr>
                    </thead>
                    <tbody>
                      {shipLines.map((l) => {
                        const linePlant = resolveLineFulfillmentPlant(l, shipOrderTarget.plant_id);
                        const plantWarehouses =
                          plantWarehouseIndex.warehousesByPlant.get(linePlant) ?? [];
                        const currentLineSloc =
                          shipLineSlocs[l.line_no] ?? defaultWarehouseForLine(linePlant, l.item_id);
                        const slocOptions = Array.from(
                          new Set([
                            ...plantWarehouses,
                            ...(currentLineSloc ? [currentLineSloc] : []),
                          ]),
                        );
                        return (
                          <tr key={l.line_no} style={{ cursor: "default" }}>
                            <td className="mono">{l.line_no}</td>
                            <td className="mono">{l.item_id}</td>
                            <td className="mono" data-testid={`ship-line-plant-${l.line_no}`}>
                              <span
                                className={
                                  linePlant !== shipOrderTarget.plant_id
                                    ? "badge badge-teal mono"
                                    : "mono"
                                }
                              >
                                {linePlant}
                              </span>
                            </td>
                            <td>
                              {slocOptions.length > 0 ? (
                                <select
                                  className="select mono"
                                  data-testid={`ship-line-sloc-${l.line_no}`}
                                  aria-label={`Warehouse for line ${l.line_no} (${linePlant})`}
                                  style={{ minWidth: 112 }}
                                  value={currentLineSloc}
                                  onChange={(e) =>
                                    setShipLineSlocs((prev) => ({
                                      ...prev,
                                      [l.line_no]: e.target.value,
                                    }))
                                  }
                                >
                                  {slocOptions.map((wh) => (
                                    <option key={wh} value={wh}>
                                      {wh}
                                    </option>
                                  ))}
                                </select>
                              ) : (
                                <input
                                  className="input mono"
                                  data-testid={`ship-line-sloc-${l.line_no}`}
                                  aria-label={`Warehouse for line ${l.line_no} (${linePlant})`}
                                  style={{ width: 112 }}
                                  value={currentLineSloc}
                                  onChange={(e) =>
                                    setShipLineSlocs((prev) => ({
                                      ...prev,
                                      [l.line_no]: e.target.value,
                                    }))
                                  }
                                />
                              )}
                            </td>
                            <td className="align-right mono num">{l.qty_ordered}</td>
                            <td className="align-right mono num">{l.qty_shipped ?? "0"}</td>
                            <td className="align-right">
                              <input
                                type="number"
                                min={0}
                                step="any"
                                className="input mono num"
                                style={{ width: 88 }}
                                value={shipLineQtys[l.line_no] ?? "0"}
                                onChange={(e) =>
                                  setShipLineQtys((prev) => ({
                                    ...prev,
                                    [l.line_no]: e.target.value,
                                  }))
                                }
                              />
                            </td>
                          </tr>
                        );
                      })}
                    </tbody>
                  </table>
                </div>
              );
            })()}
        </form>
      </DrawerModal>

      {/* Multi-plant availability and rescue transfer modal */}
      <SalesAtpModal
        open={atpModalOpen}
        onClose={() => setAtpModalOpen(false)}
        tenant={activeTenant}
        company={activeCompany}
        isLiveServerConnected={isLiveServerConnected}
        initial={atpInitial}
        items={liveItems}
        plants={livePlants}
        onOpenApprovals={(proposalId) => {
          if (proposalId) setFocusedProposalId(proposalId);
          navigate("ops.review");
        }}
        onToast={pushToast}
        onError={reportApiError}
      />

      {/* Sales price lists and margin floors drawer */}
      <SalesPriceListsDrawer
        open={priceListsOpen}
        onClose={() => setPriceListsOpen(false)}
        tenant={activeTenant}
        company={activeCompany}
        isLiveServerConnected={isLiveServerConnected}
        customers={liveCustomers}
        items={liveItems}
        onToast={pushToast}
        onError={reportApiError}
      />

      {/* Custom Configurable Product Family Drawer */}
      <SalesCustomFamilyDrawer
        open={customFamilyOpen}
        onClose={() => setCustomFamilyOpen(false)}
        tenant={activeTenant}
        company={activeCompany}
        isLiveServerConnected={isLiveServerConnected}
        showHanaTabs={profileConfig.showHanaTabs}
        plants={livePlants}
        onSavedFamily={(familyCode) => {
          setSelectedFamilyId(familyCode);
          setSubtab("configurator");
        }}
        onToast={pushToast}
        onError={reportApiError}
      />

      {/* Request Engineering ECO / ETO Exception Drawer */}
      <DrawerModal
        open={Boolean(ecoRequestTarget)}
        onClose={() => setEcoRequestTarget(null)}
        title={
          ecoRequestTarget?.orderId
            ? `Request Engineering ECO — ${ecoRequestTarget.orderId}`
            : "Request ETO / Engineering Exception"
        }
        subtitle="Creates a fast-track Engineering Change Order linked to this customer request."
        width="sm"
        testId="sales-request-eco-drawer"
        footer={
          <div style={{ display: "flex", gap: 8, justifyContent: "flex-end" }}>
            <button type="button" className="btn" onClick={() => setEcoRequestTarget(null)}>
              Cancel
            </button>
            <button
              type="submit"
              form="sales-request-eco-form"
              className="btn btn-primary"
              data-testid="sales-request-eco-submit-btn"
              disabled={submittingEco || !canRequestEtoException || !ecoPartId.trim() || !ecoTitle.trim()}
            >
              <Wrench size={13} />
              <span>{submittingEco ? "Creating ECO…" : "Submit Engineering ECO"}</span>
            </button>
          </div>
        }
      >
        <form
          id="sales-request-eco-form"
          onSubmit={(e) => void handleSubmitEcoRequest(e)}
          style={{ display: "flex", flexDirection: "column", gap: 12 }}
        >
          <div className="field">
            <label htmlFor="so-eco-part">Affected Part / Configured SKU</label>
            <input
              id="so-eco-part"
              data-testid="sales-eco-part-input"
              className="input mono"
              value={ecoPartId}
              onChange={(e) => setEcoPartId(e.target.value)}
              required
            />
          </div>
          <div style={{ display: "grid", gridTemplateColumns: "1fr 1fr", gap: 8 }}>
            <div className="field">
              <label htmlFor="so-eco-from">From Revision</label>
              <input
                id="so-eco-from"
                className="input mono"
                value={ecoFromRev}
                onChange={(e) => setEcoFromRev(e.target.value)}
              />
            </div>
            <div className="field">
              <label htmlFor="so-eco-to">To Revision</label>
              <input
                id="so-eco-to"
                className="input mono"
                value={ecoToRev}
                onChange={(e) => setEcoToRev(e.target.value)}
              />
            </div>
          </div>
          <div className="field">
            <label htmlFor="so-eco-title">Change Request Title</label>
            <input
              id="so-eco-title"
              data-testid="sales-eco-title-input"
              className="input"
              value={ecoTitle}
              onChange={(e) => setEcoTitle(e.target.value)}
              required
            />
          </div>
          <div className="field">
            <label htmlFor="so-eco-reason">Engineering Justification &amp; Findings</label>
            <textarea
              id="so-eco-reason"
              data-testid="sales-eco-reason-input"
              className="textarea"
              rows={4}
              value={ecoReason}
              onChange={(e) => setEcoReason(e.target.value)}
            />
          </div>
          {ecoRequestTarget?.beforeFileId && (
            <div className="mono" style={{ fontSize: "var(--text-xs)", color: "var(--text-secondary)" }}>
              Attached 3D Geometry File: <strong>{ecoRequestTarget.beforeFileId}</strong>
            </div>
          )}
        </form>
      </DrawerModal>

      {/* Sales Order Line Rescue & In-Place Reconfigure Modal */}
      <DrawerModal
        open={Boolean(rescueModal)}
        onClose={() => setRescueModal(null)}
        variant="modal"
        width="md"
        testId="so-line-rescue-modal"
        title={
          rescueModal
            ? rescueModal.mode === "split"
              ? `Split Line ${rescueModal.line.line_no} — ${rescueModal.order.id}`
              : rescueModal.mode === "swap"
                ? `Swap SKU on Line ${rescueModal.line.line_no} — ${rescueModal.order.id}`
                : rescueModal.mode === "plant"
                  ? `Change Plant on Line ${rescueModal.line.line_no} — ${rescueModal.order.id}`
                  : `Reconfigure Variant on Line ${rescueModal.line.line_no} — ${rescueModal.order.id}`
            : "Order Rescue"
        }
        subtitle={
          rescueModal
            ? `${rescueModal.line.item_id} · ${rescueModal.line.description}`
            : undefined
        }
        footer={
          <div style={{ display: "flex", justifyContent: "flex-end", gap: 8 }}>
            <button type="button" className="btn" onClick={() => setRescueModal(null)}>
              Cancel
            </button>
            <button
              type="submit"
              form="so-line-rescue-form"
              className="btn btn-primary"
              data-testid="so-line-rescue-submit-btn"
              disabled={submittingRescue}
            >
              <Check size={13} />
              <span>
                {submittingRescue
                  ? "Applying…"
                  : rescueModal?.mode === "split"
                    ? "Split Line"
                    : rescueModal?.mode === "swap"
                      ? "Swap SKU"
                      : rescueModal?.mode === "plant"
                        ? "Update Plant"
                        : "Apply Reconfiguration"}
              </span>
            </button>
          </div>
        }
      >
        {rescueModal && (
          <form
            id="so-line-rescue-form"
            onSubmit={(e) => void handleSubmitOrderRescue(e)}
            style={{ display: "flex", flexDirection: "column", gap: 12 }}
          >
            {rescueModal.mode === "split" && (() => {
              const splitOrdered = Math.max(1, parseDecimal(rescueModal.line.qty_ordered));
              const splitShipped = Math.max(0, parseDecimal(rescueModal.line.qty_shipped ?? "0"));
              const splitOpenQty = Math.max(0, splitOrdered - splitShipped);
              const splitPlant = resolveLineFulfillmentPlant(
                rescueModal.line,
                rescueModal.order.plant_id,
              );
              const splitDiagAvail =
                activeDiagnostics?.order?.id === rescueModal.order.id
                  ? activeDiagnostics.line_availability?.find(
                      (a) => a.line_no === rescueModal.line.line_no,
                    )
                  : undefined;
              const splitAvailQty = splitDiagAvail
                ? parseDecimal(splitDiagAvail.available)
                : (unrestrictedAvailByPlantPart.get(`${splitPlant}::${rescueModal.line.item_id}`) ??
                  unrestrictedAvailByPlantPart.get(`*::${rescueModal.line.item_id}`) ??
                  0);
              const splitUnit = (rescueModal.line.unit || "ea").toLowerCase();
              const shipNowNum = Math.max(0, parseDecimal(rescueShipNowQty));
              const backorderRem = Math.max(0, splitOrdered - shipNowNum);
              return (
                <>
                  <div className="form-grid">
                    <div className="field">
                      <label htmlFor="rescue-ship-now">Ship-Now Quantity</label>
                      <input
                        id="rescue-ship-now"
                        data-testid="rescue-ship-now-input"
                        type="number"
                        min={splitShipped > 0 ? splitShipped : 1}
                        step="any"
                        className="input mono num"
                        value={rescueShipNowQty}
                        onChange={(e) => setRescueShipNowQty(e.target.value)}
                        required
                      />
                      <span className="cell-muted" style={{ fontSize: "var(--text-xs)" }}>
                        {splitShipped > 0
                          ? `${splitShipped} ${splitUnit} already shipped of ${splitOrdered} ${splitUnit} ordered (${backorderRem} ${splitUnit} moved to new line)`
                          : splitAvailQty > 0
                            ? `${splitAvailQty} ${splitUnit} available now of ${splitOpenQty} ${splitUnit} open (${backorderRem} ${splitUnit} backordered)`
                            : `${splitOpenQty} ${splitUnit} open (${backorderRem} ${splitUnit} backordered)`}
                      </span>
                    </div>
                    <div className="field">
                      <label htmlFor="rescue-bo-date">Backorder Requested Date</label>
                      <input
                        id="rescue-bo-date"
                        data-testid="rescue-bo-date-input"
                        type="date"
                        className="input mono"
                        value={rescueBackorderDate}
                        onChange={(e) => setRescueBackorderDate(e.target.value)}
                      />
                    </div>
                  </div>
                  <div style={{ display: "flex", flexDirection: "column", gap: 4 }}>
                    <label style={{ display: "inline-flex", alignItems: "center", gap: 8, fontSize: "var(--text-sm)" }}>
                      <input
                        type="checkbox"
                        data-testid="rescue-split-new-order"
                        checked={rescueSplitNewOrder}
                        onChange={(e) => setRescueSplitNewOrder(e.target.checked)}
                      />
                      <span>Create child backorder sales order ({rescueModal.order.id}-BO1)</span>
                    </label>
                    <p
                      className="cell-muted"
                      style={{ margin: 0, fontSize: "var(--text-xs)", lineHeight: 1.45 }}
                    >
                      {rescueSplitNewOrder
                        ? `Moves the ${backorderRem} ${splitUnit} remainder onto child order ${rescueModal.order.id}-BO1, which inherits any order delivery, billing, or credit holds.`
                        : `Keeps both lines on ${rescueModal.order.id} so the ship-now line can ship immediately while the ${backorderRem} ${splitUnit} remainder stays open. Check above to spin off ${rescueModal.order.id}-BO1 instead (inherits any order delivery or billing holds).`}
                    </p>
                  </div>
                </>
              );
            })()}

            {rescueModal.mode === "swap" && (
              <>
                <div className="field">
                  <label htmlFor="rescue-swap-item">Substitute Item / SKU</label>
                  <select
                    id="rescue-swap-item"
                    data-testid="rescue-swap-item-select"
                    className="select"
                    value={rescueSwapItemId}
                    onChange={(e) => {
                      const nextId = e.target.value;
                      setRescueSwapItemId(nextId);
                      const found = liveItems.find((it) => it.id === nextId);
                      if (found) {
                        setRescueSwapDesc(found.data.name || "");
                        const sellPrice = parseDecimal(found.data.default_sell_price);
                        if (sellPrice > 0) {
                          setRescueSwapPrice(sellPrice.toFixed(2));
                        } else {
                          setRescueSwapPrice("");
                        }
                      }
                    }}
                  >
                    <option value="">Select substitute item…</option>
                    {liveItems
                      .filter((it) => it.id !== rescueModal.line.item_id)
                      .map((it) => (
                        <option key={it.id} value={it.id}>
                          {it.data.sku || it.id} — {it.data.name}
                        </option>
                      ))}
                  </select>
                </div>
                <div className="form-grid">
                  <div className="field">
                    <label htmlFor="rescue-swap-price">Unit Price (optional)</label>
                    <input
                      id="rescue-swap-price"
                      type="number"
                      step="0.01"
                      min={0}
                      className="input mono num"
                      value={rescueSwapPrice}
                      onChange={(e) => setRescueSwapPrice(e.target.value)}
                    />
                  </div>
                  <div className="field">
                    <label htmlFor="rescue-swap-desc">Description Override (optional)</label>
                    <input
                      id="rescue-swap-desc"
                      className="input"
                      value={rescueSwapDesc}
                      onChange={(e) => setRescueSwapDesc(e.target.value)}
                    />
                  </div>
                </div>
              </>
            )}

            {rescueModal.mode === "plant" && (
              <div className="field">
                <label htmlFor="rescue-plant">Fulfillment Plant</label>
                <select
                  id="rescue-plant"
                  data-testid="rescue-plant-select"
                  className="select"
                  value={rescuePlantId}
                  onChange={(e) => setRescuePlantId(e.target.value)}
                >
                  {livePlants.map((p) => {
                    const pid = p.data.plant_id || p.id;
                    return (
                      <option key={pid} value={pid}>
                        {p.data.name ? `${p.data.name} (${pid})` : pid}
                      </option>
                    );
                  })}
                  {rescuePlantId && !livePlants.some((p) => (p.data.plant_id || p.id) === rescuePlantId) && (
                    <option value={rescuePlantId}>{rescuePlantId}</option>
                  )}
                </select>
              </div>
            )}

            {rescueModal.mode === "reconfigure" && (() => {
              const targetFamily = configuratorFamilies.find(
                (f) => f.family_id.toUpperCase() === rescueFamilyId.toUpperCase(),
              );
              const parsedChars = targetFamily
                ? (targetFamily.characteristics ?? []).map(parseCharacteristicDef)
                : [];
              return (
                <>
                  <div className="form-grid">
                    <div className="field">
                      <label htmlFor="rescue-family">Product Family</label>
                      <select
                        id="rescue-family"
                        data-testid="rescue-reconfig-family-select"
                        className="select"
                        value={rescueFamilyId}
                        onChange={(e) => {
                          const nextFam = e.target.value;
                          setRescueFamilyId(nextFam);
                          const famObj = configuratorFamilies.find((f) => f.family_id === nextFam);
                          if (famObj) setRescueSelections(buildInitialSelections(famObj));
                        }}
                      >
                        <option value="">Select family…</option>
                        {configuratorFamilies.map((f) => (
                          <option key={f.family_id} value={f.family_id}>
                            {f.family_id} — {f.name}
                          </option>
                        ))}
                      </select>
                    </div>
                    <div className="field">
                      <label htmlFor="rescue-reconfig-qty">Quantity</label>
                      <input
                        id="rescue-reconfig-qty"
                        type="number"
                        min={1}
                        className="input mono num"
                        value={rescueReconfigQty}
                        onChange={(e) => setRescueReconfigQty(e.target.value)}
                      />
                    </div>
                  </div>

                  {configuratorFamiliesQuery.isLoading ? (
                    <div className="cell-muted" style={{ fontSize: "var(--text-xs)" }}>
                      Loading configurable options…
                    </div>
                  ) : parsedChars.length > 0 ? (
                    <div className="form-grid">
                      {parsedChars.map((ch) => {
                        const val = rescueSelections[ch.name] ?? ch.defaultValue;
                        return (
                          <div className="field" key={ch.name}>
                            <label htmlFor={`rcfg-${ch.name}`}>
                              {ch.label}
                              {ch.unit ? ` (${ch.unit})` : ""}
                            </label>
                            {ch.kind === "enum" ? (
                              <select
                                id={`rcfg-${ch.name}`}
                                data-testid={`rcfg-opt-${ch.name}`}
                                className="select"
                                value={String(val)}
                                onChange={(e) =>
                                  setRescueSelections((prev) => ({ ...prev, [ch.name]: e.target.value }))
                                }
                              >
                                {ch.enumOptions.map((opt) => (
                                  <option key={opt} value={opt}>
                                    {opt}
                                  </option>
                                ))}
                              </select>
                            ) : ch.kind === "bool" ? (
                              <label style={{ display: "inline-flex", alignItems: "center", gap: 6, paddingTop: 6 }}>
                                <input
                                  id={`rcfg-${ch.name}`}
                                  type="checkbox"
                                  checked={Boolean(val)}
                                  onChange={(e) =>
                                    setRescueSelections((prev) => ({ ...prev, [ch.name]: e.target.checked }))
                                  }
                                />
                                <span>{Boolean(val) ? "Included" : "Not included"}</span>
                              </label>
                            ) : (
                              <input
                                id={`rcfg-${ch.name}`}
                                type="number"
                                min={ch.min}
                                max={ch.max}
                                step={ch.step ?? 1}
                                className="input mono num"
                                value={String(val)}
                                onChange={(e) =>
                                  setRescueSelections((prev) => ({
                                    ...prev,
                                    [ch.name]:
                                      ch.kind === "int_range"
                                        ? Number.parseInt(e.target.value, 10) || ch.min || 0
                                        : Number.parseFloat(e.target.value) || ch.min || 0,
                                  }))
                                }
                              />
                            )}
                          </div>
                        );
                      })}
                    </div>
                  ) : (
                    <div className="cell-muted" style={{ fontSize: "var(--text-xs)" }}>
                      Select a product family above to edit variant selections in place.
                    </div>
                  )}
                </>
              );
            })()}

            <div className="field">
              <label htmlFor="rescue-reason">Reason / Audit Note</label>
              <input
                id="rescue-reason"
                className="input"
                value={rescueReason}
                onChange={(e) => setRescueReason(e.target.value)}
                placeholder="Document customer approval or stock rescue reason"
              />
            </div>
          </form>
        )}
      </DrawerModal>

      {/* Quote Revision Editor Modal */}
      <DrawerModal
        open={Boolean(reviseQuoteTarget)}
        onClose={() => setReviseQuoteTarget(null)}
        variant="modal"
        width="lg"
        testId="quote-revise-modal"
        title={`Create Quote Revision — ${reviseQuoteTarget?.id ?? ""}`}
        subtitle="Edit pricing, quantities, lines, or validity. The prior revision is marked Superseded automatically."
        footer={
          <div style={{ display: "flex", justifyContent: "flex-end", gap: 8 }}>
            <button type="button" className="btn" onClick={() => setReviseQuoteTarget(null)}>
              Cancel
            </button>
            <button
              type="submit"
              form="quote-revise-form"
              className="btn btn-primary"
              data-testid="quote-revise-submit-btn"
              disabled={submittingRevision}
            >
              <GitBranch size={13} />
              <span>{submittingRevision ? "Creating Revision…" : "Save New Revision"}</span>
            </button>
          </div>
        }
      >
        <form
          id="quote-revise-form"
          onSubmit={(e) => void handleSubmitQuoteRevision(e)}
          style={{ display: "flex", flexDirection: "column", gap: 12 }}
        >
          <div className="form-grid">
            <div className="field">
              <label htmlFor="rev-title">Quote Title</label>
              <input
                id="rev-title"
                className="input"
                value={revTitle}
                onChange={(e) => setRevTitle(e.target.value)}
                required
              />
            </div>
            <div className="field">
              <label htmlFor="rev-valid-until">Valid Until</label>
              <input
                id="rev-valid-until"
                type="date"
                className="input mono"
                value={revValidUntil}
                onChange={(e) => setRevValidUntil(e.target.value)}
              />
            </div>
            <div className="field">
              <label htmlFor="rev-reason">Revision Reason</label>
              <input
                id="rev-reason"
                data-testid="quote-revise-reason-input"
                className="input"
                value={revReason}
                onChange={(e) => setRevReason(e.target.value)}
                placeholder="e.g. Updated volume pricing per buyer request"
              />
            </div>
            <div className="field">
              <label htmlFor="rev-notes">Customer Scope Notes</label>
              <input
                id="rev-notes"
                className="input"
                value={revNotes}
                onChange={(e) => setRevNotes(e.target.value)}
                placeholder="Optional notes"
              />
            </div>
          </div>

          <div className="card">
            <div className="card-header">
              <span className="card-title" style={{ fontSize: "var(--text-sm)" }}>
                Revision Line Items ({revLines.length})
              </span>
              <button
                type="button"
                className="btn"
                style={{ fontSize: "var(--text-xs)", padding: "2px 8px" }}
                onClick={() =>
                  setRevLines((prev) => [
                    ...prev,
                    {
                      key: `rev-${Date.now()}-${prev.length}`,
                      line_no: (prev.length + 1) * 10,
                      item_id: "",
                      description: "",
                      qty: "1",
                      unit: "ea",
                      unit_price: "0.00",
                    },
                  ])
                }
              >
                <Plus size={11} />
                <span>Add Line</span>
              </button>
            </div>
            <div className="table-wrap">
              <table className="data-table">
                <thead>
                  <tr>
                    <th style={{ width: 140 }}>Part / SKU</th>
                    <th>Description</th>
                    <th className="align-right" style={{ width: 78 }}>Qty</th>
                    <th style={{ width: 68 }}>Unit</th>
                    <th className="align-right" style={{ width: 106 }}>Unit Price</th>
                    <th style={{ width: 36 }} aria-label="Remove line" />
                  </tr>
                </thead>
                <tbody>
                  {revLines.map((line, idx) => (
                    <tr key={line.key} style={{ cursor: "default" }}>
                      <td>
                        <input
                          className="input mono"
                          value={line.item_id}
                          onChange={(e) =>
                            setRevLines((prev) =>
                              prev.map((r) => (r.key === line.key ? { ...r, item_id: e.target.value } : r)),
                            )
                          }
                          placeholder="SKU"
                        />
                      </td>
                      <td>
                        <input
                          className="input"
                          value={line.description}
                          onChange={(e) =>
                            setRevLines((prev) =>
                              prev.map((r) =>
                                r.key === line.key ? { ...r, description: e.target.value } : r,
                              ),
                            )
                          }
                          placeholder="Description"
                          required
                        />
                      </td>
                      <td>
                        <input
                          type="number"
                          min={0.01}
                          step="any"
                          className="input mono num"
                          data-testid={`quote-rev-qty-${idx}`}
                          value={line.qty}
                          onChange={(e) =>
                            setRevLines((prev) =>
                              prev.map((r) => (r.key === line.key ? { ...r, qty: e.target.value } : r)),
                            )
                          }
                        />
                      </td>
                      <td>
                        <input
                          className="input mono"
                          value={line.unit}
                          onChange={(e) =>
                            setRevLines((prev) =>
                              prev.map((r) => (r.key === line.key ? { ...r, unit: e.target.value } : r)),
                            )
                          }
                        />
                      </td>
                      <td>
                        <input
                          type="number"
                          min={0}
                          step="0.01"
                          className="input mono num"
                          data-testid={`quote-rev-price-${idx}`}
                          value={line.unit_price}
                          onChange={(e) =>
                            setRevLines((prev) =>
                              prev.map((r) =>
                                r.key === line.key ? { ...r, unit_price: e.target.value } : r,
                              ),
                            )
                          }
                        />
                      </td>
                      <td className="r">
                        <button
                          type="button"
                          className="btn btn-icon btn-ghost"
                          disabled={revLines.length <= 1}
                          onClick={() =>
                            setRevLines((prev) =>
                              prev.length > 1 ? prev.filter((r) => r.key !== line.key) : prev,
                            )
                          }
                          aria-label={`Remove revision line ${idx + 1}`}
                        >
                          <Trash2 size={12} />
                        </button>
                      </td>
                    </tr>
                  ))}
                </tbody>
              </table>
            </div>
          </div>
        </form>
      </DrawerModal>

      {/* Quote Revision History Modal */}
      <DrawerModal
        open={Boolean(quoteRevisionsModalId)}
        onClose={() => setQuoteRevisionsModalId(null)}
        variant="modal"
        width="lg"
        testId="quote-revisions-modal"
        title={`Quote Revision History — ${quoteRevisionsQuery.data?.base_quote_id ?? quoteRevisionsModalId ?? ""}`}
        subtitle="Chronological revision lineage and lifecycle transitions."
      >
        {quoteRevisionsQuery.isLoading ? (
          <div className="cell-muted" style={{ fontSize: "var(--text-sm)" }}>
            Loading revision history…
          </div>
        ) : (quoteRevisionsQuery.data?.revisions ?? []).length === 0 ? (
          <div className="cell-muted" style={{ fontSize: "var(--text-sm)" }}>
            No revision history recorded for this quote yet.
          </div>
        ) : (
          <div className="table-wrap">
            <table className="data-table">
              <thead>
                <tr>
                  <th>Quote #</th>
                  <th>Rev</th>
                  <th>Date</th>
                  <th>Valid Until</th>
                  <th className="align-right">Total</th>
                  <th>Status</th>
                  <th>Superseded By</th>
                </tr>
              </thead>
              <tbody>
                {(quoteRevisionsQuery.data?.revisions ?? []).map((rev) => {
                  const revStatusLower = String(rev.lifecycle_status ?? "").trim().toLowerCase();
                  const revExpired =
                    revStatusLower === "expired" ||
                    (revStatusLower !== "converted" &&
                      revStatusLower !== "superseded" &&
                      revStatusLower !== "declined" &&
                      isIsoDateStrictlyBefore(rev.valid_until, todayIsoDate()));
                  const revDisplayStatus = revExpired
                    ? "Expired"
                    : formatQuoteStatusDisplay(rev.lifecycle_status);
                  const revSignalTone =
                    revStatusLower === "converted"
                      ? "ok"
                      : revExpired
                        ? "warn"
                        : revStatusLower === "accepted" || revStatusLower === "approved"
                          ? "ok"
                          : revStatusLower === "declined"
                            ? "err"
                            : "neutral";
                  return (
                    <tr key={rev.quote_id} style={{ cursor: "default" }}>
                      <td className="mono" style={{ fontWeight: 700 }}>{rev.quote_id}</td>
                      <td className="mono">R{rev.revision_number}</td>
                      <td className="mono date-cell">{rev.quote_date}</td>
                      <td className="mono date-cell">{rev.valid_until || "—"}</td>
                      <td className="r num money">{formatMoney(rev.grand_total)}</td>
                      <td>
                        <span className={`status-signal ${revSignalTone}`}>
                          <span className="dot" />
                          <span>{revDisplayStatus}</span>
                        </span>
                      </td>
                      <td className="mono cell-muted">{rev.superseded_by_quote_id || "—"}</td>
                    </tr>
                  );
                })}
              </tbody>
            </table>
          </div>
        )}
      </DrawerModal>
    </>
  );
}
