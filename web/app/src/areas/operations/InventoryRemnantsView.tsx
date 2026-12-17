import { PriceTags } from "./PriceTags";
import { StockCountActions, StockInWorkspace } from "./StockCountActions";
import { priceUnit, unitOptions } from "../../lib/stockUnits";
import { sampleCompanies } from "../../lib/studios";
import { inBrowserSample, personalStockCompany } from "../../lib/browserSample";
import { keepYourStock, yourStockLink } from "../../lib/yourStock";
import { useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import type { ColumnDef } from "@tanstack/react-table";
import {
  AlertTriangle,
  ArrowRightLeft,
  Boxes,
  ClipboardCheck,
  GitBranch,
  History,
  Layers,
  PackageCheck,
  PackagePlus,
  Pencil,
  Plus,
  ReceiptText,
  RefreshCw,
  RotateCcw,
  ScanLine,
  Scissors,
  Search,
  ShoppingCart,
  Trash2,
  Truck,
  Upload,
  UserCheck,
  Wrench,
  XCircle,
} from "lucide-react";
import { DataTable } from "../../components/DataTable";
import { nonStock } from "./SalesQuoteModel";
import { activeShelfHold, initialSampleParts, recordSampleMovement } from "./InventorySample";
import { ShelfTransfer } from "./ShelfTransfer";
import { ReceivingAddress } from "./ReceivingAddress";
import { InventoryCount, type CountItem } from "./InventoryCount";
import { OpeningStock } from "./OpeningStock";
import { formatQty, shelfBalance, shelfLocations, stockLabel } from "./shelfAvailability";
import { extractLiveStock, normalizeBucket, shelfQueries } from "./shelfData";
import { formatItemCategoryLabel, shelfMatch } from "./shelfSearch";
import { ChooseReplacement } from "./ChooseReplacement";
import type { AvailableCredit } from "./CounterCreditPicker";
import { canTakePayment, counterKey, pendingSale } from "./counterCheckout";
import { CounterSaleDrawer, counterShelves, type CounterItem } from "./CounterSale";
import { useTransferRequest } from "./useTransferRequest";
import { DrawerModal } from "../../components/DrawerModal";
import { RowActionMenu, type RowActionItem } from "../../components/RowActionMenu";
import { bomcadApi, BomcadApiError } from "../../api/client";
import { useQueryErrorToast } from "../../api/useQueryErrorToast";
import {
  DEMO_ENGINEERING_PARTS,
  DEMO_REMNANTS,
  DEMO_STOCK_POSITIONS,
  type DemoBarRemnant,
  type DemoStockPosition,
} from "../../data/demoWorkspace";
import {
  BKQ_SPECIAL_STOCK_ROWS,
  isHanaSandboxTenant,
  type HanaSpecialStockRow,
} from "../../data/hanaSandboxData";
import { fileToBase64, formatMoney, formatShortDate, parseDecimal, todayIsoDate, triggerBlobDownload, countOf } from "../../lib/format";
import { formatEnumLabel, formatStatusLabel } from "../../lib/enumLabels";
import { hasNativeBarcodeScanner, scanBarcodeNative } from "../../lib/nativeBridge";
import { consumeNavHint, emitNavHints, useNavHintListener } from "../../lib/navHints";
import { getProfileConfig } from "../../lib/profiles";
import { useAppState, useCapabilities } from "../../state/AppStateContext";
import { MrpItemMasterModal } from "./MrpItemMasterModal";
import {
  PoExpediteDrawer,
  poDelivery,
  formatVendorAckMeta,
} from "./PoExpediteDrawer";
import {
  PoNewRequisitionModal,
  type ExtendedRequisitionRecord,
} from "./PoNewRequisitionModal";
import type {
  CompanyRecord,
  ItemRecord,
  PlantRecord,
  PoLineRecord,
  PurchaseOrderRecord,
  StatusTone,
  StockMovementDto,
  VendorRecord,
  WorkOrderRecord,
} from "../../types/domain";

type InvSubtab =
  | "shelf"
  | "purchasing"
  | "buyer-queue"
  | "remnants"
  | "movements"
  | "reconcile"
  | "hana-mmbe";

/** Parts & Inventory and Purchasing are two destinations drawn from one stock and supply model. */
export type InventorySection = "stock" | "purchasing";

const SECTION_TABS: Record<InventorySection, readonly InvSubtab[]> = {
  stock: ["shelf", "remnants", "movements", "reconcile", "hana-mmbe"],
  purchasing: ["purchasing", "buyer-queue"],
};
type ShelfQuickFilter = "all" | "low_or_out" | "on_order";
type PoItemCategory = "stock" | "non_stock" | "service";

interface OneTimeVendorRequestDto {
  id: string;
  company?: string;
  vendor_name: string;
  contact_name?: string | null;
  email?: string | null;
  phone?: string | null;
  tax_id?: string | null;
  payment_terms_days?: number;
  justification?: string | null;
  notes?: string | null;
  linked_pr_id?: string | null;
  status: string;
  requested_by?: string;
  requested_at?: string;
  approved_by?: string | null;
  approved_at?: string | null;
  approved_vendor_id?: string | null;
  rejected_by?: string | null;
  rejected_at?: string | null;
  rejection_reason?: string | null;
}

interface BuyerQueuePrDto {
  id: string;
  pr_id: string;
  plant_id: string;
  item_id: string;
  description?: string | null;
  qty: string;
  unit: string;
  needed_date: string;
  status: string;
  item_category: string;
  preferred_vendor_id?: string | null;
  preferred_vendor_name?: string | null;
  is_non_stock: boolean;
  expense_account?: string | null;
  cost_center?: string | null;
  work_order_id?: string | null;
  urgency?: string;
  justification?: string | null;
  estimated_unit_cost?: string;
  estimated_total?: string;
  pending_one_time_vendor_request_id?: string | null;
  ready_to_convert: boolean;
  requisition?: ExtendedRequisitionRecord;
}

interface BuyerQueueDraftPoDto {
  id: string;
  po_id: string;
  plant_id: string;
  vendor_id: string;
  vendor_name?: string | null;
  order_date: string;
  expected_date?: string | null;
  currency: string;
  status: string;
  line_count: number;
  total_value: string;
  is_non_stock: boolean;
  linked_pr_ids: string[];
  linked_work_order_ids: string[];
  purchase_order?: PurchaseOrderRecord;
}

interface NonStockTraceDto {
  pr_id: string;
  requisition?: ExtendedRequisitionRecord | null;
  non_stock_meta?: Record<string, unknown> | null;
  one_time_vendor_request?: OneTimeVendorRequestDto | null;
  vendor?: VendorRecord | null;
  purchase_order?: PurchaseOrderRecord | null;
  receipts?: Array<Record<string, unknown>>;
  journal_entries?: Array<{
    id: string;
    posting_date?: string;
    description?: string;
    lines?: Array<{
      account?: string;
      debit?: string;
      credit?: string;
      memo?: string;
    }>;
  }>;
  work_order?: (WorkOrderRecord & { actual_outside_cost?: string }) | null;
  status_summary?: {
    stage?: string;
    pr_status?: string;
    one_time_vendor_status?: string | null;
    vendor_id?: string | null;
    po_id?: string | null;
    po_status?: string | null;
    qty_ordered?: string;
    qty_received?: string;
    receipt_count?: number;
    journal_entry_count?: number;
    total_gl_posted?: string;
    gl_balanced?: boolean;
    work_order_id?: string | null;
    work_order_actual_outside_cost?: string | null;
    complete?: boolean;
  };
}

interface MultiPlantByPlantDto {
  customer_orders?: { order_id: string; customer: string; requested_date?: string | null; quantity: string }[];
  plant_id: string;
  plant_name: string;
  unrestricted: string;
  quarantined: string;
  reserved: string;
  in_transit_in: string;
  in_transit_out: string;
  open_po_qty: string;
  open_wo_qty?: string;
  open_demand_qty: string;
  available: string;
  transferable_qty: string;
  transfer_out_qty?: string;
  safety_stock: string;
  net_atp: string;
}

interface MultiPlantTransferRecDto {
  from_plant_id: string;
  to_plant_id: string;
  transferable_qty: string;
  shortage_qty: string;
  suggested_transfer_qty: string;
  earliest_arrival?: string;
}

export interface MultiPlantPartDto {
  part_id: string;
  name: string;
  total_unrestricted: string;
  total_quarantined: string;
  total_in_transit: string;
  by_plant: MultiPlantByPlantDto[];
  transfer_recommendations: MultiPlantTransferRecDto[];
}

interface MultiPlantActiveTransferDto {
  sto_id: string;
  transfer_id: string;
  from_plant_id: string;
  to_plant_id: string;
  supplying_plant?: string;
  receiving_plant?: string;
  part_id: string;
  qty_ordered: string;
  qty_in_transit: string;
  qty_received: string;
  open_qty: string;
  due_date?: string | null;
  status: string;
  priority: string;
  from_storage_location?: string | null;
  dest_storage_location?: string | null;
  notes?: string | null;
}

function unshipped(transfer: MultiPlantActiveTransferDto): number {
  return Math.max(0, parseDecimal(transfer.open_qty) - parseDecimal(transfer.qty_in_transit));
}

type StockBucketCode =
  | "Unrestricted"
  | "QualityInspection"
  | "Blocked"
  | "Quarantine"
  | "ProjectQStock"
  | "SalesOrderEStock"
  | "AtSubcontractor"
  | "InTransit"
  | "VendorConsignmentKStock"
  | "CustomerReturns"
  | "Unknown";

export interface StockPositionRow {
  id: string;
  partId: string;
  plant: string;
  storageLocation: string;
  bucket: StockBucketCode;
  bucketQualifier?: string;
  lotId: string;
  serialNo?: string;
  onHand: string;
  reserved: string;
  available: string;
  unit: string;
  unitCost: string;
  totalValue: string;
}

type RemnantStatusCode = "Available" | "Allocated" | "Consumed" | "ScrappedStub";

interface BarRemnantRow {
  id: string;
  material: string;
  profile: string;
  heatLot: string;
  mtrId: string | null;
  remainingIn: string;
  originalIn: string;
  sawKerfIn: string;
  rackBin: string;
  status: RemnantStatusCode;
}

interface NewPoLineDraft {
  item_category: PoItemCategory;
  item_id: string;
  description: string;
  qty_ordered: string;
  unit: string;
  unit_cost: string;
  expense_account: string;
  cost_center: string;
  work_order_id: string;
  vendor_promise_date: string;
}

interface ShelfEcoWarning {
  label: string;
  destination?: "eng.eco" | "ops.mes";
  ecoId?: string;
  workOrderId?: string;
}

interface ShelfPart {
  partId: string;
  sku: string;
  name: string;
  revision: string;
  category: string;
  itemKind: string;
  isManufactured: boolean;
  unit: string;
  onOrder: number;
  openPoQty: number;
  openWoQty: number;
  inboundStoQty: number;
  reorderPoint: number;
  reorderPlantBreakdown: Array<{ plant: string; qty: number }>;
  unitCost: string;
  positions: StockPositionRow[];
  ecoWarnings: ShelfEcoWarning[];
  openPos: Array<{ poId: string; vendorName: string; openQty: number; expectedDate?: string }>;
  openWorkOrders: Array<{
    workOrderId: string;
    plantId: string;
    openQty: number;
    status: string;
    dueDate?: string;
  }>;
  inboundTransfers: Array<{
    transferId: string;
    fromPlantId: string;
    toPlantId: string;
    openQty: number;
    inTransitQty: number;
    dueDate?: string | null;
    status: string;
  }>;
}

type ShelfPartRow = ShelfPart & ReturnType<typeof shelfBalance> & {
  status: "in_stock" | "low_stock" | "out_of_stock";
};

function resolveItemRevision(item: ItemRecord | undefined | null): string {
  const rec = item as (ItemRecord & { current_revision?: string; revision?: string }) | undefined | null;
  const rev = (rec?.current_revision ?? rec?.revision ?? "").trim();
  return rev || "A";
}


const EXPENSE_ACCOUNT_PRESETS = [
  { code: "6320", label: "6320 Shop Supplies" },
  { code: "6200", label: "6200 Tooling & Consumables" },
  { code: "5200", label: "5200 Outside Processing" },
  { code: "6100", label: "6100 Shop Operations & Utilities" },
  { code: "6500", label: "6500 General & Admin Expense" },
] as const;

const BUCKET_META: Record<StockBucketCode, { plainLabel: string; tone: StatusTone }> = {
  Unrestricted: { plainLabel: "On the shelf", tone: "green" },
  QualityInspection: { plainLabel: "In inspection", tone: "amber" },
  Quarantine: { plainLabel: "In quarantine", tone: "red" },
  Blocked: { plainLabel: "Blocked", tone: "red" },
  ProjectQStock: { plainLabel: "Reserved for a project", tone: "blue" },
  SalesOrderEStock: { plainLabel: "Reserved for a customer order", tone: "teal" },
  AtSubcontractor: { plainLabel: "At a subcontractor", tone: "orange" },
  InTransit: { plainLabel: "In transit", tone: "blue" },
  VendorConsignmentKStock: { plainLabel: "Supplier's consignment", tone: "amber" },
  CustomerReturns: { plainLabel: "Customer return", tone: "red" },
  Unknown: { plainLabel: "Held", tone: "neutral" },
};

const REMNANT_STATUS_META: Record<RemnantStatusCode, { label: string; badgeClass: string; tone: StatusTone }> = {
  Available: { label: "Available", badgeClass: "badge-green", tone: "green" },
  Allocated: { label: "Allocated", badgeClass: "badge-orange", tone: "orange" },
  Consumed: { label: "Consumed", badgeClass: "badge-neutral", tone: "neutral" },
  ScrappedStub: { label: "Scrapped Stub", badgeClass: "badge-red", tone: "red" },
};

const DEMO_PURCHASE_ORDERS: PurchaseOrderRecord[] = [
  {
    id: "PO-4418",
    company: "US01",
    plant_id: "US01-01",
    vendor_id: "VEND-TK-01",
    order_date: "2026-05-04",
    expected_date: "2026-05-21",
    currency: "USD",
    status: "issued",
    lines: [
      {
        line_no: 10,
        item_id: "PRT-CVR-402",
        description: "Bearing Seal Cover Plate (304SS Blank)",
        unit_cost: "52.10",
        unit: "ea",
        qty_ordered: "40",
        qty_received: "0",
        item_category: "stock",
        vendor_promise_date: "2026-05-21",
      },
    ],
  },
];

const DEMO_REQUISITIONS: ExtendedRequisitionRecord[] = [
  {
    id: "PR-2026-309",
    company: "US01",
    plant_id: "US01-01",
    item_id: "PRT-BRG-6004",
    qty: "50",
    unit: "ea",
    needed_date: "2026-05-24",
    preferred_vendor_id: "VEND-TK-01",
    status: "open",
    item_category: "stock",
  },
];

const DEMO_VENDORS: VendorRecord[] = [
  { id: "VEND-TK-01", company: "US01", code: "TK-METAL", name: "OnlineMetals / ThyssenKrupp", currency: "USD" },
  { id: "VEND-ANO-02", company: "US01", code: "MW-ANO", name: "Midwest Anodize & Plating LLC", currency: "USD" },
];

function addDaysIso(isoDate: string, days: number): string {
  const base = isoDate && /^\d{4}-\d{2}-\d{2}$/.test(isoDate) ? new Date(`${isoDate}T00:00:00Z`) : new Date();
  base.setUTCDate(base.getUTCDate() + days);
  return base.toISOString().slice(0, 10);
}

function formatPoStatus(status?: string): { label: string; badgeClass: string; tone: StatusTone } {
  const s = (status ?? "issued").toLowerCase();
  const label = formatStatusLabel(s);
  if (s === "received" || s === "closed") return { label, badgeClass: "badge-green", tone: "green" };
  if (s === "partially_received") return { label, badgeClass: "badge-amber", tone: "amber" };
  if (s === "cancelled" || s === "canceled") return { label, badgeClass: "badge-red", tone: "red" };
  if (s === "draft") return { label, badgeClass: "badge-neutral", tone: "neutral" };
  return { label: s === "issued" ? "Open" : label, badgeClass: "badge-teal", tone: "teal" };
}

function isOpenPoStatus(status?: string): boolean {
  const s = (status ?? "issued").trim().toLowerCase();
  return s !== "received" && s !== "closed" && s !== "cancelled" && s !== "canceled";
}

function sumPoLines(po: PurchaseOrderRecord, basis: "ordered" | "outstanding" = "ordered"): number {
  return (po.lines ?? []).reduce((sum, line) => {
    const ordered = parseDecimal(line.qty_ordered);
    const qty = basis === "ordered" ? ordered : Math.max(0, ordered - parseDecimal(line.qty_received ?? "0"));
    return sum + qty * parseDecimal(line.unit_cost);
  }, 0);
}

const SIGNAL_BY_TONE: Partial<Record<StatusTone, string>> = {
  green: "ok",
  amber: "warn",
  orange: "warn",
  red: "err",
  blue: "run",
  teal: "run",
};

function isOpenWorkOrderStatus(status?: string): boolean {
  const s = String(status ?? "planned").trim().toLowerCase();
  return s !== "completed" && s !== "closed" && s !== "cancelled" && s !== "canceled";
}

function isOpenTransferStatus(status?: string): boolean {
  const s = String(status ?? "").trim().toLowerCase();
  return (
    s !== "received" &&
    s !== "completed" &&
    s !== "closed" &&
    s !== "cancelled" &&
    s !== "canceled"
  );
}

function formatMovementLabel(movement: StockMovementDto, showHanaCodes = false): string {
  const typeOrCode = movement.sap_code || movement.movement_type;
  if (movement.sap_code === "651") return showHanaCodes ? "Customer return (651)" : "Customer return";
  if (movement.counter_receipt) {
    const label = movement.counter_receipt.order_id ? "Order pickup" : "Counter sale";
    return showHanaCodes ? label + " (" + movement.sap_code + ")" : label;
  }
  const key = typeOrCode.trim().toUpperCase();
  if (key === "101" || key.includes("GOODSRECEIPTPO"))
    return showHanaCodes ? "Receive Stock (101)" : "Receive Stock";
  if (key === "101-WO" || key.includes("GOODSRECEIPTFROMORDER"))
    return showHanaCodes ? "Finished Goods Receipt (101-WO)" : "Finished Goods Receipt";
  if (key === "101-SUB")
    return showHanaCodes ? "Receive from Vendor (101-SUB)" : "Receive from Vendor";
  if (key === "201" || key === "INTERNALUSE") return showHanaCodes ? "Internal use (201)" : "Internal use";
  if (key === "261" || key.includes("GOODSISSUETOORDER"))
    return showHanaCodes ? "Issue to Work Order (261)" : "Issue to Work Order";
  if (key === "311" || key.includes("TRANSFER"))
    return showHanaCodes ? "Location Transfer (311)" : "Location Transfer";
  if (key === "541" || key.includes("SUBCONTRACT"))
    return showHanaCodes ? "Ship to Subcontractor (541)" : "Ship to Subcontractor";
  if (key === "601" || key.includes("DELIVERY"))
    return showHanaCodes ? "Customer Shipment (601)" : "Customer Shipment";
  if (key === "561") return showHanaCodes ? "Opening stock (561)" : "Opening stock";
  if (key === "701") return showHanaCodes ? "Count increase (701)" : "Count increase";
  if (key === "702") return showHanaCodes ? "Count decrease (702)" : "Count decrease";
  if (key.includes("CYCLE") || key.includes("ADJUST")) return "Count adjustment";
  if (key === "551" || key.includes("SCRAP"))
    return showHanaCodes ? "Scrap Write-Off (551)" : "Scrap Write-Off";
  return typeOrCode;
}

function formatCrossSection(raw: unknown, fallback: string): string {
  if (typeof raw === "string" && raw.trim().length > 0) return raw.trim();
  if (raw && typeof raw === "object") {
    const cs = raw as Record<string, unknown>;
    const shape = String(cs.shape ?? "").toLowerCase();
    if (shape === "round" && cs.diameter_in !== undefined) return `Ø${String(cs.diameter_in)}" Round`;
    if (shape === "square" && cs.side_in !== undefined) return `${String(cs.side_in)}" × ${String(cs.side_in)}" Square`;
    if (shape === "rectangle" && cs.width_in !== undefined && cs.thickness_in !== undefined) {
      return `${String(cs.width_in)}" × ${String(cs.thickness_in)}" Rect`;
    }
    if (shape === "hex" && cs.across_flats_in !== undefined) return `${String(cs.across_flats_in)}" Hex`;
    if (shape === "tube" && cs.od_in !== undefined && cs.wall_in !== undefined) {
      return `Ø${String(cs.od_in)}" × ${String(cs.wall_in)}" Wall Tube`;
    }
    if (shape === "custom_area" && cs.area_sq_in !== undefined) return `${String(cs.area_sq_in)} in²`;
  }
  return fallback;
}

function mapDemoStock(rows: DemoStockPosition[]): StockPositionRow[] {
  return rows.map((pos) => ({
    ...pos,
    bucket: normalizeBucket(pos.bucket).bucket,
    unit: "ea",
  }));
}

function mapDemoRemnants(rows: DemoBarRemnant[]): BarRemnantRow[] {
  return rows.map((r) => {
    const remaining = parseDecimal(r.remainingIn);
    const status: RemnantStatusCode =
      remaining <= 0 ? "Consumed" : r.status === "Allocated" ? "Allocated" : "Available";
    return {
      id: r.id,
      material: r.material,
      profile: r.profile,
      heatLot: r.heatLot,
      mtrId: r.mtrId?.trim() ? r.mtrId.trim() : null,
      remainingIn: r.remainingIn,
      originalIn: r.originalIn,
      sawKerfIn: "0.125000",
      rackBin: r.rackBin,
      status,
    };
  });
}

function extractLiveRemnants(raw: Record<string, unknown> | undefined): BarRemnantRow[] | null {
  if (!raw || typeof raw !== "object" || !Array.isArray(raw.remnants)) return null;
  return (raw.remnants as Array<Record<string, unknown>>).map((r, idx) => {
    const profile = formatCrossSection(r.cross_section, String(r.profile ?? "Bar Stock"));
    const remainingNum = parseDecimal(String(r.remaining_length_in ?? "0"));
    const rawStatus = String(r.status ?? "available").toLowerCase();
    let status: RemnantStatusCode;
    if (rawStatus.includes("scrapped")) status = "ScrappedStub";
    else if (rawStatus.includes("consum") || remainingNum <= 0) status = "Consumed";
    else if (rawStatus.includes("alloc")) status = "Allocated";
    else status = "Available";

    const rawMtr = r.mtr_attachment_id ?? r.mtr_id ?? r.mtr_ref;
    const mtrId = typeof rawMtr === "string" && rawMtr.trim().length > 0 ? rawMtr.trim() : null;

    return {
      id: String(r.remnant_id ?? r.id ?? `REM-${idx + 1}`),
      material: String(r.alloy ?? r.material ?? r.part_id ?? "Bar Stock"),
      profile,
      heatLot: String(r.heat_number ?? r.lot_id ?? "—"),
      mtrId,
      remainingIn: remainingNum.toFixed(6),
      originalIn: parseDecimal(String(r.original_length_in ?? "0")).toFixed(6),
      sawKerfIn: parseDecimal(String(r.saw_kerf_in ?? "0.125000")).toFixed(6),
      rackBin: String(r.rack_location ?? r.rack_bin ?? r.storage_location ?? r.plant ?? "RACK"),
      status,
    };
  });
}

function createEmptyPoLine(expectedDate: string): NewPoLineDraft {
  return {
    item_category: "stock",
    item_id: "",
    description: "",
    qty_ordered: "10",
    unit: "ea",
    unit_cost: "0.00",
    expense_account: "6320",
    cost_center: "",
    work_order_id: "",
    vendor_promise_date: expectedDate,
  };
}

export function InventoryRemnantsView({ section }: { section: InventorySection }) {
  const {
    activeTenant,
    activeTenantObj,
    activeTenantProfile,
    authUser,
    hanaMeta,
    isLiveServerConnected,
    liveAuthenticated,
    clearInspected,
    inspect,
    navigate,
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

  const caps = useCapabilities();
  const canPostStock = !inBrowserSample && (!isLiveServerConnected || caps.can_post_stock);
  const canCount = liveAuthenticated && canPostStock && !caps.is_agent;
  const canAddItem = inBrowserSample || (canCount && (caps.can_edit_engineering_master || caps.is_admin));
  const personalCopy = inBrowserSample && activeTenant === personalStockCompany.slug;
  const canSellHere = inBrowserSample ? activeTenant === sampleCompanies.smb_general.slug
    : liveAuthenticated && canTakePayment(caps);
  const canHold = inBrowserSample ? canSellHere || personalCopy : liveAuthenticated && caps.can_write_sales && !caps.is_agent;
  const [selling, setSelling] = useState<(CounterItem & { hold?: boolean; credit?: AvailableCredit }) | null>(null);
  const [benchPart, setBenchPart] = useState<string>();
  const [tagPart, setTagPart] = useState<string>();
  const [replacement, setReplacement] = useState<string>();
  const [counting, setCounting] = useState<CountItem | "new" | null>(null);
  const [importingStock, setImportingStock] = useState(false);
  const canApprovePo = !inBrowserSample && (!isLiveServerConnected || caps.can_approve_po || caps.can_manage_procurement);
  const canCreateDraftPo = !inBrowserSample && (!isLiveServerConnected ||
    caps.can_create_draft_po ||
    caps.can_approve_po ||
    caps.can_manage_procurement);
  const canCreateReq = !inBrowserSample && (!isLiveServerConnected ||
    caps.can_create_requisition ||
    caps.can_edit_planning_params ||
    caps.can_manage_procurement);
  const canCreateNonStockPr = !inBrowserSample && (!isLiveServerConnected ||
    caps.can_create_requisition ||
    caps.can_edit_planning_params ||
    caps.can_edit_engineering_master ||
    caps.can_manage_procurement ||
    caps.is_admin);
  const canDecideOtv = !inBrowserSample && (!isLiveServerConnected ||
    caps.can_manage_procurement ||
    caps.can_manage_finance_master ||
    caps.is_admin);
  const { canRequest, requesting, requestTransfer } = useTransferRequest();
  const canReleaseProd = !inBrowserSample && (!isLiveServerConnected || caps.can_release_production);
  const canEditMaterial = !inBrowserSample && (!isLiveServerConnected || caps.can_edit_engineering_master || caps.can_edit_planning_params);

  const shouldDefaultHana = isOfflineBkq || (isLiveServerConnected && hanaMeta.active);

  const sectionDefaultTab: InvSubtab =
    section === "purchasing" ? "purchasing" : shouldDefaultHana ? "hana-mmbe" : "shelf";
  const [subtab, setSubtab] = useState<InvSubtab>(sectionDefaultTab);
  const [shelfSearch, setShelfSearch] = useState<string | { partId: string }>("");
  const [shelfFilter, setShelfFilter] = useState<ShelfQuickFilter>("all");
  const [shelfPlantFilter, setShelfPlantFilter] = useState("");
  const [mvtPartFilter, setMvtPartFilter] = useState("");
  const [mmbeFilter, setMmbeFilter] = useState<string>("all");
  const [selectedId, setSelectedId] = useState<string | null>(null);

  // Modal: Quick Build / Create Work Order for Manufactured parts (`POST /ops/work-orders`)
  const [buildWoPart, setBuildWoPart] = useState<ShelfPartRow | null>(null);
  const [buildWoQty, setBuildWoQty] = useState("10");
  const [buildWoPlantId, setBuildWoPlantId] = useState("");
  const [buildWoDueDate, setBuildWoDueDate] = useState(() => addDaysIso(todayIsoDate(), 7));
  const [buildWoAutoRelease, setBuildWoAutoRelease] = useState(false);
  const [submittingBuildWo, setSubmittingBuildWo] = useState(false);

  // Offline preview state
  const [previewRemnants, setPreviewRemnants] = useState<BarRemnantRow[]>(() =>
    mapDemoRemnants(DEMO_REMNANTS),
  );
  const [previewPos, setPreviewPos] = useState<PurchaseOrderRecord[]>(DEMO_PURCHASE_ORDERS);
  const [previewReqs, setPreviewReqs] = useState<ExtendedRequisitionRecord[]>(DEMO_REQUISITIONS);

  // Bar Remnant saw cut inline inputs
  const [cutOrderId, setCutOrderId] = useState("");
  const [cutBlankCount, setCutBlankCount] = useState("1");
  const [cutLengthIn, setCutLengthIn] = useState("6.250000");
  const [sawKerfOverrideIn, setSawKerfOverrideIn] = useState("0.125000");

  // Modal: Receive Bar Stock + MTR (`POST /ledger/remnants/receive`)
  const [receiveDrawerOpen, setReceiveDrawerOpen] = useState(false);
  const [rcvRemnantId, setRcvRemnantId] = useState(() => `REM-${Date.now().toString().slice(-6)}`);
  const [rcvPartId, setRcvPartId] = useState("BAR-6061-T6");
  const [rcvAlloy, setRcvAlloy] = useState("6061-T6 Aluminum");
  const [rcvShape, setRcvShape] = useState<"round" | "rectangle" | "square" | "hex" | "tube">("round");
  const [rcvDim1, setRcvDim1] = useState("2.000");
  const [rcvDim2, setRcvDim2] = useState("4.000");
  const [rcvLengthIn, setRcvLengthIn] = useState("144.000000");
  const [rcvMinUsableIn, setRcvMinUsableIn] = useState("6.000000");
  const [rcvKerfIn, setRcvKerfIn] = useState("0.125000");
  const [rcvBarTotalPrice, setRcvBarTotalPrice] = useState("192.00");
  const [rcvHeatNumber, setRcvHeatNumber] = useState("HT-6061-2026A");
  const [rcvMeltCountry, setRcvMeltCountry] = useState("US");
  const [rcvRackLocation, setRcvRackLocation] = useState("RACK-A1");
  const [rcvMtrAttachmentId, setRcvMtrAttachmentId] = useState("");
  const [rcvMtrFile, setRcvMtrFile] = useState<File | null>(null);
  const [rcvReference, setRcvReference] = useState("PO-BAR-RCV");
  const [submittingReceive, setSubmittingReceive] = useState(false);

  // Modal: Return Drop Remnant (`POST /ops/work-orders/{id}/remnant-return`)
  const [returnDrawerOpen, setReturnDrawerOpen] = useState(false);
  const [retWorkOrderId, setRetWorkOrderId] = useState("");
  const [retRemnantId, setRetRemnantId] = useState("");
  const [retRemainingIn, setRetRemainingIn] = useState("18.500000");
  const [retRackLocation, setRetRackLocation] = useState("RACK-DROP-B2");
  const [retNotes, setRetNotes] = useState("Usable saw drop returned from CNC job");
  const [submittingReturn, setSubmittingReturn] = useState(false);

  const [movementDrawerOpen, setMovementDrawerOpen] = useState(false);
  const [movementQuickMode, setMovementQuickMode] = useState<"full" | "receive">("full");
  const [mvtType, setMvtType] = useState<string>("101");
  const [mvtPartId, setMvtPartId] = useState("");
  const [mvtPlant, setMvtPlant] = useState("");
  const [mvtSloc, setMvtSloc] = useState("MAIN");
  const [mvtDestSloc, setMvtDestSloc] = useState("QA");
  const [mvtQty, setMvtQty] = useState("");
  const [mvtUnit, setMvtUnit] = useState("ea");
  const [mvtUnitCost, setMvtUnitCost] = useState("");
  const [mvtVendorId, setMvtVendorId] = useState("");
  const [mvtServiceFee, setMvtServiceFee] = useState("");
  const [mvtOrderId, setMvtOrderId] = useState("");
  const [mvtLotId, setMvtLotId] = useState("");
  const [mvtReference, setMvtReference] = useState("");
  const [mvtReason, setMvtReason] = useState("");
  const [submittingMovement, setSubmittingMovement] = useState(false);

  // Modal: New Purchase Order (`POST /procure/purchase-orders`)
  const [newPoOpen, setNewPoOpen] = useState(false);
  const [newPoId, setNewPoId] = useState("");
  const [newPoVendorId, setNewPoVendorId] = useState("");
  const [newPoPlantId, setNewPoPlantId] = useState("");
  const [newPoStatus, setNewPoStatus] = useState<"draft" | "issued">(() => (canApprovePo ? "issued" : "draft"));
  const [newPoExpectedDate, setNewPoExpectedDate] = useState(() => addDaysIso(todayIsoDate(), 7));
  const [newPoLines, setNewPoLines] = useState<NewPoLineDraft[]>(() => [
    createEmptyPoLine(addDaysIso(todayIsoDate(), 7)),
  ]);
  const [submittingPo, setSubmittingPo] = useState(false);

  // Modal: Receive Purchase Order (`POST /procure/purchase-orders/{id}/receive`)
  const [receivingPo, setReceivingPo] = useState<PurchaseOrderRecord | null>(null);
  const [receivePoQtys, setReceivePoQtys] = useState<Record<number, string>>({});
  const [receivePoSloc, setReceivePoSloc] = useState("MAIN");
  const [receivePoNote, setReceivePoNote] = useState("");
  const [submittingPoReceive, setSubmittingPoReceive] = useState(false);

  // Drawer: Expedite & Delivery Tracking (`POST /procure/purchase-orders/{id}/expedite`)
  const [expeditingPo, setExpeditingPo] = useState<PurchaseOrderRecord | null>(null);
  const [issuingPoId, setIssuingPoId] = useState<string | null>(null);
  const [deliveryOrder, setDeliveryOrder] = useState<PurchaseOrderRecord | null>(null);
  const [downloadingPdfPoId, setDownloadingPdfPoId] = useState<string | null>(null);

  // Modal: + New Purchase Requisition (Stock & Non-Stock)
  const [newReqOpen, setNewReqOpen] = useState(false);
  const [newReqInitialMode, setNewReqInitialMode] = useState<"stock" | "non_stock">("stock");

  // Buyer Queue, One-Time Vendor, Non-Stock Trace & Expedite Transfer state
  const [otvStatusFilter, setOtvStatusFilter] = useState<"all" | "pending" | "approved" | "rejected">("all");
  const [busyOtvId, setBusyOtvId] = useState<string | null>(null);
  const [rejectingOtv, setRejectingOtv] = useState<OneTimeVendorRequestDto | null>(null);
  const [rejectOtvReason, setRejectOtvReason] = useState("");
  const [submittingOtvReject, setSubmittingOtvReject] = useState(false);
  const [tracePrId, setTracePrId] = useState<string | null>(null);
  const [shippingTransferId, setShippingTransferId] = useState<string | null>(null);
  const [receivingTransferId, setReceivingTransferId] = useState<string | null>(null);
  const [manualTransferOpen, setManualTransferOpen] = useState(false);
  const [manualTransferPartId, setManualTransferPartId] = useState("");
  const [manualTransferFromPlant, setManualTransferFromPlant] = useState("");
  const [manualTransferToPlant, setManualTransferToPlant] = useState("");
  const [manualTransferQty, setManualTransferQty] = useState("1");
  const [manualTransferNotes, setManualTransferNotes] = useState("");
  const [shipment, setShipment] = useState<MultiPlantActiveTransferDto | null>(null);

  // Modal: Edit PO Line Cost / Qty / Cost Center / WO (`PATCH /procure/purchase-orders/{id}/lines/{line_no}`)
  const [editingPoLinesPo, setEditingPoLinesPo] = useState<PurchaseOrderRecord | null>(null);
  const [editPoLineDrafts, setEditPoLineDrafts] = useState<
    Array<{
      line_no: number;
      item_id: string;
      description: string;
      unit: string;
      item_category: string;
      qty_ordered: string;
      qty_received: string;
      unit_cost: string;
      cost_center: string;
      work_order_id: string;
    }>
  >([]);
  const [submittingEditPoLines, setSubmittingEditPoLines] = useState(false);

  // Drawer: Direct MM02 Material Master editor right from Parts & Stock on Shelf
  const [mm02Modal, setMm02Modal] = useState<{
    open: boolean;
    row: { id: string; code: string; name: string; version: number; rawData?: Record<string, unknown> } | null;
  }>({ open: false, row: null });

  // Track pending Missing Parts pre-fill so unit_cost & preferred vendor hydrate as soon as itemsList loads
  const [needsMissingPrefillHydration, setNeedsMissingPrefillHydration] = useState(false);

  // Modal: Cancel Purchase Order (`POST /procure/purchase-orders/{id}/cancel`)
  const [cancellingPo, setCancellingPo] = useState<PurchaseOrderRecord | null>(null);
  const [cancelPoReason, setCancelPoReason] = useState("Order no longer needed");
  const [submittingPoCancel, setSubmittingPoCancel] = useState(false);

  // Requisition vendor override for converting to a purchase order
  const [reqVendorOverride, setReqVendorOverride] = useState<Record<string, string>>({});
  const [convertingReqId, setConvertingReqId] = useState<string | null>(null);

  const lastAppliedNavHintAtRef = useRef<number>(0);

  const applyInventoryNavHints = (): boolean => {
    let hintedTab: InvSubtab | null = null;
    if (section === "purchasing") {
      const rawPurchasingTab = consumeNavHint("bomcad.purchasing.tab")?.trim().toLowerCase();
      if (rawPurchasingTab === "buyer-queue") hintedTab = "buyer-queue";
      else if (rawPurchasingTab === "orders") hintedTab = "purchasing";
    }
    const rawTab = section === "stock" ? consumeNavHint("bomcad.inventory.tab") : null;
    if (rawTab) {
      const normalized = rawTab.trim().toLowerCase();
      if (normalized === "opening") {
        hintedTab = "shelf";
        setImportingStock(true);
      } else if (normalized === "shelf") {
        hintedTab = "shelf";
      } else if (normalized === "stock" || normalized === "movements") {
        hintedTab = "movements";
      } else if (normalized === "remnants") {
        hintedTab = "remnants";
      } else if (normalized === "reconcile") {
        hintedTab = "reconcile";
      } else if (normalized === "hana-mmbe") {
        hintedTab = "hana-mmbe";
      }
    }
    if (section === "stock") {
      const memo = consumeNavHint(`bomcad.inventory.exchange.${activeTenant}.${activeCompany}`);
      if (memo) {
        setReplacement(memo);
        hintedTab = "shelf";
      }
      const item = consumeNavHint(`bomcad.inventory.item.${activeTenant}.${activeCompany}`);
      const plant = consumeNavHint(`bomcad.inventory.plant.${activeTenant}.${activeCompany}`);
      if (item) {
        setShelfSearch({ partId: item });
        setShelfFilter("all");
        setShelfPlantFilter(plant ?? "");
        setSelectedId(item);
        hintedTab = "shelf";
      }
    }
    const focusPo = section === "purchasing" ? consumeNavHint("bomcad.purchasing.focusPoId") : null;
    if (focusPo) {
      setSelectedId(focusPo);
      if (!hintedTab) hintedTab = "purchasing";
    }
    const rawMissing =
      section === "purchasing" ? consumeNavHint("bomcad.purchasing.orderMissingParts") : null;
    if (rawMissing) {
      try {
        const parsed = JSON.parse(rawMissing) as Array<{
          part_id?: string;
          description?: string;
          shortfall?: string;
          unit?: string;
          required_date?: string;
        }>;
        if (Array.isArray(parsed) && parsed.length > 0) {
          const earliestReqDate =
            parsed.find((p) => p.required_date && /^\d{4}-\d{2}-\d{2}$/.test(p.required_date))
              ?.required_date ?? addDaysIso(todayIsoDate(), 7);
          setNewPoId(`PO-${new Date().getFullYear()}-${String(Date.now()).slice(-4)}`);
          setNewPoExpectedDate(earliestReqDate);
          setNewPoVendorId("");
          setNewPoLines(
            parsed.map((p) => ({
              item_category: "stock" as PoItemCategory,
              item_id: String(p.part_id ?? ""),
              description: String(p.description ?? p.part_id ?? ""),
              qty_ordered: String(Math.max(1, parseDecimal(String(p.shortfall ?? "1")))),
              unit: String(p.unit ?? "ea").toLowerCase(),
              unit_cost: "0.00",
              expense_account: "6320",
              cost_center: "",
              work_order_id: "",
              vendor_promise_date: p.required_date || earliestReqDate,
            })),
          );
          setNeedsMissingPrefillHydration(true);
          setNewPoOpen(true);
          hintedTab = "purchasing";
        }
      } catch {
        // Ignore malformed handoff payload.
      }
    }
    if (hintedTab) {
      lastAppliedNavHintAtRef.current = Date.now();
      setSubtab(hintedTab);
      return true;
    }
    return false;
  };

  useNavHintListener(() => {
    applyInventoryNavHints();
  });

  useEffect(() => {
    const onHashChange = () => {
      applyInventoryNavHints();
    };
    window.addEventListener("hashchange", onHashChange);
    return () => window.removeEventListener("hashchange", onHashChange);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  const mountedTenantKeyRef = useRef<string | null>(null);
  useEffect(() => {
    const wantHana =
      (!isLiveServerConnected && isHanaSandboxTenant(activeTenant)) ||
      (isLiveServerConnected && hanaMeta.active);
    const key = `${activeTenant}|${activeCompany}|${wantHana ? "1" : "0"}`;
    if (mountedTenantKeyRef.current === null) {
      mountedTenantKeyRef.current = key;
      return;
    }
    if (mountedTenantKeyRef.current === key) return;
    mountedTenantKeyRef.current = key;

    setReplacement(undefined);
    const consumed = applyInventoryNavHints();
    if (!consumed && Date.now() - lastAppliedNavHintAtRef.current > 2000) {
      setSubtab(section === "purchasing" ? "purchasing" : wantHana ? "hana-mmbe" : "shelf");
    }
    setMmbeFilter("all");
    setCounting(null);
    setImportingStock(false);
    setTagPart(undefined);
    setSelling(null);
    if (!consumed) setShelfSearch("");
    setShelfFilter("all");
  }, [activeTenant, activeCompany, isLiveServerConnected, hanaMeta.active]);

  useEffect(() => {
    if (subtab === "hana-mmbe" && !profileConfig.showHanaTabs) {
      setSubtab(section === "purchasing" ? "purchasing" : "shelf");
    }
  }, [subtab, profileConfig.showHanaTabs]);

  const shelf = shelfQueries(activeTenant, activeCompany, authUser?.email);
  const itemsQuery = useQuery({
    ...shelf.items,
    gcTime: inBrowserSample ? Infinity : undefined,
    enabled: liveAuthenticated && (subtab === "shelf" || subtab === "purchasing" || subtab === "movements"),
    retry: false,
  });

  const stockQuery = useQuery({
    ...shelf.ledger,
    gcTime: inBrowserSample ? Infinity : undefined,
    enabled:
      liveAuthenticated &&
      (subtab === "shelf" || subtab === "remnants" || subtab === "movements" || subtab === "reconcile"),
    retry: false,
  });

  const posQuery = useQuery({
    queryKey: ["master", activeTenant, "purchase-orders"],
    queryFn: () =>
      bomcadApi.listMaster<PurchaseOrderRecord>(activeTenant, "purchase-orders", { include_archived: false }),
    enabled: liveAuthenticated && (subtab === "shelf" || subtab === "purchasing" || subtab === "buyer-queue"),
    retry: false,
  });

  const vendorsQuery = useQuery({
    queryKey: ["master", activeTenant, "vendors"],
    queryFn: () => bomcadApi.listMaster<VendorRecord>(activeTenant, "vendors", { include_archived: false }),
    enabled: liveAuthenticated && (subtab === "shelf" || subtab === "purchasing" || subtab === "buyer-queue"),
    retry: false,
  });

  const plantsQuery = useQuery({
    queryKey: ["master", activeTenant, "plants"],
    queryFn: () => bomcadApi.listMaster<PlantRecord>(activeTenant, "plants", { include_archived: false }),
    enabled: liveAuthenticated && (subtab === "shelf" || subtab === "purchasing" || subtab === "buyer-queue"),
    retry: false,
  });

  const companiesQuery = useQuery({
    queryKey: ["master", activeTenant, "companies"],
    queryFn: () => bomcadApi.listMaster<CompanyRecord>(activeTenant, "companies", { include_archived: false }),
    enabled: liveAuthenticated,
    retry: false,
  });

  const workOrdersQuery = useQuery({
    queryKey: ["master", activeTenant, "work-orders"],
    queryFn: () =>
      bomcadApi.listMaster<WorkOrderRecord>(activeTenant, "work-orders", { include_archived: false }),
    enabled:
      liveAuthenticated &&
      (subtab === "shelf" || subtab === "remnants" || subtab === "purchasing" || subtab === "buyer-queue" || newPoOpen || newReqOpen || returnDrawerOpen),
    retry: false,
  });

  const ecosQuery = useQuery({
    queryKey: ["ecm-ecos", activeTenant, activeCompany],
    queryFn: () => bomcadApi.listEcos(activeTenant, { company: activeCompany }),
    enabled: liveAuthenticated && subtab === "shelf",
    retry: false,
  });

  const reqsQuery = useQuery({
    queryKey: ["master", activeTenant, "requisitions"],
    queryFn: () =>
      bomcadApi.listMaster<ExtendedRequisitionRecord>(activeTenant, "requisitions", { include_archived: false }),
    enabled: liveAuthenticated && (subtab === "purchasing" || subtab === "buyer-queue"),
    retry: false,
  });

  const buyerQueueQuery = useQuery({
    queryKey: ["procure-buyer-queue", activeTenant, activeCompany],
    queryFn: () => bomcadApi.getBuyerQueue(activeTenant),
    enabled: liveAuthenticated && (subtab === "purchasing" || subtab === "buyer-queue"),
    retry: false,
  });

  const otvRequestsQuery = useQuery({
    queryKey: ["procure-otv-requests", activeTenant, activeCompany],
    queryFn: () => bomcadApi.listOneTimeVendorRequests(activeTenant),
    enabled: liveAuthenticated && (subtab === "purchasing" || subtab === "buyer-queue"),
    retry: false,
  });

  const nonStockTraceQuery = useQuery({
    queryKey: ["procure-non-stock-trace", activeTenant, tracePrId],
    queryFn: () => bomcadApi.getNonStockTrace(activeTenant, tracePrId!),
    enabled: liveAuthenticated && Boolean(tracePrId),
    retry: false,
  });

  const multiPlantStockQuery = useQuery({
    ...shelf.supply,
    gcTime: inBrowserSample ? Infinity : undefined,
    enabled: liveAuthenticated && subtab === "shelf",
    retry: false,
  });

  const canRefreshShelf = isLiveServerConnected && liveAuthenticated && !inBrowserSample;
  const shelfCompany = JSON.stringify([activeTenant, activeCompany, authUser?.email]);
  const shelfView = JSON.stringify([subtab, shelfPlantFilter, shelfFilter, shelfSearch]);
  const shelfRequest = useRef<symbol>(undefined);
  const [shelfCheck, setShelfCheck] = useState<{ company: string; status: "checking" | "failed" | "changed" }>();
  useLayoutEffect(() => {
    setShelfCheck(check => {
      if (!check || check.company !== shelfCompany || !canRefreshShelf) return undefined;
      return check.status === "checking" ? { ...check, status: "changed" } : check;
    });
    return () => { shelfRequest.current = undefined; };
  }, [canRefreshShelf, shelfCompany, shelfView]);

  const shelfReads = [itemsQuery, stockQuery, multiPlantStockQuery];
  const checkingShelf = shelfCheck?.status === "checking" || shelfReads.some(read => read.isFetching);
  const shelfUnavailable = shelfReads.some(read => read.isError || read.isPaused);
  const lastStockCheck = Math.min(stockQuery.dataUpdatedAt, multiPlantStockQuery.dataUpdatedAt);
  const shelfCheckFailed = shelfCheck?.status === "failed" || shelfCheck?.status === "changed"
    || (shelfCheck?.status !== "checking" && shelfUnavailable);
  let shelfCheckText = "Checking stock…";
  if (shelfCheck?.status === "changed") {
    shelfCheckText = "Counts may be out of date. Refresh stock to check this view.";
  } else if (shelfCheckFailed) {
    shelfCheckText = lastStockCheck ? "Couldn’t refresh stock. Counts may be out of date." : "Couldn’t check stock.";
  } else if (!checkingShelf && lastStockCheck) {
    shelfCheckText = "Last stock check " + new Date(lastStockCheck).toLocaleString(undefined, {
      month: "short", day: "numeric", hour: "numeric", minute: "2-digit", second: "2-digit",
    });
  }

  const refreshShelf = async () => {
    const request = Symbol();
    shelfRequest.current = request;
    setShelfCheck({ company: shelfCompany, status: "checking" });
    try {
      const [items, ledger, supply] = await Promise.all([
        shelf.items.queryFn(), shelf.ledger.queryFn(), shelf.supply.queryFn(),
      ]);
      if (shelfRequest.current !== request) return;
      if (!Array.isArray(ledger.positions) || !Array.isArray(supply.parts)) {
        throw new Error("Stock counts are unavailable.");
      }
      const checkedAt = { updatedAt: Date.now() };
      queryClient.setQueryData(shelf.items.queryKey, items, checkedAt);
      queryClient.setQueryData(shelf.ledger.queryKey, ledger, checkedAt);
      queryClient.setQueryData(shelf.supply.queryKey, supply, checkedAt);
      setShelfCheck(undefined);
    } catch {
      if (shelfRequest.current === request) setShelfCheck({ company: shelfCompany, status: "failed" });
    } finally {
      if (shelfRequest.current === request) shelfRequest.current = undefined;
    }
  };

  const remnantsQuery = useQuery({
    queryKey: ["ledger-remnants", activeTenant],
    queryFn: () => bomcadApi.getRemnants(activeTenant, { company: activeCompany }),
    enabled: liveAuthenticated && subtab === "remnants",
    retry: false,
  });

  const movementsQuery = useQuery({
    queryKey: ["ledger-movements", activeTenant, inBrowserSample ? "" : mvtPartFilter],
    gcTime: inBrowserSample ? Infinity : undefined,
    queryFn: () =>
      bomcadApi.getLedgerMovements(activeTenant, {
        company: activeCompany,
        part_id: mvtPartFilter.trim() || undefined,
        limit: 200,
      }),
    enabled: liveAuthenticated && subtab === "movements",
    retry: false,
  });

  const reconcileQuery = useQuery({
    queryKey: ["ledger-reconcile", activeTenant],
    queryFn: () => bomcadApi.getLedgerReconcile(activeTenant, activeCompany),
    enabled: liveAuthenticated && subtab === "reconcile",
    retry: false,
  });

  const hanaSpecialStockQuery = useQuery({
    queryKey: ["hana-special-stock", activeTenant],
    queryFn: () => bomcadApi.getHanaSpecialStock(activeTenant),
    enabled: liveAuthenticated && subtab === "hana-mmbe",
    retry: false,
  });

  const hanaWmPmQmQuery = useQuery({
    queryKey: ["hana-wm-pm-qm-inv", activeTenant],
    queryFn: () => bomcadApi.getHanaWmPmQm(activeTenant),
    enabled: liveAuthenticated && subtab === "hana-mmbe",
    retry: false,
  });

  useQueryErrorToast("the stock ledger", stockQuery.error, inBrowserSample && liveAuthenticated && subtab === "shelf");
  useQueryErrorToast("purchase orders", posQuery.error, liveAuthenticated && subtab === "purchasing");
  useQueryErrorToast("bar remnants", remnantsQuery.error, liveAuthenticated && subtab === "remnants");
  useQueryErrorToast("stock movements", movementsQuery.error, liveAuthenticated && subtab === "movements");
  useQueryErrorToast("stock value", reconcileQuery.error, liveAuthenticated && subtab === "reconcile");
  useQueryErrorToast("SAP special stock", hanaSpecialStockQuery.error, liveAuthenticated && subtab === "hana-mmbe");

  const itemEntryById = useMemo(() => {
    const map = new Map<string, { id: string; version: number; data: ItemRecord }>();
    for (const entry of itemsQuery.data?.items ?? []) {
      if (entry.archived) continue;
      map.set(entry.id, { id: entry.id, version: entry.version, data: entry.data });
      if (entry.data.sku && !map.has(entry.data.sku)) {
        map.set(entry.data.sku, { id: entry.id, version: entry.version, data: entry.data });
      }
    }
    return map;
  }, [itemsQuery.data]);

  const hasRecords = isLiveServerConnected || inBrowserSample;
  const itemsList = useMemo<ItemRecord[]>(() => {
    if (hasRecords) {
      return (itemsQuery.data?.items ?? []).filter((i) => !i.archived).map((i) => i.data);
    }
    return DEMO_ENGINEERING_PARTS.map((p) => ({
      id: p.id,
      company: activeCompany,
      sku: p.id,
      name: p.name,
      kind: p.category === "Purchased" ? "purchased" : "manufactured",
      base_unit: "ea",
      standard_unit_cost_6dp: p.unitCost,
      default_sell_price: p.unitCost,
      plant_mrp: {
        "US01-01": {
          reorder_point: p.id === "PRT-CVR-402" ? "12" : p.id === "PRT-SHF-405" ? "8" : "5",
          safety_stock: "5",
        },
      },
    }));
  }, [itemsQuery.data, hasRecords, activeCompany]);

  const vendorsList = useMemo<VendorRecord[]>(() => {
    if (hasRecords) {
      return (vendorsQuery.data?.items ?? []).filter((v) => !v.archived).map((v) => v.data);
    }
    return DEMO_VENDORS;
  }, [vendorsQuery.data, hasRecords]);

  const vendorNameById = useMemo(() => {
    const map = new Map<string, string>();
    for (const v of vendorsList) {
      map.set(v.id, v.name || v.code || v.id);
    }
    return map;
  }, [vendorsList]);

  const plantsList = useMemo<PlantRecord[]>(() => {
    const raw = hasRecords
      ? (plantsQuery.data?.items ?? []).filter((p) => !p.archived).map((p) => p.data)
      : [
          {
            plant_id: "US01-01",
            company: activeCompany,
            name: "Main Shop",
            country_iso2: "US",
            timezone: "America/Chicago",
            calendar_code: "US_STD",
          },
        ];
    return [...raw].sort((a, b) =>
      String(a.plant_id ?? "").localeCompare(String(b.plant_id ?? ""), undefined, {
        numeric: true,
        sensitivity: "base",
      }),
    );
  }, [plantsQuery.data, hasRecords, activeCompany]);

  const defaultPlantId = plantsList[0]?.plant_id ?? `${activeCompany}-01`;

  // Hydrate Order Missing Parts handoff lines with ItemRecord.standard_unit_cost_6dp & preferred vendor
  useEffect(() => {
    if (!newPoOpen || !needsMissingPrefillHydration || itemsList.length === 0) return;
    let preferredVendor: string | undefined;
    for (const line of newPoLines) {
      const matched = itemsList.find(
        (it) => it.id === line.item_id || (it.sku && it.sku === line.item_id),
      );
      if (!matched?.plant_mrp) continue;
      const plantEntry = defaultPlantId ? matched.plant_mrp[defaultPlantId] : undefined;
      const foundVendor =
        plantEntry?.preferred_vendor_id?.trim() ||
        Object.values(matched.plant_mrp)
          .find((m) => m.preferred_vendor_id?.trim())
          ?.preferred_vendor_id?.trim();
      if (foundVendor) {
        preferredVendor = foundVendor;
        break;
      }
    }
    setNewPoLines((prev) =>
      prev.map((line) => {
        const matched = itemsList.find(
          (it) => it.id === line.item_id || (it.sku && it.sku === line.item_id),
        );
        if (!matched) return line;
        const stdCost = parseDecimal(matched.standard_unit_cost_6dp);
        const curCost = parseDecimal(line.unit_cost);
        return {
          ...line,
          description:
            !line.description || line.description === line.item_id ? matched.name : line.description,
          unit: matched.base_unit || line.unit,
          unit_cost: curCost <= 0 && stdCost > 0 ? matched.standard_unit_cost_6dp : line.unit_cost,
        };
      }),
    );
    if (preferredVendor) {
      setNewPoVendorId(preferredVendor);
    }
    setNeedsMissingPrefillHydration(false);
  }, [newPoOpen, needsMissingPrefillHydration, itemsList, newPoLines, defaultPlantId]);

  useEffect(() => {
    if (newPoOpen) {
      if (!newPoVendorId && !needsMissingPrefillHydration && vendorsList.length > 0) {
        setNewPoVendorId(vendorsList[0].id);
      }
      if (!newPoPlantId && defaultPlantId) {
        setNewPoPlantId(defaultPlantId);
      }
    }
  }, [newPoOpen, newPoVendorId, needsMissingPrefillHydration, newPoPlantId, vendorsList, defaultPlantId]);

  const companyCurrency = useMemo(() => {
    const companies = (companiesQuery.data?.items ?? []).filter((c) => !c.archived).map((c) => c.data);
    const matched = companies.find((c) => c.company_code === activeCompany) ?? companies[0];
    return matched?.base_currency?.trim().toUpperCase() || "USD";
  }, [companiesQuery.data, activeCompany]);

  const openWorkOrders = useMemo<WorkOrderRecord[]>(() => {
    if (!hasRecords) {
      return [
        {
          id: "WO-8821",
          company: activeCompany,
          plant_id: defaultPlantId,
          item_id: "PRT-MNT-401",
          revision: "C",
          qty_ordered: "12",
          start_date: "2026-05-12",
          due_date: "2026-05-18",
          status: "in_progress",
        },
      ];
    }
    return (workOrdersQuery.data?.items ?? [])
      .filter((w) => !w.archived)
      .map((w) => w.data)
      .filter((w) => isOpenWorkOrderStatus(w.status));
  }, [workOrdersQuery.data, hasRecords, activeCompany, defaultPlantId]);

  const derivedNewPoCurrency = useMemo(() => {
    const vendor = vendorsList.find((v) => v.id === newPoVendorId);
    return vendor?.currency?.trim().toUpperCase() || companyCurrency || "USD";
  }, [vendorsList, newPoVendorId, companyCurrency]);

  const purchaseOrders = useMemo<PurchaseOrderRecord[]>(() => {
    if (hasRecords) {
      return (posQuery.data?.items ?? []).filter((p) => !p.archived).map((p) => p.data);
    }
    return previewPos;
  }, [posQuery.data, hasRecords, previewPos]);

  const requisitions = useMemo<ExtendedRequisitionRecord[]>(() => {
    if (hasRecords) {
      return (reqsQuery.data?.items ?? []).filter((r) => !r.archived).map((r) => r.data);
    }
    return previewReqs;
  }, [reqsQuery.data, hasRecords, previewReqs]);

  const stockPositions = useMemo<StockPositionRow[]>(() => {
    const live = extractLiveStock(stockQuery.data);
    if (live) return live;
    return hasRecords ? [] : mapDemoStock(DEMO_STOCK_POSITIONS);
  }, [stockQuery.data, hasRecords]);

  const remnants = useMemo<BarRemnantRow[]>(() => {
    const live = extractLiveRemnants(remnantsQuery.data);
    if (live) return live;
    return hasRecords ? [] : previewRemnants;
  }, [remnantsQuery.data, hasRecords, previewRemnants]);

  const availableShelfPlants = useMemo(() => {
    const set = new Set<string>();
    for (const p of plantsList) {
      if (p.plant_id?.trim()) set.add(p.plant_id.trim());
    }
    for (const pos of stockPositions) {
      if (pos.plant?.trim()) set.add(pos.plant.trim());
    }
    for (const it of itemsList) {
      for (const pid of Object.keys(it.plant_mrp ?? {})) {
        if (pid.trim()) set.add(pid.trim());
      }
    }
    return Array.from(set).sort((a, b) =>
      a.localeCompare(b, undefined, { numeric: true, sensitivity: "base" }),
    );
  }, [plantsList, stockPositions, itemsList]);

  const ecoWarningsByPart = useMemo(() => {
    const map = new Map<string, ShelfEcoWarning[]>();
    const pushWarn = (partId: string, warning: ShelfEcoWarning) => {
      const list = map.get(partId) ?? [];
      if (!list.some((w) => w.label === warning.label)) list.push(warning);
      map.set(partId, list);
    };
    const activeEcos = ecosQuery.data?.ecos ?? [];
    for (const eco of activeEcos) {
      const st = String(eco.status ?? "").toLowerCase();
      if (st === "rejected" || st === "cancelled") continue;
      if (!eco.part_id) continue;
      if (st !== "implemented") {
        pushWarn(eco.part_id, {
          label: `${eco.to_rev ? `Rev ${eco.to_rev}` : "Change"} from ${eco.effective_date ? formatShortDate(eco.effective_date, true) : "release"} (${eco.eco_id})`,
          destination: "eng.eco",
          ecoId: eco.eco_id,
        });
      }
      if (Array.isArray(eco.held_work_orders) && eco.held_work_orders.length > 0) {
        const firstHeldWo =
          typeof eco.held_work_orders[0] === "string" ? eco.held_work_orders[0] : undefined;
        pushWarn(eco.part_id, {
          label: `${countOf(eco.held_work_orders.length, "work order")} held for the change`,
          destination: "ops.mes",
          workOrderId: firstHeldWo,
        });
      }
    }
    for (const it of itemsList) {
      const mrpEntries = shelfPlantFilter && it.plant_mrp?.[shelfPlantFilter]
        ? [it.plant_mrp[shelfPlantFilter]]
        : Object.values(it.plant_mrp ?? {});
      for (const mrp of mrpEntries) {
        if (mrp.material_status && mrp.material_status.trim()) {
          pushWarn(it.id, {
            label: formatEnumLabel(mrp.material_status),
          });
        }
        if (mrp.discontinuation_date && mrp.discontinuation_date.trim()) {
          pushWarn(it.id, {
            label: mrp.followup_item_id
              ? `Replaced by ${mrp.followup_item_id} from ${formatShortDate(mrp.discontinuation_date, true)}`
              : `Discontinued from ${formatShortDate(mrp.discontinuation_date, true)}`,
          });
        }
      }
    }
    for (const wo of openWorkOrders) {
      if (wo.item_id && (map.get(wo.item_id)?.some((w) => w.destination === "eng.eco") ?? false)) {
        pushWarn(wo.item_id, {
          label: `In production on ${wo.id}`,
          destination: "ops.mes",
          workOrderId: wo.id,
        });
      }
    }
    return map;
  }, [ecosQuery.data, itemsList, openWorkOrders, shelfPlantFilter]);

  const multiPlantPlants = useMemo<Array<{ plant_id: string; name: string }>>(() => {
    const raw = multiPlantStockQuery.data?.plants;
    if (!Array.isArray(raw)) return [];
    return (raw as Array<Record<string, unknown>>)
      .map((p) => ({
        plant_id: String(p.plant_id ?? ""),
        name: String(p.name ?? p.plant_id ?? ""),
      }))
      .sort((a, b) =>
        a.plant_id.localeCompare(b.plant_id, undefined, { numeric: true, sensitivity: "base" }),
      );
  }, [multiPlantStockQuery.data]);

  const multiPlantParts = useMemo<MultiPlantPartDto[]>(() => {
    const raw = multiPlantStockQuery.data?.parts;
    return Array.isArray(raw) ? (raw as MultiPlantPartDto[]) : [];
  }, [multiPlantStockQuery.data]);

  const multiPlantByPart = useMemo(() => {
    const map = new Map<string, MultiPlantPartDto>();
    for (const p of multiPlantParts) map.set(p.part_id, p);
    return map;
  }, [multiPlantParts]);

  const transferSource = multiPlantByPart.get(manualTransferPartId.trim())?.by_plant
    .find((plant) => plant.plant_id === manualTransferFromPlant);
  const transferLimit = transferSource ? parseDecimal(transferSource.transferable_qty) : undefined;
  const transferExceedsStock = transferLimit != null && parseDecimal(manualTransferQty) > transferLimit;
  const multiPlantActiveTransfers = useMemo<MultiPlantActiveTransferDto[]>(() => {
    const raw = multiPlantStockQuery.data?.active_transfers;
    return Array.isArray(raw) ? (raw as MultiPlantActiveTransferDto[]) : [];
  }, [multiPlantStockQuery.data]);

  // Joined stock-on-shelf dataset combining items, stock ledger, open POs, open WOs, and inbound STOs
  const shelfRows = useMemo(() => {
    const byPart = new Map<string, ShelfPart>();
    const activePlant = shelfPlantFilter.trim();

    const ensureRow = (
      partId: string,
      defaults?: Partial<Pick<ShelfPart, "sku" | "name" | "category" | "itemKind" | "isManufactured" | "unit" | "unitCost">>,
    ): ShelfPart => {
      let row = byPart.get(partId);
      if (!row) {
        row = {
          partId,
          sku: defaults?.sku || partId,
          name: defaults?.name || partId,
          revision: "A",
          category: defaults?.category || "Tracked Stock",
          itemKind: defaults?.itemKind || "purchased",
          isManufactured: defaults?.isManufactured ?? false,
          unit: defaults?.unit || "ea",
          onOrder: 0,
          openPoQty: 0,
          openWoQty: 0,
          inboundStoQty: 0,
          reorderPoint: 0,
          reorderPlantBreakdown: [],
          unitCost: defaults?.unitCost || "0.00",
          positions: [],
          ecoWarnings: ecoWarningsByPart.get(partId) ?? [],
          openPos: [],
          openWorkOrders: [],
          inboundTransfers: [],
        };
        byPart.set(partId, row);
      }
      return row;
    };

    for (const item of itemsList) {
      if (nonStock(item.kind)) continue;
      const mrpMap = item.plant_mrp ?? {};
      const scopedMrp = activePlant ? mrpMap[activePlant] : Object.values(mrpMap)[0];
      const mrpEntries = activePlant
        ? mrpMap[activePlant]
          ? [[activePlant, mrpMap[activePlant]] as const]
          : []
        : Object.entries(mrpMap).sort(([a], [b]) =>
            a.localeCompare(b, undefined, { numeric: true, sensitivity: "base" }),
          );
      const reorderPlantBreakdown: Array<{ plant: string; qty: number }> = [];
      let reorderPoint = 0;
      for (const [plantId, cfg] of mrpEntries) {
        const rp = parseDecimal(String(cfg?.reorder_point ?? "0"));
        const ss = parseDecimal(String(cfg?.safety_stock ?? "0"));
        const threshold = Math.max(0, rp > 0 ? rp : ss);
        if (threshold > 0) {
          reorderPoint += threshold;
          reorderPlantBreakdown.push({ plant: plantId, qty: threshold });
        }
      }
      const itemKind = String(item.kind ?? "purchased").toLowerCase();
      const procType = String(scopedMrp?.procurement_type ?? "").toUpperCase();
      const isManufactured = itemKind === "manufactured" || itemKind === "make" || procType === "E";
      byPart.set(item.id, {
        partId: item.id,
        sku: item.sku || item.id,
        name: item.name || item.id,
        revision: resolveItemRevision(item),
        category: formatItemCategoryLabel(item.kind),
        itemKind,
        isManufactured,
        unit: item.base_unit || "ea",
        onOrder: 0,
        openPoQty: 0,
        openWoQty: 0,
        inboundStoQty: 0,
        reorderPoint,
        reorderPlantBreakdown,
        unitCost: item.standard_unit_cost_6dp || "0.00",
        positions: [],
        ecoWarnings: ecoWarningsByPart.get(item.id) ?? [],
        openPos: [],
        openWorkOrders: [],
        inboundTransfers: [],
      });
    }

    for (const pos of stockPositions) {
      if (activePlant && pos.plant !== activePlant) continue;
      const row = ensureRow(pos.partId, {
        category: "Tracked Stock",
        itemKind: "purchased",
        isManufactured: false,
        unit: pos.unit || "ea",
        unitCost: pos.unitCost || "0.00",
      });
      if (parseDecimal(row.unitCost) <= 0 && parseDecimal(pos.unitCost) > 0) {
        row.unitCost = pos.unitCost;
      }
      row.positions.push(pos);
    }

    for (const po of purchaseOrders) {
      // A draft has not been sent to the supplier, so nothing is on order yet; the BOM and
      // Planning read on-order stock the same way.
      if (!isOpenPoStatus(po.status) || (po.status ?? "").trim().toLowerCase() === "draft") continue;
      if (activePlant && po.plant_id && po.plant_id !== activePlant) continue;
      const vendorName = vendorNameById.get(po.vendor_id) ?? po.vendor_id;
      for (const line of po.lines ?? []) {
        const cat = String(line.item_category ?? "stock").toLowerCase();
        if (cat === "non_stock" || cat === "service") continue;
        const openQty = Math.max(0, parseDecimal(line.qty_ordered) - parseDecimal(line.qty_received ?? "0"));
        if (openQty <= 0) continue;
        const row = ensureRow(line.item_id, {
          name: line.description || line.item_id,
          category: "Purchased",
          itemKind: "purchased",
          isManufactured: false,
          unit: line.unit || "ea",
          unitCost: line.unit_cost || "0.00",
        });
        row.openPoQty += openQty;
        row.onOrder += openQty;
        row.openPos.push({
          poId: po.id,
          vendorName,
          openQty,
          expectedDate: line.vendor_promise_date || po.expected_date,
        });
      }
    }

    const listWoByPartPlant = new Map<string, Map<string, number>>();
    for (const wo of openWorkOrders) {
      if (!isOpenWorkOrderStatus(wo.status)) continue;
      const woPlant = (wo.plant_id ?? "").trim();
      if (activePlant && woPlant && woPlant !== activePlant) continue;
      const partId = (wo.item_id ?? "").trim();
      if (!partId) continue;
      const openQty = Math.max(
        0,
        parseDecimal(wo.qty_ordered) - parseDecimal(wo.qty_completed ?? "0") - parseDecimal(wo.qty_scrapped ?? "0"),
      );
      if (openQty <= 0) continue;
      const row = ensureRow(partId, {
        category: "Manufactured",
        itemKind: "manufactured",
        isManufactured: true,
      });
      const plantKey = woPlant || "Default";
      row.openWorkOrders.push({
        workOrderId: wo.id,
        plantId: plantKey,
        openQty,
        status: String(wo.status ?? "planned"),
        dueDate: wo.due_date,
      });
      let pMap = listWoByPartPlant.get(partId);
      if (!pMap) {
        pMap = new Map();
        listWoByPartPlant.set(partId, pMap);
      }
      pMap.set(plantKey, (pMap.get(plantKey) ?? 0) + openQty);
    }

    const backendWoByPartPlant = new Map<string, Map<string, number>>();
    for (const mp of multiPlantParts) {
      const partId = (mp.part_id ?? "").trim();
      if (!partId) continue;
      for (const bp of mp.by_plant ?? []) {
        const plantId = (bp.plant_id ?? "").trim();
        if (activePlant && plantId !== activePlant) continue;
        if (bp.open_wo_qty === undefined || bp.open_wo_qty === null || String(bp.open_wo_qty).trim() === "") {
          continue;
        }
        const qty = Math.max(0, parseDecimal(String(bp.open_wo_qty)));
        const plantKey = plantId || "Default";
        let pMap = backendWoByPartPlant.get(partId);
        if (!pMap) {
          pMap = new Map();
          backendWoByPartPlant.set(partId, pMap);
        }
        pMap.set(plantKey, (pMap.get(plantKey) ?? 0) + qty);
        if (qty > 0) {
          ensureRow(partId, {
            name: mp.name || partId,
            category: "Manufactured",
            itemKind: "manufactured",
            isManufactured: true,
          });
        }
      }
    }

    for (const row of byPart.values()) {
      const listPlants = listWoByPartPlant.get(row.partId);
      const backendPlants = backendWoByPartPlant.get(row.partId);
      if (!listPlants && !backendPlants) continue;
      let totalOpenWoQty = 0;
      if (backendPlants && backendPlants.size > 0) {
        for (const qty of backendPlants.values()) {
          totalOpenWoQty += qty;
        }
        if (listPlants) {
          for (const [plantKey, qty] of listPlants.entries()) {
            if (plantKey !== "Default" && !backendPlants.has(plantKey)) {
              totalOpenWoQty += qty;
            }
          }
        }
      } else if (listPlants) {
        for (const qty of listPlants.values()) {
          totalOpenWoQty += qty;
        }
      }
      if (totalOpenWoQty > 0) {
        row.openWoQty += totalOpenWoQty;
        row.onOrder += totalOpenWoQty;
      }
    }

    for (const transfer of multiPlantActiveTransfers) {
      if (!isOpenTransferStatus(transfer.status)) continue;
      const toPlant = (transfer.to_plant_id || transfer.receiving_plant || "").trim();
      const fromPlant = (transfer.from_plant_id || transfer.supplying_plant || "").trim();
      if (activePlant && toPlant !== activePlant) continue;
      const partId = (transfer.part_id ?? "").trim();
      if (!partId) continue;
      const openQty =
        transfer.open_qty !== undefined && transfer.open_qty !== null && String(transfer.open_qty).trim() !== ""
          ? Math.max(0, parseDecimal(transfer.open_qty))
          : Math.max(0, parseDecimal(transfer.qty_ordered) - parseDecimal(transfer.qty_received ?? "0"));
      if (openQty <= 0) continue;
      const row = ensureRow(partId, {
        category: "Tracked Stock",
        itemKind: "purchased",
        isManufactured: false,
      });
      row.inboundStoQty += openQty;
      row.onOrder += openQty;
      row.inboundTransfers.push({
        transferId: transfer.transfer_id || transfer.sto_id,
        fromPlantId: fromPlant || "—",
        toPlantId: toPlant || "—",
        openQty,
        inTransitQty: Math.max(0, parseDecimal(transfer.qty_in_transit)),
        dueDate: transfer.due_date,
        status: transfer.status,
      });
    }

    const out = Array.from(byPart.values()).map((row) => {
      const supply = multiPlantByPart.get(row.partId)?.by_plant.filter(p => !activePlant || p.plant_id === activePlant) ?? [];
      const balance = shelfBalance(row.positions, supply);
      const { available } = balance;
      const status: ShelfPartRow["status"] = available <= 0 ? "out_of_stock"
        : available <= row.reorderPoint ? "low_stock" : "in_stock";
      return { ...row, ...balance, status };
    });

    out.sort((a, b) => {
      const rank = { out_of_stock: 0, low_stock: 1, in_stock: 2 };
      const diff = rank[a.status] - rank[b.status];
      return diff !== 0
        ? diff
        : a.name.localeCompare(b.name, undefined, { numeric: true, sensitivity: "base" });
    });
    return out;
  }, [
    itemsList,
    stockPositions,
    purchaseOrders,
    openWorkOrders,
    multiPlantParts,
    multiPlantByPart,
    multiPlantActiveTransfers,
    vendorNameById,
    shelfPlantFilter,
    ecoWarningsByPart,
  ]);

  const shelfStats = useMemo(() => {
    const totalParts = shelfRows.length;
    const inStock = shelfRows.filter((r) => r.status === "in_stock").length;
    const lowOrOut = shelfRows.filter((r) => r.status === "low_stock" || r.status === "out_of_stock").length;
    const openPoCount = purchaseOrders.filter((po) => isOpenPoStatus(po.status)).length;
    const openPoSkuCount = shelfRows.filter((r) => r.openPoQty > 0).length;
    const totalPoUnitsOnOrder = shelfRows.reduce((acc, r) => acc + r.openPoQty, 0);
    const onOrderSkuCount = shelfRows.filter((r) => r.onOrder > 0).length;
    const totalUnitsOnOrder = shelfRows.reduce((acc, r) => acc + r.onOrder, 0);
    return {
      totalParts,
      inStock,
      lowOrOut,
      openPoCount,
      openPoSkuCount,
      totalPoUnitsOnOrder,
      onOrderSkuCount,
      hasReorderPoints: shelfRows.some(row => row.reorderPoint > 0),
      totalUnitsOnOrder,
    };
  }, [shelfRows, purchaseOrders]);

  const filteredShelfRows = useMemo(() => {
    const match = typeof shelfSearch === "string" ? shelfMatch(shelfSearch)
      : (row: ShelfPartRow) => row.partId === shelfSearch.partId;
    return shelfRows.filter((row) => {
      if (shelfFilter === "low_or_out" && row.status === "in_stock") return false;
      if (shelfFilter === "on_order" && row.onOrder <= 0) return false;
      return match(row);
    });
  }, [shelfRows, shelfFilter, shelfSearch]);

  const openRequisitions = useMemo(
    () =>
      requisitions.filter((r) => {
        const s = String(r.status ?? "open").toLowerCase();
        return s !== "converted" && s !== "cancelled" && s !== "rejected";
      }),
    [requisitions],
  );

  const purchasingSummary = useMemo(() => {
    const onOrder = new Map<string, number>();
    let openCount = 0;
    let awaitingConfirmation = 0;
    let late = 0;
    for (const po of purchaseOrders) {
      if (!isOpenPoStatus(po.status) || (po.status ?? "").toLowerCase() === "draft") continue;
      const remaining = sumPoLines(po, "outstanding");
      openCount += 1;
      onOrder.set(po.currency, (onOrder.get(po.currency) ?? 0) + remaining);
      const { confirmedDate, delta } = poDelivery(po);
      if ((delta.daysDiff ?? 0) > 0 || delta.tone === "red") late += 1;
      else if (!confirmedDate && delta.tone === "amber") awaitingConfirmation += 1;
    }
    return { onOrder, openCount, awaitingConfirmation, late };
  }, [purchaseOrders]);

  const inspectPo = (po: PurchaseOrderRecord) => {
    const lines = po.lines ?? [];
    const { requiredDate, confirmedDate, delta } = poDelivery(po);
    const ackMeta = po.vendor_ack_status ? formatVendorAckMeta(po.vendor_ack_status) : null;
    const statusMeta = formatPoStatus(po.status);
    const vendorName = vendorNameById.get(po.vendor_id) ?? po.vendor_id;
    setSelectedId(po.id);
    inspect({
      id: po.id,
      kind: "Purchase Order",
      area: "operations",
      title: `${po.id} · ${vendorName}`,
      status: { label: statusMeta.label, tone: statusMeta.tone },
      deepLink: `bomcad://${activeTenant}/operations/purchasing/${po.id}`,
      sections: [
        {
          title: "Delivery",
          items: [
            { label: "Supplier", value: vendorName },
            { label: "Ordered", value: po.order_date, mono: true },
            { label: "Needed by", value: requiredDate || "—", mono: true },
            ...(!confirmedDate && po.expected_date && po.expected_date !== requiredDate
              ? [{ label: "Expected delivery", value: po.expected_date, mono: true }] : []),
            { label: "Supplier promised", value: confirmedDate || "Not yet", mono: true },
            { label: "Standing", value: delta.label, tone: delta.tone },
            ...(ackMeta ? [{ label: "Supplier reply", value: ackMeta.label, tone: ackMeta.tone }] : []),
            ...(po.carrier || po.tracking_number
              ? [{ label: "Shipment", value: `${po.carrier ?? ""} ${po.tracking_number ?? ""}`.trim(), mono: true }]
              : []),
            { label: "Amount", value: formatMoney(sumPoLines(po), po.currency), mono: true },
          ],
        },
        {
          title: "Lines",
          items: lines.map((l) => {
            const cat = String(l.item_category ?? "stock");
            const charge = [
              l.expense_account ? `account ${l.expense_account}` : "",
              l.cost_center ? `cost center ${l.cost_center}` : "",
              l.work_order_id ? `work order ${l.work_order_id}` : "",
            ]
              .filter(Boolean)
              .join(", ");
            const kind = cat === "non_stock" ? "Non-stock" : cat === "service" ? "Service" : "";
            return {
              label: `${l.description || l.item_id}${kind ? ` (${kind}${charge ? `, ${charge}` : ""})` : ""}`,
              value: `${l.qty_received ?? "0"} of ${l.qty_ordered} ${l.unit} received · ${formatMoney(l.unit_cost, po.currency)} each`,
            };
          }),
        },
      ],
    });
  };

  const sampleParts = useMemo(() => {
    const parts = new Set<string>();
    if (inBrowserSample) {
      const original = initialSampleParts(queryClient, activeTenant);
      for (const item of itemsList) if (!original.has(item.id) && !nonStock(item.kind)) parts.add(item.id);
      for (const movement of movementsQuery.data?.movements ?? []) parts.add(movement.part_id);
    }
    return parts;
  }, [queryClient, activeTenant, itemsList, movementsQuery.data]);
  const movementsList = useMemo<StockMovementDto[]>(() => {
    if (inBrowserSample) {
      const filter = mvtPartFilter.toLowerCase().trim();
      return (movementsQuery.data?.movements ?? []).filter((entry) => entry.part_id.toLowerCase().includes(filter));
    }
    if (isLiveServerConnected) {
      return movementsQuery.data?.movements ?? [];
    }
    return [
      {
        id: "MVT-DEMO-1",
        seq: 1,
        date: "2026-05-14",
        recorded_at: "2026-05-14T08:15:00Z",
        movement_type: "GoodsReceiptPo",
        sap_code: "101",
        part_id: "PRT-MNT-401",
        plant: "US01-01",
        sloc: "FG-A01",
        qty: "18",
        unit: "ea",
        unit_cost: "84.50",
        total_value: "1521.00",
        currency: "USD",
        reference: "PO-4410",
        actor: "shop-buyer",
        reversed: false,
      },
      {
        id: "MVT-DEMO-2",
        seq: 2,
        date: "2026-05-14",
        recorded_at: "2026-05-14T10:30:00Z",
        movement_type: "GoodsIssueToOrder",
        sap_code: "261",
        part_id: "PRT-CVR-402",
        plant: "US01-01",
        sloc: "FG-A04",
        qty: "-12",
        unit: "ea",
        unit_cost: "52.10",
        total_value: "625.20",
        currency: "USD",
        reference: "WO-8821",
        order_id: "WO-8821",
        actor: "shop-lead",
        reversed: false,
      },
    ];
  }, [movementsQuery.data, isLiveServerConnected, mvtPartFilter]);

  // Live HANA special stock rows when connected; sample data offline
  const mmbeRows = useMemo<HanaSpecialStockRow[]>(() => {
    if (!isLiveServerConnected) return BKQ_SPECIAL_STOCK_ROWS;
    const live = hanaSpecialStockQuery.data;
    if (live && Array.isArray(live.buckets)) {
      return (live.buckets as Array<Record<string, unknown>>).map((b, idx) => {
        const matnr = String(b.matnr ?? b.material ?? "");
        return {
          id: String(b.id ?? `live-mmbe-${idx}`),
          sapTable: String(b.sap_table ?? "MARD") as HanaSpecialStockRow["sapTable"],
          specialStockIndicator: String(b.special_stock_indicator ?? b.bucket_kind ?? b.bucket ?? "Own"),
          bucketLabel: String(b.bucket_label ?? b.bucket_kind ?? b.bucket ?? "Stock"),
          plant: String(b.plant ?? ""),
          sloc: String(b.sloc ?? ""),
          material: matnr,
          batchOrOwner: String(b.batch_or_owner ?? b.batch ?? b.partner_or_order_ref ?? "Own"),
          qty: parseDecimal(String(b.qty ?? "0")),
          unit: String(b.unit ?? b.uom ?? "EA"),
          nettableForMrp: Boolean(b.nettable_for_mrp ?? !b.expired),
          glAccount: String(b.gl_account ?? "1300"),
          valuation: String(b.valuation ?? "0.00"),
          expiryDate: b.vfdat ? String(b.vfdat) : undefined,
          expired: Boolean(b.expired),
          qalsLot: b.qals_lot ? String(b.qals_lot) : undefined,
          zzHeatLot: b.zz_heat_lot ? String(b.zz_heat_lot) : undefined,
          note: String(b.note ?? ""),
        };
      });
    }
    return [];
  }, [hanaSpecialStockQuery.data, isLiveServerConnected]);

  const mmbeMaterials = useMemo(
    () => Array.from(new Set(mmbeRows.map((r) => r.material).filter((m) => m.trim().length > 0))).sort(),
    [mmbeRows],
  );
  const expiredMmbeRows = useMemo(() => mmbeRows.filter((r) => r.expired), [mmbeRows]);

  const lquaBins = useMemo<Array<Record<string, unknown>>>(() => {
    const raw = (hanaWmPmQmQuery.data ?? {}) as Record<string, unknown>;
    const arr = raw.warehouse_bins ?? raw.lqua;
    return Array.isArray(arr) ? (arr as Array<Record<string, unknown>>) : [];
  }, [hanaWmPmQmQuery.data]);

  const filteredMmbeRows = useMemo(() => {
    if (mmbeFilter === "all") return mmbeRows;
    return mmbeRows.filter((r) => r.material === mmbeFilter);
  }, [mmbeFilter, mmbeRows]);

  const computedUnitCostPerIn = useMemo(() => {
    const len = parseDecimal(rcvLengthIn);
    const total = parseDecimal(rcvBarTotalPrice);
    if (len <= 0) return "0.000000";
    return (total / len).toFixed(6);
  }, [rcvLengthIn, rcvBarTotalPrice]);

  const invalidateInventoryQueries = async () => {
    await Promise.all([
      queryClient.invalidateQueries({ queryKey: ["ops-work-orders", activeTenant] }),
      queryClient.invalidateQueries({ queryKey: ["wo-availability", activeTenant] }),
      queryClient.invalidateQueries({ queryKey: ["ledger-stock", activeTenant] }),
      queryClient.invalidateQueries({ queryKey: ["ledger-movements", activeTenant] }),
      queryClient.invalidateQueries({ queryKey: ["ledger-reconcile", activeTenant] }),
      queryClient.invalidateQueries({ queryKey: ["ledger-remnants", activeTenant] }),
      queryClient.invalidateQueries({ queryKey: ["ops-multi-plant-stock", activeTenant] }),
      queryClient.invalidateQueries({ queryKey: ["sales-order-diagnostics", activeTenant] }),
      queryClient.invalidateQueries({ queryKey: ["sales-orders-readiness", activeTenant] }),
      queryClient.invalidateQueries({ queryKey: ["ops-transfers", activeTenant] }),
      queryClient.invalidateQueries({ queryKey: ["master", activeTenant, "purchase-orders"] }),
      queryClient.invalidateQueries({ queryKey: ["master", activeTenant, "requisitions"] }),
      queryClient.invalidateQueries({ queryKey: ["master", activeTenant, "vendors"] }),
      queryClient.invalidateQueries({ queryKey: ["procure-buyer-queue", activeTenant] }),
      queryClient.invalidateQueries({ queryKey: ["procure-otv-requests", activeTenant] }),
      queryClient.invalidateQueries({ queryKey: ["procure-non-stock-trace", activeTenant] }),
      queryClient.invalidateQueries({ queryKey: ["mrp-md04", activeTenant] }),
      queryClient.invalidateQueries({ queryKey: ["mrp-md07", activeTenant] }),
      queryClient.invalidateQueries({ queryKey: ["mrp-cm25", activeTenant] }),
      queryClient.invalidateQueries({ queryKey: ["overview", activeTenant] }),
    ]);
  };

  // Parsed Buyer Queue, One-Time Vendor, and Multi-Plant Stock views
  const buyerQueueOpenPrs = useMemo<BuyerQueuePrDto[]>(() => {
    const raw = buyerQueueQuery.data?.open_requisitions;
    return Array.isArray(raw) ? (raw as BuyerQueuePrDto[]) : [];
  }, [buyerQueueQuery.data]);

  const buyerQueueOpenPrById = useMemo(() => {
    const map = new Map<string, BuyerQueuePrDto>();
    for (const pr of buyerQueueOpenPrs) {
      map.set(pr.pr_id || pr.id, pr);
    }
    return map;
  }, [buyerQueueOpenPrs]);

  const buyerQueueDraftPos = useMemo<BuyerQueueDraftPoDto[]>(() => {
    const raw = buyerQueueQuery.data?.draft_purchase_orders;
    return Array.isArray(raw) ? (raw as BuyerQueueDraftPoDto[]) : [];
  }, [buyerQueueQuery.data]);

  const buyerQueueSummary = useMemo(() => {
    const raw =
      buyerQueueQuery.data?.summary && typeof buyerQueueQuery.data.summary === "object"
        ? (buyerQueueQuery.data.summary as Record<string, unknown>)
        : {};
    return {
      openPrCount: Number(raw.open_pr_count ?? buyerQueueOpenPrs.length),
      nonStockPrCount: Number(
        raw.non_stock_pr_count ?? buyerQueueOpenPrs.filter((p) => p.is_non_stock).length,
      ),
      draftPoCount: Number(raw.draft_po_count ?? buyerQueueDraftPos.length),
      pendingVendorCount: Number(raw.pending_vendor_count ?? 0),
      totalQueueValue: String(raw.total_queue_value ?? "0"),
    };
  }, [buyerQueueQuery.data, buyerQueueOpenPrs, buyerQueueDraftPos]);

  const otvRequests = useMemo<OneTimeVendorRequestDto[]>(() => {
    const fromList = Array.isArray(otvRequestsQuery.data?.requests)
      ? (otvRequestsQuery.data.requests as OneTimeVendorRequestDto[])
      : [];
    const fromQueue = Array.isArray(buyerQueueQuery.data?.pending_one_time_vendors)
      ? (buyerQueueQuery.data.pending_one_time_vendors as OneTimeVendorRequestDto[])
      : [];
    const byId = new Map<string, OneTimeVendorRequestDto>();
    for (const r of fromQueue) byId.set(r.id, r);
    for (const r of fromList) byId.set(r.id, r);
    const rank = (status: string) =>
      status === "pending" ? 0 : status === "approved" ? 1 : 2;
    return Array.from(byId.values()).sort(
      (a, b) => rank(a.status) - rank(b.status) || b.id.localeCompare(a.id),
    );
  }, [otvRequestsQuery.data, buyerQueueQuery.data]);

  const pendingOtvCount = useMemo(
    () => otvRequests.filter((r) => r.status === "pending").length,
    [otvRequests],
  );

  const filteredOtvRequests = useMemo(() => {
    if (otvStatusFilter === "all") return otvRequests;
    return otvRequests.filter((r) => r.status === otvStatusFilter);
  }, [otvRequests, otvStatusFilter]);

  const filteredMultiPlantParts = useMemo(() => {
    const shown = shelfSearch && new Set(filteredShelfRows.map(row => row.partId));
    return multiPlantParts.filter(p =>
      (!shown || shown.has(p.part_id)) &&
      (p.transfer_recommendations.length > 0 ||
        parseDecimal(p.total_in_transit) > 0 ||
        p.by_plant.some(bp => parseDecimal(bp.net_atp) < 0)));
  }, [multiPlantParts, shelfSearch, filteredShelfRows]);

  const nonStockTraceData = (nonStockTraceQuery.data ?? null) as NonStockTraceDto | null;

  const handleApproveOtv = async (otv: OneTimeVendorRequestDto) => {
    if (!canDecideOtv) return;
    setBusyOtvId(otv.id);
    try {
      const res = await bomcadApi.approveOneTimeVendorRequest(activeTenant, otv.id, {
        company: activeCompany,
      });
      await invalidateInventoryQueries();
      const vendor =
        res.vendor && typeof res.vendor === "object"
          ? (res.vendor as Record<string, unknown>)
          : null;
      const vendorId = String(vendor?.id ?? "OTV");
      const updatedPrId = res.updated_pr_id ? String(res.updated_pr_id) : otv.linked_pr_id ?? "";
      pushToast({
        tone: "ok",
        title: `Approved One-Time Vendor ${otv.vendor_name}`,
        detail: updatedPrId
          ? `Created vendor ${vendorId} and bound to ${updatedPrId} for PO conversion.`
          : `Created approved vendor ${vendorId}.`,
      });
    } catch (err) {
      reportApiError(`Approve one-time vendor ${otv.id}`, err);
    } finally {
      setBusyOtvId(null);
    }
  };

  const handleRejectOtvSubmit = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!rejectingOtv || !canDecideOtv) return;
    const reason = rejectOtvReason.trim();
    if (!reason) {
      pushToast({ tone: "warn", title: "Enter a rejection reason" });
      return;
    }
    setSubmittingOtvReject(true);
    try {
      await bomcadApi.rejectOneTimeVendorRequest(activeTenant, rejectingOtv.id, { reason });
      await invalidateInventoryQueries();
      pushToast({
        tone: "info",
        title: `Rejected One-Time Vendor ${rejectingOtv.vendor_name}`,
        detail: reason,
      });
      setRejectingOtv(null);
      setRejectOtvReason("");
    } catch (err) {
      reportApiError(`Reject one-time vendor ${rejectingOtv.id}`, err);
    } finally {
      setSubmittingOtvReject(false);
    }
  };

  const resolveDestinationStorageLocation = (toPlantId: string, partId?: string): string | undefined => {
    const targetPlant = toPlantId.trim().toLowerCase();
    if (!targetPlant) return undefined;
    const plantPositions = stockPositions.filter(
      (pos) => pos.plant.trim().toLowerCase() === targetPlant && Boolean(pos.storageLocation.trim()),
    );
    const unrestricted = plantPositions.filter((pos) => pos.bucket === "Unrestricted");
    if (partId) {
      const partKey = partId.trim().toLowerCase();
      const exactPositive = unrestricted.find(
        (pos) => pos.partId.trim().toLowerCase() === partKey && parseDecimal(pos.onHand) > 0,
      );
      if (exactPositive) return exactPositive.storageLocation.trim();
      const exactAny = unrestricted.find((pos) => pos.partId.trim().toLowerCase() === partKey);
      if (exactAny) return exactAny.storageLocation.trim();
    }
    const counts = new Map<string, number>();
    const preferredPool = unrestricted.some((pos) => parseDecimal(pos.onHand) > 0)
      ? unrestricted.filter((pos) => parseDecimal(pos.onHand) > 0)
      : unrestricted;
    for (const pos of preferredPool) {
      const sloc = pos.storageLocation.trim();
      counts.set(sloc, (counts.get(sloc) ?? 0) + 1);
    }
    if (counts.size > 0) {
      return Array.from(counts.entries()).sort((a, b) => b[1] - a[1] || a[0].localeCompare(b[0]))[0][0];
    }
    const nonTransit = plantPositions.find((pos) => pos.bucket !== "InTransit");
    return nonTransit ? nonTransit.storageLocation.trim() : undefined;
  };

  const handleShipShelfTransfer = async (transfer: MultiPlantActiveTransferDto) => {
    if (!caps.can_post_stock) return;
    const transferId = transfer.transfer_id || transfer.sto_id;
    if (!transferId) return;
    const unshippedNum = unshipped(transfer);
    if (unshippedNum <= 0) return;
    const unshippedQty = String(unshippedNum);
    const srcSloc =
      transfer.from_storage_location?.trim() ||
      resolveDestinationStorageLocation(transfer.from_plant_id, transfer.part_id);
    const destSloc =
      transfer.dest_storage_location?.trim() ||
      resolveDestinationStorageLocation(transfer.to_plant_id, transfer.part_id);
    setShippingTransferId(transferId);
    try {
      const res = await bomcadApi.shipTransfer(activeTenant, transferId, {
        company: activeCompany,
        ...(srcSloc ? { from_storage_location: srcSloc } : {}),
        ...(destSloc ? { dest_storage_location: destSloc } : {}),
        qty: unshippedQty,
      });
      setShipment(null);
      await invalidateInventoryQueries();
      const shippedQty = String(res.shipped_qty ?? unshippedQty);
      const resolvedDest = String(res.dest_storage_location ?? destSloc ?? "").trim();
      const mvtId = res.movement_id ? ` · Movement ${String(res.movement_id)}` : "";
      pushToast({
        tone: "ok",
        title: `Shipped Transfer ${transferId}`,
        detail: `${shippedQty} of ${transfer.part_id} shipped${profileConfig.showHanaTabs ? " (SAP 641)" : ""} from ${transfer.from_plant_id}${srcSloc ? ` (${srcSloc})` : ""} to ${transfer.to_plant_id}${resolvedDest ? ` (${resolvedDest})` : ""}${mvtId}.`,
      });
    } catch (err) {
      reportApiError(`Ship transfer ${transferId}`, err);
    } finally {
      setShippingTransferId(null);
    }
  };

  const handleReceiveShelfTransfer = async (transfer: MultiPlantActiveTransferDto) => {
    if (!caps.can_post_stock) return;
    const transferId = transfer.transfer_id || transfer.sto_id;
    if (!transferId) return;
    const inTransitNum = parseDecimal(transfer.qty_in_transit);
    if (inTransitNum <= 0) return;
    const receiveQty = String(inTransitNum);
    const destSloc =
      transfer.dest_storage_location?.trim() ||
      resolveDestinationStorageLocation(transfer.to_plant_id, transfer.part_id);
    setReceivingTransferId(transferId);
    try {
      const res = await bomcadApi.receiveTransfer(activeTenant, transferId, {
        company: activeCompany,
        ...(destSloc ? { dest_storage_location: destSloc, storage_location: destSloc } : {}),
        qty: receiveQty,
      });
      await invalidateInventoryQueries();
      const mvtId = res.movement_id ? ` · Movement ${String(res.movement_id)}` : "";
      pushToast({
        tone: "ok",
        title: `Received Transfer ${transferId}`,
        detail: `${receiveQty} of ${transfer.part_id} received into ${transfer.to_plant_id}${destSloc ? ` (${destSloc})` : ""}${mvtId}.`,
      });
    } catch (err) {
      reportApiError(`Receive transfer ${transferId}`, err);
    } finally {
      setReceivingTransferId(null);
    }
  };

  const handleManualTransferSubmit = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!manualTransferPartId.trim() || !manualTransferFromPlant || !manualTransferToPlant) {
      pushToast({ tone: "warn", title: "Choose a part, source plant, and destination plant" });
      return;
    }
    if (transferExceedsStock) return;
    if (manualTransferFromPlant === manualTransferToPlant) {
      pushToast({ tone: "warn", title: "Source and destination plants must be different" });
      return;
    }
    requestTransfer({
      partId: manualTransferPartId.trim(),
      fromPlantId: manualTransferFromPlant,
      toPlantId: manualTransferToPlant,
      qty: manualTransferQty,
      destination: resolveDestinationStorageLocation(manualTransferToPlant, manualTransferPartId.trim()),
      notes: manualTransferNotes,
    }, () => setManualTransferOpen(false));
  };

  const receiptParts = inBrowserSample ? shelfRows.filter((r) => sampleParts.has(r.partId)) : shelfRows;
  const chooseMovementPart = (part?: ShelfPartRow, selectedPlant?: string) => {
    setMvtPartId(part?.partId ?? "");
    setMvtUnit(part?.unit ?? "ea");
    setMvtUnitCost(part && parseDecimal(part.unitCost) > 0 ? part.unitCost : "");
    const unrestricted = part?.positions.filter((p) => p.bucket === "Unrestricted") ?? [];
    const stocked = unrestricted.filter(p => parseDecimal(p.onHand) > 0);
    const locations = stocked.length ? stocked : unrestricted;
    const plants = new Set(locations.map((p) => p.plant));
    const plant = selectedPlant || shelfPlantFilter || (plants.size === 1 ? [...plants][0]
      : availableShelfPlants.length <= 1 ? defaultPlantId : "");
    const bins = new Set(locations.filter((p) => p.plant === plant).map((p) => p.storageLocation));
    setMvtPlant(plant);
    setMvtSloc(bins.size === 1 ? [...bins][0] : bins.size ? "" : "MAIN");
    setMvtLotId("");
  };

  const openQuickMovementModal = (mode: "full" | "receive", part?: ShelfPartRow) => {
    setMovementQuickMode(mode);
    setMvtType("101");
    chooseMovementPart(part ?? (mode === "receive" && receiptParts.length === 1 ? receiptParts[0] : undefined),
      mode === "full" ? shelfPlantFilter || defaultPlantId : undefined);
    setMvtQty("");
    setMvtVendorId("");
    setMvtServiceFee("");
    setMvtOrderId("");
    setMvtReference(mode === "receive" ? "RCV-SHELF" : "");
    setMvtReason("");
    setMovementDrawerOpen(true);
  };

  const openNewPoModal = (prefillPart?: ShelfPartRow) => {
    const defaultExpected = addDaysIso(todayIsoDate(), 7);
    const suggestedQty = prefillPart
      ? Math.max(
          1,
          prefillPart.reorderPoint > prefillPart.available
            ? Math.ceil(prefillPart.reorderPoint * 2 - prefillPart.available)
            : 10,
        )
      : 10;
    setNewPoId(`PO-${new Date().getFullYear()}-${String(Date.now()).slice(-4)}`);
    const matchedItem = prefillPart
      ? itemsList.find((it) => it.id === prefillPart.partId || it.sku === prefillPart.partId)
      : undefined;
    const prefVendor = matchedItem?.plant_mrp
      ? Object.values(matchedItem.plant_mrp).find((m) => m.preferred_vendor_id?.trim())?.preferred_vendor_id?.trim()
      : undefined;
    setNewPoVendorId(prefVendor || vendorsList[0]?.id || "");
    setNewPoPlantId(shelfPlantFilter || defaultPlantId);
    setNewPoStatus(canApprovePo ? "issued" : "draft");
    setNewPoExpectedDate(defaultExpected);
    setNeedsMissingPrefillHydration(false);
    setNewPoLines([
      prefillPart
        ? {
            item_category: "stock",
            item_id: prefillPart.partId,
            description: prefillPart.name,
            qty_ordered: String(suggestedQty),
            unit: prefillPart.unit || "ea",
            unit_cost: parseDecimal(prefillPart.unitCost) > 0 ? prefillPart.unitCost : "0.00",
            expense_account: "6320",
            cost_center: "",
            work_order_id: "",
            vendor_promise_date: defaultExpected,
          }
        : createEmptyPoLine(defaultExpected),
    ]);
    setNewPoOpen(true);
  };

  const openShelfMm02 = (row: ShelfPartRow) => {
    const entry = itemEntryById.get(row.partId);
    if (entry) {
      setMm02Modal({
        open: true,
        row: {
          id: entry.id,
          code: entry.data.sku || entry.id,
          name: entry.data.name || entry.id,
          version: entry.version,
          rawData: entry.data as unknown as Record<string, unknown>,
        },
      });
      return;
    }
    const fallbackItem = itemsList.find((it) => it.id === row.partId || it.sku === row.partId);
    setMm02Modal({
      open: true,
      row: {
        id: row.partId,
        code: row.sku || row.partId,
        name: row.name || row.partId,
        version: 1,
        rawData: fallbackItem
          ? (fallbackItem as unknown as Record<string, unknown>)
          : {
              id: row.partId,
              company: activeCompany,
              sku: row.sku || row.partId,
              name: row.name,
              kind: "purchased",
              base_unit: row.unit || "ea",
              standard_unit_cost_6dp: row.unitCost || "0.000000",
              default_sell_price: "0.00",
            },
      },
    });
  };

  const handleSubmitShelfMm02 = async (payload: Record<string, unknown>, _mode: "create" | "edit") => {
    const target = mm02Modal.row;
    if (!target) return;
    if (isLiveServerConnected) {
      try {
        const entry = itemEntryById.get(target.id);
        if (entry) {
          await bomcadApi.updateMaster(activeTenant, "items", entry.id, entry.version, payload);
        } else {
          await bomcadApi.createMaster(activeTenant, "items", payload);
        }
        await Promise.all([
          queryClient.invalidateQueries({ queryKey: ["master", activeTenant, "items"] }),
          invalidateInventoryQueries(),
        ]);
        pushToast({
          tone: "ok",
          title: `Saved Material Master${profileConfig.showHanaTabs ? " (MM02)" : ""} for ${target.id}`,
          detail: "MRP and purchasing settings updated across planning and inventory.",
        });
        setMm02Modal({ open: false, row: null });
      } catch (err) {
        reportApiError(`Save Material Master ${target.id}`, err);
        throw err;
      }
      return;
    }
    pushToast({
      tone: "ok",
      title: `Saved Material Master${profileConfig.showHanaTabs ? " (MM02)" : ""} for ${target.id}`,
      detail: "Material master settings updated.",
    });
    setMm02Modal({ open: false, row: null });
  };

  const openEditPoLineModal = (po: PurchaseOrderRecord) => {
    setEditingPoLinesPo(po);
    setEditPoLineDrafts(
      (po.lines ?? []).map((l) => ({
        line_no: l.line_no,
        item_id: l.item_id,
        description: l.description || l.item_id,
        unit: l.unit || "ea",
        item_category: String(l.item_category ?? "stock"),
        qty_ordered: String(l.qty_ordered ?? "1"),
        qty_received: String(l.qty_received ?? "0"),
        unit_cost: String(l.unit_cost ?? "0.00"),
        cost_center: String(l.cost_center ?? ""),
        work_order_id: String(l.work_order_id ?? ""),
      })),
    );
  };

  const handleSaveEditPoLines = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!editingPoLinesPo) return;
    setSubmittingEditPoLines(true);
    try {
      if (isLiveServerConnected) {
        for (const draft of editPoLineDrafts) {
          const qtyNum = parseDecimal(draft.qty_ordered);
          const recNum = parseDecimal(draft.qty_received);
          const costNum = Math.max(0, parseDecimal(draft.unit_cost));
          if (qtyNum <= 0) {
            pushToast({ tone: "error", title: `Line #${draft.line_no} quantity must be positive` });
            setSubmittingEditPoLines(false);
            return;
          }
          const payload: Record<string, unknown> = {
            company: activeCompany,
            qty_ordered: String(qtyNum),
            cost_center: draft.cost_center.trim(),
            work_order_id: draft.work_order_id.trim(),
          };
          if (recNum <= 0) {
            payload.unit_cost = costNum.toFixed(6).replace(/0+$/, "").replace(/\.$/, ".00");
          }
          await bomcadApi.patchPurchaseOrderLine(
            activeTenant,
            editingPoLinesPo.id,
            draft.line_no,
            payload,
          );
        }
        await invalidateInventoryQueries();
      } else {
        setPreviewPos((prev) =>
          prev.map((po) =>
            po.id === editingPoLinesPo.id
              ? {
                  ...po,
                  lines: po.lines.map((l) => {
                    const d = editPoLineDrafts.find((x) => x.line_no === l.line_no);
                    if (!d) return l;
                    return {
                      ...l,
                      qty_ordered: String(Math.max(1, parseDecimal(d.qty_ordered))),
                      unit_cost: parseDecimal(d.qty_received) <= 0 ? d.unit_cost : l.unit_cost,
                      cost_center: d.cost_center.trim() || undefined,
                      work_order_id: d.work_order_id.trim() || undefined,
                    };
                  }),
                }
              : po,
          ),
        );
      }
      pushToast({
        tone: "ok",
        title: `Updated lines on Purchase Order ${editingPoLinesPo.id}`,
        detail: `${countOf(editPoLineDrafts.length, "line")} saved.`,
      });
      setEditingPoLinesPo(null);
    } catch (err) {
      reportApiError(`Edit lines on ${editingPoLinesPo.id}`, err);
    } finally {
      setSubmittingEditPoLines(false);
    }
  };

  const openReceivePoModal = (po: PurchaseOrderRecord) => {
    const initialQtys: Record<number, string> = {};
    for (const line of po.lines ?? []) {
      const remaining = Math.max(0, parseDecimal(line.qty_ordered) - parseDecimal(line.qty_received ?? "0"));
      initialQtys[line.line_no] = remaining > 0 ? String(remaining) : "0";
    }
    setReceivingPo(po);
    setReceivePoQtys(initialQtys);
    setReceivePoSloc("MAIN");
    setReceivePoNote("");
  };

  // Handlers
  const handleCreatePurchaseOrder = async (e: React.FormEvent) => {
    e.preventDefault();
    const vendorId = newPoVendorId.trim();
    if (!vendorId) {
      pushToast({ tone: "error", title: "Please choose or enter a supplier" });
      return;
    }
    const builtLines: PoLineRecord[] = newPoLines
      .filter((l) => l.item_id.trim().length > 0 || l.description.trim().length > 0)
      .map((l, idx) => {
        const itemId =
          l.item_id.trim() ||
          `${l.item_category === "service" ? "SVC" : "NS"}-${String(idx + 1).padStart(2, "0")}`;
        const qty = Math.max(0, parseDecimal(l.qty_ordered));
        const unitCost = Math.max(0, parseDecimal(l.unit_cost));
        const isExpense = l.item_category === "non_stock" || l.item_category === "service";
        return {
          line_no: (idx + 1) * 10,
          item_id: itemId,
          description: l.description.trim() || itemId,
          qty_ordered: qty > 0 ? String(qty) : "1",
          qty_received: "0",
          unit: (l.unit || "ea").toLowerCase(),
          unit_cost: unitCost.toFixed(2),
          require_mtr_cert: false,
          item_category: l.item_category,
          ...(isExpense && l.expense_account.trim() ? { expense_account: l.expense_account.trim() } : {}),
          ...(isExpense && l.cost_center.trim() ? { cost_center: l.cost_center.trim() } : {}),
          ...(isExpense && l.work_order_id.trim() ? { work_order_id: l.work_order_id.trim() } : {}),
          ...(newPoExpectedDate.trim() ? { required_date: newPoExpectedDate.trim() } : {}),
          ...(l.vendor_promise_date.trim() ? { vendor_promise_date: l.vendor_promise_date.trim() } : {}),
        };
      });

    if (builtLines.length === 0) {
      pushToast({ tone: "error", title: "Add at least one line item to the purchase order" });
      return;
    }

    const poId = newPoId.trim() || `PO-${new Date().getFullYear()}-${String(Date.now()).slice(-4)}`;
    const resolvedStatus: "draft" | "issued" = canApprovePo ? newPoStatus : "draft";
    const payload: Record<string, unknown> = {
      id: poId,
      company: activeCompany,
      plant_id: newPoPlantId.trim() || shelfPlantFilter || defaultPlantId,
      vendor_id: vendorId,
      order_date: todayIsoDate(),
      expected_date: newPoExpectedDate.trim() || undefined,
      required_date: newPoExpectedDate.trim() || undefined,
      currency: derivedNewPoCurrency,
      is_subcontract: false,
      status: resolvedStatus,
      lines: builtLines,
    };

    setSubmittingPo(true);
    try {
      if (isLiveServerConnected) {
        await bomcadApi.createProcurePurchaseOrder(activeTenant, payload);
        await invalidateInventoryQueries();
      } else {
        setPreviewPos((prev) => [payload as unknown as PurchaseOrderRecord, ...prev]);
      }
      pushToast({
        tone: "ok",
        title:
          resolvedStatus === "draft"
            ? `Created Draft Purchase Order ${poId}`
            : `Issued Purchase Order ${poId}`,
        detail: `${countOf(builtLines.length, "line")} for ${vendorNameById.get(vendorId) ?? vendorId} (${formatStatusLabel(resolvedStatus)}).`,
      });
      setNewPoOpen(false);
    } catch (err) {
      reportApiError("Create Purchase Order", err);
    } finally {
      setSubmittingPo(false);
    }
  };

  const openBuildWoModal = (row: ShelfPartRow) => {
    const suggestedQty = Math.max(1, Math.ceil(Math.max(row.reorderPoint - row.available, 10)));
    setBuildWoPart(row);
    setBuildWoQty(String(suggestedQty));
    setBuildWoPlantId(shelfPlantFilter || row.plantBreakdown[0]?.plant || defaultPlantId);
    setBuildWoDueDate(addDaysIso(todayIsoDate(), 7));
    setBuildWoAutoRelease(false);
  };

  const handleCreateWorkOrderFromShelf = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!buildWoPart) return;
    const qtyNum = parseDecimal(buildWoQty);
    if (qtyNum <= 0) {
      pushToast({ tone: "error", title: "Work order quantity must be greater than zero" });
      return;
    }
    setSubmittingBuildWo(true);
    try {
      if (isLiveServerConnected) {
        const selectedItem = itemsList.find((it) => it.id === buildWoPart.partId);
        const resolvedRevision = selectedItem ? resolveItemRevision(selectedItem) : buildWoPart.revision || "A";
        const res = await bomcadApi.createWorkOrder(activeTenant, {
          company: activeCompany,
          plant_id: buildWoPlantId.trim() || defaultPlantId,
          item_id: buildWoPart.partId,
          revision: resolvedRevision,
          qty_ordered: String(qtyNum),
          start_date: todayIsoDate(),
          due_date: buildWoDueDate || addDaysIso(todayIsoDate(), 7),
          auto_release: buildWoAutoRelease,
        });
        await queryClient.invalidateQueries({ queryKey: ["master", activeTenant, "work-orders"] });
        await invalidateInventoryQueries();
        const rec = res.record as Record<string, unknown> | undefined;
        const wo = res.work_order as Record<string, unknown> | undefined;
        const createdId = String(
          rec?.id ??
            wo?.id ??
            (res as Record<string, unknown>).id ??
            (res as Record<string, unknown>).work_order_id ??
            "",
        );
        const createdStatusRaw = String(
          rec?.status ?? wo?.status ?? (buildWoAutoRelease ? "released" : "planned"),
        )
          .trim()
          .toLowerCase();
        const isCreatedReleased = createdStatusRaw === "released";
        pushToast({
          tone: "ok",
          title: `Created ${isCreatedReleased ? "Released" : "Planned"} Work Order ${createdId || buildWoPart.partId}`,
          detail: isCreatedReleased
            ? `Released ${qtyNum} ${buildWoPart.unit} of ${buildWoPart.partId} at ${buildWoPlantId || defaultPlantId}.`
            : `Planned ${qtyNum} ${buildWoPart.unit} of ${buildWoPart.partId} at ${buildWoPlantId || defaultPlantId}. Release it from Work Orders & Shop once the parts are in.`,
        });
      } else {
        pushToast({
          tone: "ok",
          title: `Created ${buildWoAutoRelease ? "Released" : "Planned"} Work Order for ${buildWoPart.partId}`,
          detail: `${qtyNum} ${buildWoPart.unit} due ${buildWoDueDate}.`,
        });
      }
      setBuildWoPart(null);
    } catch (err) {
      if (
        isLiveServerConnected &&
        buildWoAutoRelease &&
        err instanceof BomcadApiError &&
        (err.status === 409 || err.code === "MISSING_PARTS")
      ) {
        await queryClient.invalidateQueries({ queryKey: ["master", activeTenant, "work-orders"] });
        await invalidateInventoryQueries();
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
        if (shortageWoId) {
          pushToast({
            tone: "warn",
            title: `Planned work order ${shortageWoId}`,
            detail:
              err.message ||
              "Component shortages blocked immediate release. Open Shop Floor to review missing parts and release.",
          });
          setBuildWoPart(null);
        } else {
          setBuildWoAutoRelease(false);
          pushToast({
            tone: "warn",
            title: "Immediate release blocked by missing parts",
            detail:
              err.message ||
              "Leave immediate release unchecked to stage this work order as Planned and review shortages on Shop Floor.",
          });
        }
        return;
      }
      reportApiError(`Create Work Order for ${buildWoPart.partId}`, err);
    } finally {
      setSubmittingBuildWo(false);
    }
  };

  const handleReceivePoSubmit = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!receivingPo) return;
    const linesToReceive = (receivingPo.lines ?? [])
      .map((line) => ({
        po_line_no: line.line_no,
        quantity_received: receivePoQtys[line.line_no] ?? "0",
      }))
      .filter((l) => parseDecimal(l.quantity_received) > 0);

    if (linesToReceive.length === 0) {
      pushToast({ tone: "error", title: "Enter a positive quantity on at least one line to receive" });
      return;
    }

    setSubmittingPoReceive(true);
    try {
      if (isLiveServerConnected) {
        const res = await bomcadApi.receivePurchaseOrder(activeTenant, receivingPo.id, {
          company: activeCompany,
          posting_date: todayIsoDate(),
          storage_location: receivePoSloc.trim() || "MAIN",
          delivery_note: receivePoNote.trim() || undefined,
          lines: linesToReceive,
        });
        await invalidateInventoryQueries();
        const nonStockExpensed = Boolean(res.non_stock_expensed);
        const resWipMap =
          res.work_order_wip_charged && typeof res.work_order_wip_charged === "object"
            ? (res.work_order_wip_charged as Record<string, unknown>)
            : null;
        const wipWoIdsFromRes = resWipMap ? Object.keys(resWipMap).filter((k) => k.trim().length > 0) : [];
        const receivedLineNos = new Set(linesToReceive.map((l) => l.po_line_no));
        const wipWoIdsFromLines = Array.from(
          new Set(
            (receivingPo.lines ?? [])
              .filter((l) => {
                if (!receivedLineNos.has(l.line_no)) return false;
                const cat = String(l.item_category ?? "stock").toLowerCase();
                return (cat === "non_stock" || cat === "service") && Boolean(l.work_order_id?.trim());
              })
              .map((l) => l.work_order_id!.trim()),
          ),
        );
        const wipWoIds = wipWoIdsFromRes.length > 0 ? wipWoIdsFromRes : wipWoIdsFromLines;
        const glEntries = Array.isArray(res.non_stock_gl_entries)
          ? (res.non_stock_gl_entries as Array<Record<string, unknown>>)
          : [];
        const glIds = glEntries
          .map((g) => String(g.journal_entry_id ?? g.id ?? "").trim())
          .filter(Boolean);
        pushToast({
          tone: "ok",
          title:
            wipWoIds.length > 0
              ? `Received & posted directly to Work Order ${wipWoIds.join(", ")} WIP (1310)`
              : nonStockExpensed
                ? `Received ${receivingPo.id} — Non-stock expensed directly`
                : `Received ${receivingPo.id} into shelf stock`,
          detail:
            wipWoIds.length > 0
              ? `Direct material/service cost charged to Work Order ${wipWoIds.join(", ")} WIP (1310)${glIds.length > 0 ? ` (${glIds.join(", ")})` : ""} with no shelf inventory added.`
              : nonStockExpensed
                ? `Expense posted directly to books${glIds.length > 0 ? ` (${glIds.join(", ")})` : ""} with no shelf inventory added.`
                : `${countOf(linesToReceive.length, "line")} added to available inventory.`,
        });
      } else {
        const receivedLineNos = new Set(linesToReceive.map((l) => l.po_line_no));
        const wipWoIds = Array.from(
          new Set(
            (receivingPo.lines ?? [])
              .filter((l) => {
                if (!receivedLineNos.has(l.line_no)) return false;
                const cat = String(l.item_category ?? "stock").toLowerCase();
                return (cat === "non_stock" || cat === "service") && Boolean(l.work_order_id?.trim());
              })
              .map((l) => l.work_order_id!.trim()),
          ),
        );
        const hasNonStock = (receivingPo.lines ?? []).some((l) => {
          const cat = String(l.item_category ?? "stock").toLowerCase();
          return cat === "non_stock" || cat === "service";
        });
        setPreviewPos((prev) =>
          prev.map((po) =>
            po.id === receivingPo.id
              ? {
                  ...po,
                  status: "received",
                  lines: po.lines.map((l) => ({
                    ...l,
                    qty_received: l.qty_ordered,
                  })),
                }
              : po,
          ),
        );
        pushToast({
          tone: "ok",
          title:
            wipWoIds.length > 0
              ? `Received & posted directly to Work Order ${wipWoIds.join(", ")} WIP (1310)`
              : hasNonStock
                ? `Received ${receivingPo.id} — Non-stock expensed directly`
                : `Received ${receivingPo.id} into shelf stock`,
        });
      }
      setReceivingPo(null);
    } catch (err) {
      reportApiError(`Receive ${receivingPo.id}`, err);
    } finally {
      setSubmittingPoReceive(false);
    }
  };

  const handleIssuePo = async (po: PurchaseOrderRecord) => {
    setIssuingPoId(po.id);
    try {
      if (isLiveServerConnected) {
        await bomcadApi.issuePurchaseOrder(activeTenant, po.id, { company: activeCompany });
        await invalidateInventoryQueries();
      } else {
        setPreviewPos((prev) =>
          prev.map((item) => (item.id === po.id ? { ...item, status: "issued" } : item)),
        );
      }
      pushToast({
        tone: "ok",
        title: `Issued Purchase Order ${po.id}`,
        detail: "Order is now open and included in planning supply schedules.",
      });
    } catch (err) {
      reportApiError(`Issue ${po.id}`, err);
    } finally {
      setIssuingPoId(null);
    }
  };

  const receivingPlant = (po: PurchaseOrderRecord) => {
    const stored = plantsQuery.data?.items.find(record =>
      !record.archived && record.data.company === activeCompany && record.data.plant_id === po.plant_id);
    if (stored) return stored;
    const country = companiesQuery.data?.items.find(c => c.data.company_code === activeCompany)?.data.country_iso2 || "US";
    return { id: po.plant_id, data: {
      company: activeCompany, plant_id: po.plant_id, name: po.plant_id, country_iso2: country,
      calendar_code: country + "_STD", timezone: Intl.DateTimeFormat().resolvedOptions().timeZone,
      address: undefined,
    } };
  };
  const deliveryPlant = deliveryOrder && receivingPlant(deliveryOrder);

  const handleDownloadPoPdf = async (po: PurchaseOrderRecord, addressSaved = false) => {
    if (!isLiveServerConnected) {
      pushToast({
        tone: "info",
        title: `Purchase Order PDF preview for ${po.id}`,
        detail: "Connect to your workspace to download a branded supplier PO PDF.",
      });
      return;
    }
    const plant = receivingPlant(po);
    const address = plant?.data.address;
    if (!addressSaved && plant && (!address?.street?.trim() || !address?.city?.trim())) {
      setDeliveryOrder(po);
      return;
    }
    setDownloadingPdfPoId(po.id);
    try {
      const { blob, filename } = await bomcadApi.downloadPurchaseOrderPdf(activeTenant, {
        po_id: po.id,
        company: activeCompany,
      });
      triggerBlobDownload(blob, filename || `${po.id}.pdf`);
      pushToast({ tone: "ok", title: `Downloaded PDF for ${po.id}` });
    } catch (err) {
      reportApiError(`Download PDF for ${po.id}`, err);
    } finally {
      setDownloadingPdfPoId(null);
    }
  };

  const handleCancelPoSubmit = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!cancellingPo) return;
    setSubmittingPoCancel(true);
    try {
      if (isLiveServerConnected) {
        await bomcadApi.cancelPurchaseOrder(activeTenant, cancellingPo.id, {
          company: activeCompany,
          reason: cancelPoReason.trim() || "Cancelled by buyer",
        });
        await invalidateInventoryQueries();
      } else {
        setPreviewPos((prev) =>
          prev.map((po) => (po.id === cancellingPo.id ? { ...po, status: "cancelled" } : po)),
        );
      }
      pushToast({ tone: "info", title: `Cancelled Purchase Order ${cancellingPo.id}` });
      setCancellingPo(null);
    } catch (err) {
      reportApiError(`Cancel ${cancellingPo.id}`, err);
    } finally {
      setSubmittingPoCancel(false);
    }
  };

  const requisitionVendor = (req: ExtendedRequisitionRecord) =>
    req.preferred_vendor_id?.trim() || reqVendorOverride[req.id]?.trim() || "";

  const supplierForRequest = (req: ExtendedRequisitionRecord) => {
    const pending = buyerQueueOpenPrById.get(req.id)?.pending_one_time_vendor_request_id;
    const supplier = otvRequests.find((r) =>
      r.status === "pending" && (r.id === pending || r.linked_pr_id === req.id),
    );
    if (supplier || pending) {
      return (
        <div>
          {supplier?.vendor_name}
          <div style={{ color: "var(--warn-ink)" }}>Awaiting supplier approval</div>
        </div>
      );
    }
    if (req.preferred_vendor_id) {
      return vendorNameById.get(req.preferred_vendor_id) ?? req.preferred_vendor_id;
    }
    const field = {
      "aria-label": `Supplier for ${req.id}`,
      value: requisitionVendor(req),
      onChange: (e: React.ChangeEvent<HTMLInputElement | HTMLSelectElement>) => {
        const id = e.target.value;
        setReqVendorOverride((prev) => ({ ...prev, [req.id]: id }));
      },
    };
    return vendorsList.length > 0 ? (
      <select className="select inline-select" {...field}>
        <option value="">Choose supplier</option>
        {vendorsList.map((v) => <option key={v.id} value={v.id}>{v.name}</option>)}
      </select>
    ) : (
      <input className="input" placeholder="Supplier" {...field} />
    );
  };

  const handleConvertReqToPo = async (req: ExtendedRequisitionRecord) => {
    const resolvedVendor = requisitionVendor(req);
    if (!resolvedVendor) {
      pushToast({ tone: "error", title: "Choose a supplier before converting this requisition to a PO" });
      return;
    }
    const vendorCurrency =
      req.currency?.trim().toUpperCase() ||
      vendorsList.find((v) => v.id === resolvedVendor)?.currency?.trim().toUpperCase() ||
      companyCurrency ||
      "USD";
    setConvertingReqId(req.id);
    try {
      if (isLiveServerConnected) {
        const res = await bomcadApi.convertSingleRequisitionToPo(activeTenant, req.id, {
          company: activeCompany,
          vendor_id: resolvedVendor,
          order_date: todayIsoDate(),
          expected_date: req.needed_date || addDaysIso(todayIsoDate(), 7),
          currency: vendorCurrency,
        });
        await invalidateInventoryQueries();
        const createdPoId = String(
          (res.purchase_order as Record<string, unknown> | undefined)?.id ?? res.po_id ?? "",
        );
        pushToast({
          tone: "ok",
          title: `Converted ${req.id} to Purchase Order${createdPoId ? ` ${createdPoId}` : ""}`,
          detail: `${req.qty} ${req.unit} of ${req.description || req.item_id} ordered from ${vendorNameById.get(resolvedVendor) ?? resolvedVendor}.`,
        });
      } else {
        const poId = `PO-2026-${String(Date.now()).slice(-4)}`;
        const matchedItem = itemsList.find((it) => it.id === req.item_id || it.sku === req.item_id);
        const resolvedUnitCost =
          req.estimated_unit_cost && parseDecimal(req.estimated_unit_cost) > 0
            ? req.estimated_unit_cost
            : matchedItem && parseDecimal(matchedItem.standard_unit_cost_6dp) > 0
              ? matchedItem.standard_unit_cost_6dp
              : "11.40";
        setPreviewReqs((prev) =>
          prev.map((r) => (r.id === req.id ? { ...r, status: "converted", converted_po_id: poId } : r)),
        );
        setPreviewPos((prev) => [
          {
            id: poId,
            company: activeCompany,
            plant_id: req.plant_id,
            vendor_id: resolvedVendor,
            order_date: todayIsoDate(),
            expected_date: req.needed_date,
            required_date: req.needed_date,
            currency: vendorCurrency,
            status: "issued",
            lines: [
              {
                line_no: 10,
                item_id: req.item_id,
                description: req.description || req.item_id,
                qty_ordered: req.qty,
                qty_received: "0",
                unit: req.unit,
                unit_cost: resolvedUnitCost,
                item_category: req.item_category || "stock",
                expense_account: req.expense_account,
                cost_center: req.cost_center,
                work_order_id: req.work_order_id,
              },
            ],
          },
          ...prev,
        ]);
        pushToast({ tone: "ok", title: `Converted ${req.id} to Purchase Order ${poId}` });
      }
    } catch (err) {
      reportApiError(`Convert requisition ${req.id}`, err);
    } finally {
      setConvertingReqId(null);
    }
  };

  const handleCutRemnant = async (rem: BarRemnantRow) => {
    const cut = parseDecimal(cutLengthIn);
    const kerf = Math.max(0, parseDecimal(sawKerfOverrideIn || rem.sawKerfIn));
    const blankCount = Math.max(1, Number.parseInt(cutBlankCount, 10) || 1);
    const current = parseDecimal(rem.remainingIn);
    const totalConsume = blankCount * (cut + kerf);

    if (rem.status === "Consumed" || rem.status === "ScrappedStub" || current <= 0) {
      pushToast({ tone: "error", title: `${rem.id} has no remaining usable length to cut` });
      return;
    }
    if (cut <= 0 || cut > current) {
      pushToast({ tone: "error", title: "Cut length must be greater than 0 and not exceed remaining bar length" });
      return;
    }
    const orderId = cutOrderId.trim();
    if (isLiveServerConnected && !orderId) {
      pushToast({ tone: "error", title: "Work Order ID is required to issue a bar-stock saw cut" });
      return;
    }

    if (isLiveServerConnected) {
      try {
        const res = await bomcadApi.cutRemnant(activeTenant, {
          company: activeCompany,
          remnant_id: rem.id,
          order_id: orderId,
          blank_count: blankCount,
          blank_length_in: cut.toFixed(6),
          saw_kerf_override_in: kerf.toFixed(6),
        });
        await Promise.all([
          invalidateInventoryQueries(),
          queryClient.invalidateQueries({ queryKey: ["wo-costing", activeTenant, orderId] }),
        ]);
        const remOut = (res.remnant ?? {}) as Record<string, unknown>;
        const nextLen = String(remOut.remaining_length_in ?? Math.max(0, current - totalConsume).toFixed(6));
        pushToast({
          tone: "ok",
          title: `Cut ${blankCount} × ${cut.toFixed(3)} in (+${kerf.toFixed(3)} in kerf) from ${rem.id}`,
          detail: `Order ${orderId} · Remaining drop: ${nextLen} in (Heat ${rem.heatLot}).`,
        });
      } catch (err) {
        reportApiError(`Cut remnant ${rem.id}`, err);
      }
      return;
    }

    const nextNum = Math.max(0, current - totalConsume);
    const nextLen = nextNum.toFixed(6);
    setPreviewRemnants((prev) =>
      prev.map((r) =>
        r.id === rem.id ? { ...r, remainingIn: nextLen, status: nextNum <= 0 ? "Consumed" : r.status } : r,
      ),
    );
    pushToast({
      tone: "ok",
      title: `Cut ${cut.toFixed(3)} in (+${kerf.toFixed(3)} in kerf) from ${rem.id}`,
      detail: `Remaining drop: ${nextLen} in (Heat ${rem.heatLot}).`,
    });
  };

  const handleReceiveBarStock = async (e: React.FormEvent) => {
    e.preventDefault();
    const len = parseDecimal(rcvLengthIn);
    if (len <= 0) {
      pushToast({ tone: "error", title: "Original bar length must be greater than 0" });
      return;
    }
    let crossSection: Record<string, unknown>;
    if (rcvShape === "round") crossSection = { shape: "round", diameter_in: rcvDim1 || "2.000" };
    else if (rcvShape === "rectangle") {
      crossSection = { shape: "rectangle", width_in: rcvDim1 || "2.500", thickness_in: rcvDim2 || "4.000" };
    } else if (rcvShape === "square") crossSection = { shape: "square", side_in: rcvDim1 || "2.000" };
    else if (rcvShape === "hex") crossSection = { shape: "hex", across_flats_in: rcvDim1 || "1.500" };
    else crossSection = { shape: "tube", od_in: rcvDim1 || "2.500", wall_in: rcvDim2 || "0.250" };

    const remId = rcvRemnantId.trim() || `REM-${Date.now().toString().slice(-6)}`;
    setSubmittingReceive(true);
    try {
      let resolvedMtrId = rcvMtrAttachmentId.trim() || undefined;
      if (isLiveServerConnected && rcvMtrFile) {
        const b64 = await fileToBase64(rcvMtrFile);
        const uploaded = await bomcadApi.uploadTenantFile(activeTenant, {
          filename: rcvMtrFile.name,
          mime_type: rcvMtrFile.type || "application/pdf",
          content_base64: b64,
          linked_entity_kind: "remnant",
          linked_entity_id: remId,
        });
        resolvedMtrId = uploaded.file_id;
      }

      if (isLiveServerConnected) {
        await bomcadApi.receiveRemnant(activeTenant, {
          remnant_id: remId,
          company: activeCompany,
          part_id: rcvPartId.trim() || "BAR-RAW",
          alloy: rcvAlloy.trim() || "6061-T6",
          cross_section: crossSection,
          original_length_in: len.toFixed(6),
          min_usable_length_in: parseDecimal(rcvMinUsableIn).toFixed(6),
          saw_kerf_in: parseDecimal(rcvKerfIn).toFixed(6),
          unit_cost_per_in: computedUnitCostPerIn,
          heat_number: rcvHeatNumber.trim() || "HT-UNKNOWN",
          dfars_melt_country: rcvMeltCountry.trim() || undefined,
          mtr_attachment_id: resolvedMtrId,
          rack_location: rcvRackLocation.trim() || "RACK-A1",
          posting_date: todayIsoDate(),
          reference: rcvReference.trim() || "BAR-RCV",
        });
        await invalidateInventoryQueries();
        pushToast({
          tone: "ok",
          title: `Received bar stock ${remId} (${len.toFixed(3)} in)`,
          detail: `Heat ${rcvHeatNumber} · $${computedUnitCostPerIn}/in · ${resolvedMtrId ? `MTR ${resolvedMtrId}` : "No MTR attached"}.`,
        });
      } else {
        setPreviewRemnants((prev) => [
          {
            id: remId,
            material: rcvAlloy.trim() || "6061-T6",
            profile: formatCrossSection(crossSection, "Bar Stock"),
            heatLot: rcvHeatNumber.trim() || "HT-PREVIEW",
            mtrId: resolvedMtrId ?? (rcvMtrFile ? rcvMtrFile.name : null),
            remainingIn: len.toFixed(6),
            originalIn: len.toFixed(6),
            sawKerfIn: parseDecimal(rcvKerfIn).toFixed(6),
            rackBin: rcvRackLocation.trim() || "RACK-A1",
            status: "Available",
          },
          ...prev,
        ]);
        pushToast({
          tone: "ok",
          title: `Received bar stock ${remId} (${len.toFixed(3)} in)`,
          detail: `Heat ${rcvHeatNumber} · $${computedUnitCostPerIn}/in.`,
        });
      }
      setReceiveDrawerOpen(false);
      setRcvMtrFile(null);
      setRcvRemnantId(`REM-${Date.now().toString().slice(-6)}`);
    } catch (err) {
      reportApiError("Receive bar stock", err);
    } finally {
      setSubmittingReceive(false);
    }
  };

  const handleReturnDrop = async (e: React.FormEvent) => {
    e.preventDefault();
    const woId = retWorkOrderId.trim();
    const len = parseDecimal(retRemainingIn);
    if (!woId || len <= 0) {
      pushToast({ tone: "error", title: "Work Order ID and positive drop length are required" });
      return;
    }
    setSubmittingReturn(true);
    try {
      if (isLiveServerConnected) {
        await bomcadApi.returnWorkOrderRemnant(activeTenant, woId, {
          remnant_id: retRemnantId.trim() || undefined,
          remaining_length_in: len.toFixed(6),
          rack_location: retRackLocation.trim() || undefined,
          notes: retNotes.trim() || undefined,
        });
        await Promise.all([
          invalidateInventoryQueries(),
          queryClient.invalidateQueries({ queryKey: ["wo-costing", activeTenant, woId] }),
        ]);
      } else {
        const dropId = retRemnantId.trim() || `DROP-${woId}-${Date.now().toString().slice(-3)}`;
        setPreviewRemnants((prev) => [
          {
            id: dropId,
            material: "Returned Drop",
            profile: "CNC Bar Drop",
            heatLot: `RET-${woId}`,
            mtrId: null,
            remainingIn: len.toFixed(6),
            originalIn: len.toFixed(6),
            sawKerfIn: "0.125000",
            rackBin: retRackLocation.trim() || "RACK-DROP",
            status: "Available",
          },
          ...prev,
        ]);
      }
      pushToast({
        tone: "ok",
        title: `Returned ${len.toFixed(3)} in drop from ${woId}`,
        detail: `Restocked into ${retRackLocation || "remnant rack"} and credited WIP.`,
      });
      setReturnDrawerOpen(false);
    } catch (err) {
      reportApiError(`Return drop from ${woId}`, err);
    } finally {
      setSubmittingReturn(false);
    }
  };

  const handlePostMovement = async (e: React.FormEvent) => {
    e.preventDefault();
    const partId = mvtPartId.trim();
    const qtyNum = parseDecimal(mvtQty);
    if (!partId || qtyNum === 0) {
      pushToast({ tone: "error", title: "Part ID and non-zero quantity are required" });
      return;
    }
    if (!mvtPlant.trim() || !mvtSloc.trim()) {
      pushToast({ tone: "error", title: "Choose the plant and storage location for this movement." });
      return;
    }
    if ((mvtType === "261" && !mvtOrderId.trim()) || (mvtType === "201" && !mvtReference.trim())) {
      pushToast({ tone: "error", title: mvtType === "261" ? "Choose a work order or select Internal use." : "Enter the recipient or purpose." });
      return;
    }
    if (mvtType !== "701" && qtyNum < 0) {
      pushToast({ tone: "error", title: "Choose a plant and location and enter a positive quantity." });
      return;
    }
    setSubmittingMovement(true);
    try {
      if (inBrowserSample) {
        const part = receiptParts.find((row) => row.partId === partId);
        if (!part || movementQuickMode !== "receive") throw new Error("Choose an item you added to this sample.");
        recordSampleMovement(queryClient, {
          tenant: activeTenant, company: activeCompany, currency: companyCurrency, name: part.name,
          part: partId, plant: mvtPlant, location: mvtSloc.trim(), lot: mvtLotId.trim(), unit: part.unit,
          price: mvtUnitCost.trim(), difference: mvtQty.trim(), receipt: mvtReference.trim() || "Receipt",
          reason: mvtReason.trim() || `Received at ${mvtSloc.trim()}`,
        });
      } else if (isLiveServerConnected) {
        await bomcadApi.postStockMovement(activeTenant, {
          movement_type: mvtType,
          company: activeCompany,
          plant: mvtPlant.trim() || undefined,
          storage_location: mvtSloc.trim(),
          part_id: partId,
          qty: mvtQty.trim(),
          unit: mvtUnit.trim() || "ea",
          posting_date: todayIsoDate(),
          unit_cost: mvtUnitCost.trim() || undefined,
          vendor_id: mvtVendorId.trim() || undefined,
          service_fee_total: mvtServiceFee.trim() || undefined,
          dest_storage_location: mvtType === "311" ? mvtDestSloc.trim() || undefined : undefined,
          order_id: mvtType === "201" ? undefined : mvtOrderId.trim() || undefined,
          lot_id: mvtLotId.trim() || undefined,
          reference: mvtReference.trim() || `MVT-${mvtType}`,
          reason: mvtReason.trim() || undefined,
        });
        await invalidateInventoryQueries();
      }
      const actionLabel =
        movementQuickMode === "receive"
          ? `Received ${qtyNum} ${mvtUnit} of ${partId}`
          : `Posted stock movement ${mvtType} (${qtyNum} ${mvtUnit} of ${partId})`;
      pushToast({
        tone: "ok",
        title: actionLabel,
        detail: movementQuickMode === "receive" ? `${mvtPlant} · ${mvtSloc.trim()}` : undefined,
      });
      setMovementDrawerOpen(false);
    } catch (err) {
      reportApiError("Stock movement", err);
    } finally {
      setSubmittingMovement(false);
    }
  };

  const handleScanBarcode = async () => {
    const res = await scanBarcodeNative({ prompt: "Scan bar remnant heat lot or warehouse bin" });
    if (res?.value) {
      setRcvHeatNumber(res.value);
      setReceiveDrawerOpen(true);
      pushToast({ tone: "ok", title: `Scanned barcode: ${res.value}` });
    }
  };

  const startOrder = (part: string, plant = "") => {
    setSelling(null);
    emitNavHints({
      "bomcad.sales.tab": "orders",
      "bomcad.sales.stock": JSON.stringify({ tenant: activeTenant, company: activeCompany, part, plant }),
    });
    navigate("ops.sales");
  };

  const sellingPrice = (part: string) => {
    const price = itemEntryById.get(part)?.data.default_sell_price;
    return price && parseDecimal(price) > 0 ? price : "";
  };

  const waiting = liveAuthenticated && pendingSale(counterKey(activeTenant, activeCompany, authUser?.email))?.request;
  const waitingPart = waiting && ("lines" in waiting ? waiting.lines[0]?.part_id : waiting.part_id);
  const findForSale = (search: string, plant: string, exclude: Set<string>) => {
    const matches = shelfMatch(search);
    const results: CounterItem[] = [];
    for (const row of shelfRows) {
      if (exclude.has(row.partId) || row.available <= 0 || !matches(row) || !itemEntryById.has(row.partId)
          || !["purchased", "manufactured", "raw_bar_stock"].includes(row.itemKind)) continue;
      const shelves = counterShelves(row.positions, row.availability.supply)
        .filter(source => (!plant || source.plant === plant) && Number(source.available) > 0);
      if (shelves.length) results.push({
        partId: row.partId, name: row.name, unit: row.unit, price: sellingPrice(row.partId), shelves,
      });
      if (results.length >= 12) break;
    }
    return results;
  };

  const showReceipts = (search = "") => {
    clearInspected();
    emitNavHints({ [`bomcad.books.receipts.${activeTenant}`]: search.trim() });
    navigate("books.money-in");
  };

  const openShelfOrder = (id: string) => {
    clearInspected();
    emitNavHints({ "bomcad.sales.tab": "orders", "bomcad.sales.focusOrderId": id });
    navigate("ops.sales");
  };

  const tagged = tagPart && shelfRows.find(row => row.partId === tagPart);
  const priceTagAction = (partId: string) => ({
    label: "Print price tags", onClick: () => setTagPart(partId),
  });

  const inspectShelfRow = (row: typeof shelfRows[number]) => {
    setSelectedId(row.partId);
    const { orders, supply, buffer, other } = row.availability;
    const statusTone: StatusTone = row.onHand <= 0 ? "red" : row.status === "in_stock" ? "green" : "amber";

    inspect({
      id: row.partId,
      kind: `Part · ${row.category}`,
      area: "operations",
      title: row.name,
      subtitle: row.sku !== row.partId ? `SKU ${row.sku}` : undefined,
      status: { label: stockLabel(row), tone: statusTone },
      deepLink: `bomcad://${activeTenant}/operations/inventory/${row.partId}`,
      sections: [
        {
          title: "Stock summary",
          actions: sellingPrice(row.partId) ? [priceTagAction(row.partId)] : undefined,
          items: [
            { label: "Part number", value: row.sku, mono: true },
            ...(sellingPrice(row.partId) ? [{
              label: "Selling price", value: priceUnit(formatMoney(sellingPrice(row.partId), companyCurrency), row.unit), mono: true,
            }] : []),
            { label: "Available", value: `${formatQty(row.available)} ${row.unit}`, mono: true },
            { label: "On hand", value: `${formatQty(row.onHand)} ${row.unit}`, mono: true },
            ...(other > 0 ? [{ label: "Other demand", value: `${formatQty(other)} ${row.unit}` }] : []),
            ...(buffer > 0 ? [{ label: "Safety stock", value: `${formatQty(buffer)} ${row.unit}` }] : []),
            ...(supply.length > 1 ? supply.map(p => ({
              label: `Available at ${p.plant_id}`, value: `${p.transferable_qty} ${row.unit}`,
            })) : []),
            ...(row.quarantined > 0
              ? [
                  {
                    label: "Quarantined",
                    value: `${formatQty(row.quarantined)} ${row.unit}`,
                    mono: true,
                    tone: "amber" as StatusTone,
                  },
                ]
              : []),
            ...(row.blocked > 0 ? [{ label: "Blocked", value: `${formatQty(row.blocked)} ${row.unit}` }] : []),
            { label: "On Order", value: `${formatQty(row.onOrder)} ${row.unit}`, mono: true },
            {
              label:
                !shelfPlantFilter && row.reorderPlantBreakdown.length > 1
                  ? "Combined Reorder / Safety"
                  : "Reorder Point",
              value:
                row.reorderPoint > 0
                  ? !shelfPlantFilter && row.reorderPlantBreakdown.length > 1
                    ? `${formatQty(row.reorderPoint)} ${row.unit} (${row.reorderPlantBreakdown
                        .map((pb) => `${pb.plant}: ${formatQty(pb.qty)}`)
                        .join(" · ")})`
                    : `${formatQty(row.reorderPoint)} ${row.unit}`
                  : "Not set",
              mono: row.reorderPoint > 0,
            },
            { label: "Unit Cost", value: formatMoney(row.unitCost), mono: true },
            { label: "Shelf Value", value: formatMoney(row.totalValue), mono: true },
          ],
        },
        ...orders.map(order => ({
          title: order.customer,
          items: [
            { label: order.order_id, value: `${formatQty(parseDecimal(order.quantity))} ${row.unit}`, mono: true },
            ...(order.requested_date ? [{ label: "Requested for", value: formatShortDate(order.requested_date, true) }] : []),
            ...(supply.length > 1 ? [{ label: "Plant", value: order.plant }] : []),
          ],
          actions: [{ label: "Open order", onClick: () => openShelfOrder(order.order_id) }],
        })),
        ...(row.positions.length > 0
          ? [
              {
                title: "Where it is",
                items: row.positions.map((pos) => {
                  const meta = BUCKET_META[pos.bucket] ?? BUCKET_META.Unknown;
                  return {
                    label: `${pos.storageLocation} · ${meta.plainLabel}`,
                    value: `${formatQty(parseDecimal(pos.onHand))} ${pos.unit}${pos.lotId && pos.lotId !== "—" ? ` (Lot ${pos.lotId})` : ""}${pos.serialNo ? ` (Serial ${pos.serialNo})` : ""}`,
                    mono: true,
                    tone: meta.tone,
                  };
                }),
              },
            ]
          : []),
        ...(row.openPos.length > 0
          ? [
              {
                title: "Open Purchase Orders",
                items: row.openPos.map((po) => ({
                  label: `${po.poId} · ${po.vendorName}`,
                  value: `${formatQty(po.openQty)} ${row.unit}${po.expectedDate ? ` · ETA ${po.expectedDate}` : ""}`,
                  mono: true,
                  tone: "teal" as StatusTone,
                })),
              },
            ]
          : []),
        ...(row.openWorkOrders.length > 0
          ? [
              {
                title: "Open Work Orders",
                items: row.openWorkOrders.map((wo) => ({
                  label: `${wo.workOrderId} · ${formatStatusLabel(wo.status)}`,
                  value: `${formatQty(wo.openQty)} ${row.unit}${wo.dueDate ? ` · Due ${wo.dueDate}` : ""}`,
                  mono: true,
                  tone: "blue" as StatusTone,
                })),
              },
            ]
          : row.openWoQty > 0
            ? [
                {
                  title: "Open Work Orders",
                  items: [
                    {
                      label: "Scheduled production",
                      value: `${formatQty(row.openWoQty)} ${row.unit}`,
                      mono: true,
                      tone: "blue" as StatusTone,
                    },
                  ],
                },
              ]
            : []),
        ...(row.inboundTransfers.length > 0
          ? [
              {
                title: "Inbound Transfers (STO)",
                items: row.inboundTransfers.map((t) => ({
                  label: `${t.transferId} · ${t.fromPlantId} → ${t.toPlantId}`,
                  value: `${formatQty(t.openQty)} ${row.unit}${t.dueDate ? ` · Due ${t.dueDate}` : ""}`,
                  mono: true,
                  tone: "blue" as StatusTone,
                })),
              },
            ]
          : []),
      ],
    });
  };

  const inspectMmbeRow = (row: HanaSpecialStockRow | undefined) => {
    if (!row) return;
    setSelectedId(row.id);
    inspect({
      id: `${row.sapTable}:${row.plant}:${row.material}:${row.batchOrOwner}`,
      kind: `SAP stock · ${row.bucketLabel}`,
      area: "operations",
      title: `${row.material} (${row.qty} ${row.unit})`,
      status: {
        label: row.expired ? "Expired" : row.nettableForMrp ? "Counts for planning" : "Left out of planning",
        tone: row.expired ? "red" : row.nettableForMrp ? "green" : "orange",
      },
      deepLink: `bomcad://${activeTenant}/operations/inventory/mmbe/${row.sapTable}/${row.plant}/${row.material}`,
      hanaLineageRef: isLiveServerConnected ? { entity: "material", id: row.material } : undefined,
      sapLineage: {
        sourceTable: row.sapTable,
        sapKey: `${row.plant} / ${row.sloc} / ${row.material} / ${row.batchOrOwner}`,
        mandt: isLiveServerConnected ? hanaMeta.mandt || "—" : "100",
        zzExtensions: row.zzHeatLot ? { ZZ_HEAT_LOT: row.zzHeatLot } : {},
      },
      sections: [
        {
          title: "Stock",
          items: [
            { label: "Kind", value: row.bucketLabel },
            ...(row.specialStockIndicator.length === 1
              ? [{ label: "SAP special stock", value: row.specialStockIndicator, mono: true }]
              : []),
            { label: "Plant", value: `${row.plant}${row.sloc ? ` · ${row.sloc}` : ""}`, mono: true },
            { label: "Batch or owner", value: row.batchOrOwner },
            { label: "Quantity", value: `${row.qty} ${row.unit}`, mono: true },
            { label: "Value", value: row.valuation, mono: true },
            ...(row.expiryDate ? [{ label: "Good until", value: formatShortDate(row.expiryDate, true) }] : []),
            {
              label: "Planning",
              value: row.expired ? "Left out: expired" : row.nettableForMrp ? "Counts" : "Left out",
              tone: row.nettableForMrp && !row.expired ? "green" : "orange",
            },
            ...(row.note ? [{ label: "Why", value: row.note }] : []),
          ],
        },
      ],
    });
  };

  // Remnant table columns (preserved cleanly for Bar Remnants subtab)
  const remnantColumns = useMemo<ColumnDef<BarRemnantRow, unknown>[]>(
    () => [
      {
        accessorKey: "id",
        header: "Remnant ID",
        cell: ({ row }) => (
          <span className="mono" style={{ fontWeight: 700 }}>
            {row.original.id}
          </span>
        ),
      },
      {
        accessorKey: "material",
        header: "Alloy & Profile",
        cell: ({ row }) => `${row.original.material} · ${row.original.profile}`,
      },
      {
        accessorKey: "heatLot",
        header: "Heat / MTR",
        cell: ({ row }) =>
          row.original.mtrId ? (
            <span className="mono">
              {row.original.heatLot} ({row.original.mtrId})
            </span>
          ) : (
            <span style={{ display: "inline-flex", alignItems: "center", gap: 6 }}>
              <span className="mono">{row.original.heatLot}</span>
              <span className="badge badge-red">Missing MTR</span>
            </span>
          ),
      },
      {
        accessorKey: "rackBin",
        header: "Rack Bin",
        cell: ({ row }) => <span className="mono">{row.original.rackBin}</span>,
      },
      {
        accessorKey: "status",
        header: "Status",
        cell: ({ row }) => {
          const meta = REMNANT_STATUS_META[row.original.status];
          return <span className={`badge ${meta.badgeClass}`}>{meta.label}</span>;
        },
      },
      {
        accessorKey: "remainingIn",
        header: "Remaining (in)",
        meta: { align: "right" },
        cell: ({ row }) => (
          <span className="mono num" style={{ fontWeight: 700 }}>
            {row.original.remainingIn}
          </span>
        ),
      },
      {
        id: "cut",
        header: "Saw Cut",
        meta: { align: "right" },
        cell: ({ row }) => {
          const disabled =
            !canPostStock ||
            row.original.status === "Consumed" ||
            row.original.status === "ScrappedStub" ||
            parseDecimal(row.original.remainingIn) <= 0;
          return (
            <div onClick={(e) => e.stopPropagation()}>
              <RowActionMenu
                primary={{
                  label: `Cut ${cutLengthIn.slice(0, 5)}"`,
                  disabled,
                  onClick: () => void handleCutRemnant(row.original),
                }}
                menuLabel={`Actions for ${row.original.id}`}
              />
            </div>
          );
        },
      },
    ],
    [
      cutLengthIn,
      cutOrderId,
      cutBlankCount,
      sawKerfOverrideIn,
      isLiveServerConnected,
      activeTenant,
      activeCompany,
      canPostStock,
    ],
  );

  const newPoTotal = useMemo(
    () =>
      newPoLines.reduce(
        (sum, line) => sum + Math.max(0, parseDecimal(line.qty_ordered)) * Math.max(0, parseDecimal(line.unit_cost)),
        0,
      ),
    [newPoLines],
  );

  const reconcileData = reconcileQuery.data;
  const shelfLoading = isLiveServerConnected && (itemsQuery.isLoading || stockQuery.isLoading || plantsQuery.isLoading);
  const firstItem = !shelfRows.length && canAddItem && !shelfLoading && !itemsQuery.isError && !stockQuery.isError;
  const countItem = counting && counting !== "new" ? counting : undefined;
  const countPlants = availableShelfPlants.length ? availableShelfPlants : [defaultPlantId];
  const stockedPlants = new Set(countItem?.positions.map((p) => p.plant));
  const stockEntry = () => ({
    tenant: activeTenant, company: activeCompany, currency: companyCurrency,
    plants: countPlants, plantNames: new Map(plantsList.map((p) => [p.plant_id, p.name])),
    initialPlant: shelfPlantFilter || (countPlants.length === 1 ? countPlants[0]
      : stockedPlants.size === 1 ? countItem?.positions[0].plant ?? "" : ""),
    ids: new Set(shelfRows.flatMap((row) => [row.partId.toLowerCase(), row.sku.toLowerCase()])),
  });
  const countForm = (first: boolean) => (
    <InventoryCount
      key={activeTenant}
      {...stockEntry()}
      item={countItem}
      load={async (plant, part_id) => {
        const stock = extractLiveStock(await bomcadApi.getStockLedger(activeTenant, { company: activeCompany, plant, part_id }));
        if (!stock) throw new Error("The shelf balance is unavailable. Try again.");
        return stock.filter((p) => p.plant === plant && p.partId === part_id);
      }}
      onClose={first ? undefined : () => setCounting(null)}
      onSaved={async (id, name, location, qty, unit, changed) => {
        setCounting(null);
        setSelectedId(id);
        setShelfFilter("all");
        setShelfSearch(inBrowserSample ? id : "");
        if (!inBrowserSample) {
          if (!countItem) void queryClient.invalidateQueries({ queryKey: ["master", activeTenant, "items"] });
          void invalidateInventoryQueries();
        }
        const kept = changed && personalCopy && await keepYourStock();
        pushToast({
          tone: "ok",
          title: changed ? `${name} · ${qty} ${unit} at ${location}` : "Count matches the shelf",
          detail: !changed ? "No stock moved." : kept ? undefined : inBrowserSample ? "Sample updated for this visit." : "Inventory updated.",
        });
      }}
    />
  );
  const benchTransfer = (row: ShelfPartRow) => {
    if (!personalCopy || row.unit !== "ea" || !sampleParts.has(row.partId)) return;
    const shelves = row.positions.filter(position => position.bucket === "Unrestricted" && !position.lotId && !position.serialNo);
    if (shelves.length !== 1) return;
    const shelf = shelves[0];
    const hold = activeShelfHold(movementsQuery.data?.movements ?? [], row.partId, shelf.plant, shelf.storageLocation);
    const kept = hold && row.positions.find(position => position.plant === shelf.plant
      && position.bucket === "Blocked" && position.storageLocation === hold.bench
      && Number(position.onHand) === Number(hold.quantity));
    const available = Math.min(row.available, Number(shelf.available));
    if (available < 1 && !kept) return;
    return { name: row.name, part: row.partId, plant: shelf.plant, shelf: shelf.storageLocation, available,
      kept: kept ? { quantity: kept.onHand, bench: kept.storageLocation } : undefined };
  };
  const benchRow = benchPart ? shelfRows.find(row => row.partId === benchPart) : undefined;
  const benchDrawer = benchRow && benchTransfer(benchRow);

  return (
    <>
      {benchDrawer && <ShelfTransfer key={benchDrawer.part} {...benchDrawer}
        tenant={activeTenant} company={activeCompany} currency={companyCurrency} onClose={() => setBenchPart(undefined)} />}
      <div className="page-header">
        <div className="page-header-left">
          <h1 className="page-title">{section === "purchasing" ? "Purchasing" : "Parts & Inventory"}</h1>
          {subtab === "shelf" && shelfRows.length > 0 && (
            <div className="inline-metric" data-testid="stock-summary">
              <span>{countOf(shelfStats.totalParts, "part")}</span>
              {shelfStats.lowOrOut > 0 && (
                <>
                  <span className="metric-sep" aria-hidden="true">
                    ·
                  </span>
                  <span style={{ color: "var(--warn-ink)" }}>{shelfStats.lowOrOut} low or out</span>
                </>
              )}
              {shelfStats.onOrderSkuCount > 0 && (
                <>
                  <span className="metric-sep" aria-hidden="true">
                    ·
                  </span>
                  <span>{shelfStats.onOrderSkuCount} on order</span>
                </>
              )}
            </div>
          )}
          {subtab === "purchasing" && purchasingSummary.openCount > 0 && (
            <div className="inline-metric" data-testid="purchasing-summary">
              <strong className="num">{Array.from(purchasingSummary.onOrder, ([code, value]) => formatMoney(value, code)).join(" · ")}</strong>
              <span>on order</span>
              {purchasingSummary.awaitingConfirmation > 0 && (
                <>
                  <span className="metric-sep" aria-hidden="true">
                    ·
                  </span>
                  <span style={{ color: "var(--warn-ink)" }}>
                    {purchasingSummary.awaitingConfirmation} waiting for the supplier to confirm
                  </span>
                </>
              )}
              {purchasingSummary.late > 0 && (
                <>
                  <span className="metric-sep" aria-hidden="true">
                    ·
                  </span>
                  <span style={{ color: "var(--err-ink)" }}>{purchasingSummary.late} late or at risk</span>
                </>
              )}
            </div>
          )}
        </div>
        <div className="page-actions" style={{ flexWrap: "wrap" }}>
          {subtab === "shelf" && canRefreshShelf && <button type="button" className="btn"
            onClick={() => void refreshShelf()} disabled={checkingShelf}>
            <RefreshCw size={13} />Refresh stock
          </button>}
          {subtab === "shelf" && canAddItem && !shelfLoading && !itemsQuery.isError && !stockQuery.isError && (
            <button className="btn" onClick={() => setImportingStock(true)}><Upload size={13} />Import opening stock</button>
          )}
          {subtab === "shelf" && shelfRows.length > 0 && (
            <>
              {canAddItem && <button type="button" className={inBrowserSample ? "btn btn-primary" : "btn"} data-testid="shelf-add-item"
                onClick={() => setCounting("new")}><Plus size={13} />Add item</button>}
              {(canPostStock || sampleParts.size > 0) && (
                <button
                  type="button"
                  className="btn"
                  data-testid="shelf-receive-stock-btn"
                  onClick={() => openQuickMovementModal("receive")}
                >
                  <PackagePlus size={13} />
                  <span>Receive Stock</span>
                </button>
              )}
              {canCreateDraftPo && (
                <button
                  type="button"
                  className="btn btn-primary"
                  data-testid="shelf-new-po-btn"
                  onClick={() => openNewPoModal()}
                >
                  <ShoppingCart size={13} />
                  <span>{canApprovePo ? "New Purchase Order" : "New Draft PO"}</span>
                </button>
              )}
            </>
          )}
          {subtab === "shelf" && personalCopy && <StockCountActions />}
          {subtab === "purchasing" && (purchaseOrders.length > 0 || openRequisitions.length > 0) && (
            <>
              {canCreateReq && (
                <button
                  type="button"
                  className="btn"
                  data-testid="new-requisition-btn"
                  onClick={() => {
                    setNewReqInitialMode("stock");
                    setNewReqOpen(true);
                  }}
                >
                  <span>Request a purchase</span>
                </button>
              )}
              {canCreateDraftPo && (
                <button
                  type="button"
                  className="btn btn-primary"
                  data-testid="new-po-btn"
                  onClick={() => openNewPoModal()}
                >
                  <Plus size={13} />
                  <span>{canApprovePo ? "New Purchase Order" : "New Draft PO"}</span>
                </button>
              )}
            </>
          )}
          {subtab === "buyer-queue" && canCreateNonStockPr && (
            <button
              type="button"
              className="btn btn-primary"
              data-testid="buyer-queue-new-non-stock-pr-btn"
              onClick={() => {
                setNewReqInitialMode("non_stock");
                setNewReqOpen(true);
              }}
            >
              <ReceiptText size={13} />
              <span>Request a non-stock item</span>
            </button>
          )}
          {subtab === "remnants" && (
            <>
              {canPostStock && (
                <>
                  <button
                    type="button"
                    className="btn btn-primary"
                    data-testid="receive-bar-stock-btn"
                    onClick={() => setReceiveDrawerOpen(true)}
                  >
                    <PackagePlus size={13} />
                    <span>Receive Bar Stock + MTR</span>
                  </button>
                  <button
                    type="button"
                    className="btn"
                    data-testid="return-drop-remnant-btn"
                    onClick={() => setReturnDrawerOpen(true)}
                  >
                    <RotateCcw size={13} />
                    <span>Return Drop</span>
                  </button>
                </>
              )}
              {hasNativeBarcodeScanner() && (
                <button type="button" className="btn" onClick={() => void handleScanBarcode()}>
                  <ScanLine size={13} />
                  <span>Scan Barcode</span>
                </button>
              )}
            </>
          )}
          {subtab === "movements" && canPostStock && (
            <button
              type="button"
              className="btn btn-primary"
              data-testid="post-stock-movement-btn"
              onClick={() => openQuickMovementModal("full")}
            >
              <ArrowRightLeft size={13} />
              <span>Post Movement</span>
            </button>
          )}
        </div>
      </div>

      <div
        className="subtabs"
        role="tablist"
        aria-label={section === "purchasing" ? "Purchasing sections" : "Inventory sections"}
      >
        {SECTION_TABS[section]
          .filter((tab) => inBrowserSample ? tab === "shelf" || tab === "movements" : tab !== "hana-mmbe" || profileConfig.showHanaTabs)
          .map((tab) => {
            const spec = {
              shelf: { icon: <Boxes size={13} />, label: "Stock on Shelf", count: 0, warn: false },
              remnants: { icon: <Scissors size={13} />, label: "Bar Remnants", count: 0, warn: false },
              movements: {
                icon: <History size={13} />,
                label: "Stock Movements",
                count: 0,
                warn: false,
              },
              reconcile: { icon: <ClipboardCheck size={13} />, label: "Stock Value", count: 0, warn: false },
              "hana-mmbe": { icon: <Layers size={13} />, label: "SAP Stock", count: 0, warn: false },
              purchasing: { icon: <ShoppingCart size={13} />, label: "Purchase Orders", count: 0, warn: false },
              "buyer-queue": {
                icon: <UserCheck size={13} />,
                label: "Buyer Queue",
                count: pendingOtvCount,
                warn: true,
              },
            }[tab];
            return (
              <button
                key={tab}
                type="button"
                role="tab"
                aria-selected={subtab === tab}
                className={`subtab${subtab === tab ? " active" : ""}`}
                data-testid={tab === "hana-mmbe" ? "hana-mmbe-tab" : `inv-tab-${tab}`}
                onClick={() => setSubtab(tab)}
              >
                {spec.icon}
                <span>{spec.label}</span>
                {spec.count > 0 && (
                  <span className={`badge ${spec.warn ? "badge-amber" : "badge-teal"} mono`}>
                    {spec.count}
                  </span>
                )}
              </button>
            );
          })}
      </div>

      {subtab === "shelf" && (
        <div data-testid="inv-shelf-panel" style={{ display: "flex", flexDirection: "column", gap: "var(--gap-md)" }}>
          {canRefreshShelf && <div className="cell-muted" role={shelfCheckFailed ? "alert" : "status"}
            style={shelfCheckFailed ? { color: "var(--warn-ink)" } : undefined}>{shelfCheckText}</div>}
          {replacement && canSellHere && <ChooseReplacement id={replacement} company={activeCompany} currency={companyCurrency}
            pending={!!waiting} loading={shelfLoading} failed={itemsQuery.isError || stockQuery.isError}
            find={search => findForSale(search, "", new Set())}
            onClose={() => setReplacement(undefined)} onPick={(item, credit) => {
              setReplacement(undefined);
              setSelling({ ...item, credit });
            }} />}
          {tagged && sellingPrice(tagged.partId) && <PriceTags
            name={tagged.name} sku={tagged.sku} shop={activeTenantObj?.legal_name?.trim() || activeTenant}
            price={formatMoney(sellingPrice(tagged.partId), companyCurrency)} unit={tagged.unit}
            link={personalCopy ? yourStockLink({ part: tagged.partId }) : undefined}
            onClose={() => setTagPart(undefined)} />}
          {selling && (selling.hold ? canHold : canSellHere) && <CounterSaleDrawer key={activeTenant} item={selling} hold={selling.hold}
            replacementCredit={selling.credit} find={findForSale}
            company={activeCompany} currency={companyCurrency}
            onClose={() => setSelling(null)}
            onOrder={(plant, part) => startOrder(part || selling.partId, plant || shelfPlantFilter)}
            onSaved={() => { setSelectedId(selling.partId); if (!inBrowserSample) void invalidateInventoryQueries(); }}
          />}
          {counting && (countItem ? canCount || sampleParts.has(countItem.partId) : canAddItem) && countForm(false)}
          {importingStock && canAddItem && <OpeningStock {...stockEntry()}
            key={activeTenant + "/" + activeCompany} onClose={() => setImportingStock(false)}
            onSaved={(count, amount, plant) => {
              setImportingStock(false);
              setShelfSearch("");
              setShelfFilter("all");
              setShelfPlantFilter(plant);
              if (!inBrowserSample) {
                void queryClient.invalidateQueries({ queryKey: ["master", activeTenant, "items"] });
                void queryClient.invalidateQueries({ queryKey: ["master-items-sales", activeTenant] });
                void invalidateInventoryQueries();
              }
              pushToast({ tone: "ok", title: countOf(count, "item") + " added",
                detail: formatMoney(amount, companyCurrency) + " in opening stock · " + plant });
            }} />}
          {firstItem ? countForm(true) : shelfRows.length === 0 ? (
            <div className="ops-empty">
              {shelfLoading ? <p className="ops-empty-text">Loading parts and stock…</p> : (
                <>
                  <h2 className="ops-empty-title">{itemsQuery.isError || stockQuery.isError ? "Couldn’t load the shelf" : "No stock yet"}</h2>
                  <div className="ops-empty-actions">
                    {canPostStock && (
                      <button type="button" className="btn btn-primary" onClick={() => openQuickMovementModal("receive")}>
                        <PackagePlus size={13} />Receive stock
                      </button>
                    )}
                    <button type="button" className="btn" onClick={() => navigate("ops.master")}>View catalog</button>
                  </div>
                </>
              )}
            </div>
          ) : (
          <div className="card">
            <div className="filter-bar ops-card-filters">
              {(shelfStats.lowOrOut > 0 || shelfStats.onOrderSkuCount > 0 || shelfFilter !== "all") && (
                <div className="chip-group" role="group" aria-label="Show parts">
                  <button
                    type="button"
                    className={`filter-chip${shelfFilter === "all" ? " active" : ""}`}
                    onClick={() => setShelfFilter("all")}
                  >
                    <span>All</span>
                    <span className="num cell-muted">{shelfRows.length}</span>
                  </button>
                  {(shelfStats.lowOrOut > 0 || shelfFilter === "low_or_out") && (
                    <button
                      type="button"
                      className={`filter-chip${shelfFilter === "low_or_out" ? " active" : ""}`}
                      onClick={() => setShelfFilter("low_or_out")}
                    >
                      <span>Low or out</span>
                      <span className="num cell-muted">{shelfStats.lowOrOut}</span>
                    </button>
                  )}
                  {(shelfStats.onOrderSkuCount > 0 || shelfFilter === "on_order") && (
                    <button
                      type="button"
                      className={`filter-chip${shelfFilter === "on_order" ? " active" : ""}`}
                      onClick={() => setShelfFilter("on_order")}
                    >
                      <span>On order</span>
                      <span className="num cell-muted">{shelfStats.onOrderSkuCount}</span>
                    </button>
                  )}
                </div>
              )}
              {canSellHere && <button type="button" className="btn btn-sm" onClick={() => showReceipts()}>
                <ReceiptText size={13} />Receipts &amp; returns
              </button>}
              <div className="ops-filter-fields">
                {availableShelfPlants.length > 1 && (
                  <select
                    className="select inline-select"
                    data-testid="shelf-plant-filter"
                    aria-label="Filter stock by plant"
                    value={shelfPlantFilter}
                    onChange={(e) => setShelfPlantFilter(e.target.value)}
                  >
                    <option value="">Every plant</option>
                    {availableShelfPlants.map((pid) => (
                      <option key={pid} value={pid}>
                        Plant {pid}
                      </option>
                    ))}
                  </select>
                )}
                <label className="table-search">
                  <Search size={13} style={{ color: "var(--text-muted)", flexShrink: 0 }} />
                  <input
                    type="search"
                    data-testid="shelf-search-input"
                    value={typeof shelfSearch === "string" ? shelfSearch
                      : itemEntryById.get(shelfSearch.partId)?.data.sku || shelfSearch.partId}
                    onChange={(e) => setShelfSearch(e.target.value)}
                    placeholder="Item or location"
                    aria-label="Find a part or location"
                  />
                </label>
              </div>
            </div>

            {filteredShelfRows.length === 0 ? (
              <div className="ops-empty">
                <p className="ops-empty-text">No items match.</p>
                {canSellHere && typeof shelfSearch === "string" && shelfSearch.trim() &&
                  <button type="button" className="btn" onClick={() => showReceipts(shelfSearch)}>
                    Find “{shelfSearch.trim()}” in receipts
                  </button>}
              </div>
            ) : (
              <div className="table-wrap">
                <table className="data-table stack-on-phone shelf-table">
                  <thead>
                    <tr>
                      <th>Part</th>
                      <th className="align-right">{shelfPlantFilter ? `Available at ${shelfPlantFilter}` : "Available"}</th>
                      {shelfStats.onOrderSkuCount > 0 && <th className="align-right">On order</th>}
                      {shelfStats.hasReorderPoints && <th className="align-right">Reorder at</th>}
                      <th>Notes</th>
                      <th className="align-right" aria-label="Actions" />
                    </tr>
                  </thead>
                  <tbody>
                    {filteredShelfRows.map((row) => {
                      const primary: RowActionItem | undefined =
                        row.isManufactured && canReleaseProd
                          ? {
                              label: "Build",
                              testId: `shelf-build-wo-${row.partId}`,
                              onClick: () => openBuildWoModal(row),
                            }
                          : canCreateDraftPo
                            ? {
                                label: canApprovePo ? "Buy" : "Draft PO",
                                testId: `shelf-order-more-${row.partId}`,
                                onClick: () => openNewPoModal(row),
                              }
                            : undefined;
                      const receive: RowActionItem = {
                        label: "Receive",
                        testId: `shelf-receive-${row.partId}`,
                        onClick: () => openQuickMovementModal("receive", row),
                      };
                      const secondary: RowActionItem | undefined = canCount || sampleParts.has(row.partId)
                        ? {
                            label: "Count",
                            testId: `shelf-count-${row.partId}`,
                            onClick: () => setCounting({
                              ...row, positions: stockPositions.filter((p) => p.partId === row.partId),
                            }),
                          }
                        : canPostStock ? receive : undefined;
                      const overflow: RowActionItem[] = [];
                      const mpPart = multiPlantByPart.get(row.partId);
                      const { supply, needed, buffer, other, orders } = row.availability;
                      const singleOrder = orders.length && orders.every(o => o.order_id === orders[0].order_id)
                        ? orders[0].order_id : undefined;
                      const stocked = new Set(row.positions.filter((p) => parseDecimal(p.onHand) > 0).map((p) => p.plant));
                      const price = sellingPrice(row.partId);
                      const stockedItem = itemEntryById.has(row.partId)
                        && ["purchased", "manufactured", "raw_bar_stock"].includes(row.itemKind);
                      const counter = canSellHere && stockedItem;
                      const atCounter = (hold = false) => setSelling({
                        partId: row.partId, name: row.name, unit: row.unit, price, hold, shelves: counterShelves(row.positions, supply),
                      });
                      const sell: RowActionItem | undefined = inBrowserSample || (liveAuthenticated && caps.can_write_sales && !caps.is_agent)
                        ? {
                            label: personalCopy ? "Customer order" : counter && waitingPart === row.partId ? "Check payment" : "Sell",
                            testId: `shelf-sell-${row.partId}`,
                            title: counter ? `Sell ${row.name} at the counter` : `Start a sales order for ${row.name}`,
                            onClick: () => {
                              if (!counter) return startOrder(row.partId, shelfPlantFilter || (stocked.size === 1 ? [...stocked][0] : ""));
                              atCounter();
                            },
                          }
                        : undefined;
                      const pickup = row.available <= 0 && orders.length > 0 && row.onHand > 0;
                      const openOrders: RowActionItem | undefined = orders.length ? {
                        label: singleOrder ? "Open order" : "View orders",
                        testId: `shelf-orders-${row.partId}`,
                        onClick: () => singleOrder ? openShelfOrder(singleOrder) : inspectShelfRow(row),
                      } : undefined;
                      const unavailable = counter && row.available <= 0 && waitingPart !== row.partId;
                      const hold: RowActionItem | undefined = canHold && stockedItem && row.available > 0 ? {
                        label: personalCopy ? "Hold for pickup" : "Hold", title: "Hold for pickup",
                        testId: `shelf-hold-${row.partId}`, onClick: () => atCounter(true),
                      } : undefined;
                      const pickupOrder = personalCopy ? hold : undefined;
                      const counterAction = pickup && waitingPart !== row.partId ? openOrders
                        : unavailable ? undefined : pickupOrder ?? sell;
                      const bench = benchTransfer(row);
                      const benchAction: RowActionItem | undefined = bench ? {
                        label: bench.kept ? "Put back" : "Set aside", testId: `shelf-bench-${row.partId}`,
                        onClick: () => setBenchPart(row.partId),
                      } : undefined;
                      const formerPrimary = !pickupOrder && hold && (!primary || (activeTenantProfile === "smb_general" && !row.isManufactured))
                        ? hold : primary;
                      const front = benchAction ?? formerPrimary;
                      if (benchAction && formerPrimary) overflow.push(formerPrimary);
                      if (!pickupOrder && hold && primary) overflow.push(formerPrimary === hold ? primary : hold);
                      const blocked = row.blocked - Number(bench?.kept?.quantity ?? 0);
                      if ((pickup || pickupOrder) && sell && !counter) overflow.push(sell);
                      if (!pickup && openOrders) overflow.push(openOrders);
                      if (price) overflow.push(priceTagAction(row.partId));
                      const topTransferRec = mpPart?.transfer_recommendations?.[0] ?? null;
                      if (topTransferRec && canRequest) {
                        overflow.push({
                          label: requesting ? "Requesting…" : `Request ${topTransferRec.suggested_transfer_qty} from ${topTransferRec.from_plant_id}`,
                          disabled: requesting,
                          testId: `shelf-row-expedite-${row.partId}`,
                          onClick: () =>
                            requestTransfer({
                              partId: row.partId,
                              fromPlantId: topTransferRec.from_plant_id,
                              toPlantId: topTransferRec.to_plant_id,
                              qty: topTransferRec.suggested_transfer_qty,
                              requiredDate: topTransferRec.earliest_arrival,
                            }),
                        });
                      }
                      if (row.isManufactured && canCreateDraftPo) {
                        overflow.push({
                          label: canApprovePo ? "Order from a supplier" : "Draft a purchase order",
                          testId: `shelf-order-more-${row.partId}`,
                          onClick: () => openNewPoModal(row),
                        });
                      }
                      if (canCount || sampleParts.has(row.partId)) overflow.push(receive);
                      if (canEditMaterial) {
                        overflow.push({
                          label: "Planning settings",
                          testId: `shelf-mm02-btn-${row.partId}`,
                          onClick: () => openShelfMm02(row),
                        });
                      }
                      overflow.push({
                        label: "Inspect",
                        dividerBefore: overflow.length > 0,
                        onClick: () => inspectShelfRow(row),
                      });

                      return (
                        <tr
                          key={row.partId}
                          className={selectedId === row.partId ? "selected" : undefined}
                          data-testid={`shelf-row-${row.partId}`}
                          onClick={() => inspectShelfRow(row)}
                        >
                          <td className="lead-on-phone">
                            <div className="cell-focal" title={row.name}>
                              {row.name}
                            </div>
                            <div className="cell-muted" style={{ fontSize: "var(--text-xs)" }}>
                              {Boolean(row.sku && row.sku !== row.name) && <span className="mono">{row.sku}</span>}
                              {Boolean(row.sku && row.sku !== row.name) && <span aria-hidden="true"> · </span>}
                              <span>{row.category}</span>
                              {price && <span> · {priceUnit(formatMoney(price, companyCurrency), row.unit)}</span>}
                            </div>
                            {row.positions.length > 0 && (
                              <div className="shelf-locations">
                                {shelfLocations(row.positions).join(" · ")}
                              </div>
                            )}
                          </td>
                          <td
                            className="align-right num"
                            data-label={shelfPlantFilter ? `Available at ${shelfPlantFilter}` : "Available"}
                          >
                            <div style={{ fontWeight: 650, whiteSpace: "nowrap" }}>
                              {formatQty(row.available)} {row.unit}
                            </div>
                            {(needed > 0 || buffer > 0 || row.blocked > 0) && (
                              <div className="cell-muted" style={{ fontSize: "var(--text-xs)", whiteSpace: "normal" }}>
                                {formatQty(row.onHand)} {row.unit} on hand
                                <br />{[
                                  orders.length === 1 && `${formatQty(parseDecimal(orders[0].quantity))} for ${orders[0].customer}`,
                                  orders.length > 1 && `${formatQty(needed - other)} on sales orders`,
                                  other > 0 && `${formatQty(other)} needed`,
                                  buffer > 0 && `${formatQty(buffer)} safety stock`,
                                  bench?.kept && `${bench.kept.quantity} set aside at ${bench.kept.bench}`,
                                  blocked > 0 && `${formatQty(blocked)} blocked`,
                                ].filter(Boolean).join(" · ")}
                              </div>
                            )}
                            {row.quarantined > 0 && (
                              <div
                                data-testid={`shelf-quarantine-breakdown-${row.partId}`}
                                style={{ fontSize: "var(--text-xs)", color: "var(--warn-ink)", whiteSpace: "nowrap" }}
                              >
                                {formatQty(row.quarantined)} in quarantine
                              </div>
                            )}
                            {!shelfPlantFilter && row.plantBreakdown.length > 1 && (
                              <div
                                data-testid={`shelf-plant-breakdown-${row.partId}`}
                                className="cell-muted"
                                style={{ fontSize: "var(--text-xs)" }}
                              >
                                {row.plantBreakdown.map((pb) => `${pb.plant} ${formatQty(pb.onHand)}`).join(" · ")}
                              </div>
                            )}
                          </td>
                          {shelfStats.onOrderSkuCount > 0 && <td
                            data-label="On order"
                            className={`align-right num${row.onOrder > 0 ? "" : " cell-muted"}`}
                            data-testid={`shelf-on-order-${row.partId}`}
                            title={
                              row.onOrder > 0
                                ? [
                                    row.openPoQty > 0 ? `${formatQty(row.openPoQty)} on purchase orders` : "",
                                    row.openWoQty > 0 ? `${formatQty(row.openWoQty)} on work orders` : "",
                                    row.inboundStoQty > 0 ? `${formatQty(row.inboundStoQty)} moving between plants` : "",
                                  ]
                                    .filter(Boolean)
                                    .join(", ")
                                : undefined
                            }
                            style={{ whiteSpace: "nowrap" }}
                          >
                            {row.onOrder > 0 ? `${formatQty(row.onOrder)} ${row.unit}` : "—"}
                          </td>}
                          {shelfStats.hasReorderPoints && <td
                            data-label="Reorder at"
                            className="align-right num cell-muted"
                            data-testid={`shelf-reorder-${row.partId}`}
                            title={
                              !shelfPlantFilter && row.reorderPlantBreakdown.length > 1
                                ? row.reorderPlantBreakdown.map((pb) => `${pb.plant}: ${formatQty(pb.qty)}`).join(" · ")
                                : undefined
                            }
                            style={{ whiteSpace: "nowrap" }}
                          >
                            {row.reorderPoint > 0 ? `${formatQty(row.reorderPoint)} ${row.unit}` : "—"}
                          </td>}
                          <td
                            data-label={
                              row.status !== "in_stock" ||
                              row.ecoWarnings.length > 0 ||
                              topTransferRec ||
                              row.positions.some((p) => p.bucket !== "Unrestricted" && p.bucket !== "Blocked"
                                && !(p.bucket === "Quarantine" && row.quarantined > 0))
                                ? "Notes"
                                : undefined
                            }
                            className="shelf-notes"
                          >
                            {row.status !== "in_stock" && (
                              <span className={`status-signal ${row.onHand <= 0 ? "err" : "warn"}`}>
                                <span className="dot" />
                                <span>{stockLabel(row)}</span>
                              </span>
                            )}
                            {row.positions
                              .filter((p) => p.bucket !== "Unrestricted" && !(p.bucket === "Quarantine" && row.quarantined > 0)
                                && p.bucket !== "Blocked")
                              .map((p) => (
                                <div key={p.id} className="cell-muted">
                                  {BUCKET_META[p.bucket].plainLabel}
                                  {p.bucketQualifier ? ` · ${p.bucketQualifier}` : ""}
                                </div>
                              ))}
                            {row.ecoWarnings.map((warn) =>
                              warn.destination ? (
                                <button
                                  key={warn.label}
                                  type="button"
                                  className="record-link"
                                  style={{ display: "block", fontSize: "var(--text-xs)" }}
                                  data-testid={
                                    warn.destination === "eng.eco"
                                      ? `shelf-eco-warning-${row.partId}`
                                      : `shelf-wip-warning-${row.partId}`
                                  }
                                  onClick={(e) => {
                                    e.stopPropagation();
                                    if (warn.destination === "eng.eco") {
                                      if (warn.ecoId) emitNavHints({ "bomcad.eco.focusEcoId": warn.ecoId });
                                      navigate("eng.eco");
                                    } else {
                                      emitNavHints({
                                        "bomcad.mes.viewMode": "table",
                                        ...(warn.workOrderId
                                          ? {
                                              "bomcad.mes.focusWorkOrderId": warn.workOrderId,
                                              "bomcad.mes.focusWoId": warn.workOrderId,
                                            }
                                          : {}),
                                      });
                                      navigate("ops.mes");
                                    }
                                  }}
                                >
                                  {warn.label}
                                </button>
                              ) : (
                                <div key={warn.label} data-testid={`shelf-eco-warning-${row.partId}`} className="cell-muted">
                                  {warn.label}
                                </div>
                              ),
                            )}
                            {topTransferRec && (
                              <div className="cell-muted" data-testid={`shelf-rescue-badge-${row.partId}`}>
                                Move {topTransferRec.suggested_transfer_qty} from {topTransferRec.from_plant_id}
                              </div>
                            )}
                          </td>
                          <td className="row-actions align-right" style={{ whiteSpace: "nowrap" }} onClick={(e) => e.stopPropagation()}>
                            {front && counterAction && <button type="button" className="row-act-btn" style={{ marginInlineEnd: 4 }} title={counterAction.title}
                              data-testid={counterAction.testId} onClick={counterAction.onClick}>{counterAction.label}</button>}
                            <RowActionMenu
                              primary={front ?? counterAction}
                              secondary={secondary}
                              overflow={overflow}
                              menuLabel={`Actions for ${row.partId}`}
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
          )}

          {hasRecords && (filteredMultiPlantParts.length > 0 || multiPlantActiveTransfers.length > 0) && (
              <div className="card" data-testid="shelf-multi-plant-card">
                <div className="card-header" style={{ flexWrap: "wrap", gap: 8 }}>
                  <h2 className="card-title">
                    <span>Stock across plants</span>
                  </h2>
                  <div style={{ display: "inline-flex", alignItems: "center", gap: 8, flexWrap: "wrap" }}>
                    {canRequest && multiPlantPlants.length >= 2 && (
                      <button
                        type="button"
                        className="btn"
                        style={{ padding: "3px 9px", fontSize: "var(--text-xs)" }}
                        data-testid="shelf-open-expedite-modal-btn"
                        onClick={() => {
                          setManualTransferPartId(filteredMultiPlantParts[0]?.part_id ?? shelfRows[0]?.partId ?? "");
                          setManualTransferFromPlant(multiPlantPlants[0]?.plant_id ?? "");
                          setManualTransferToPlant(multiPlantPlants[1]?.plant_id ?? "");
                          setManualTransferQty("1");
                          setManualTransferNotes("");
                          setManualTransferOpen(true);
                        }}
                      >
                        <ArrowRightLeft size={11} />
                        <span>Request transfer</span>
                      </button>
                    )}
                  </div>
                </div>

                {filteredMultiPlantParts.length > 0 && (
                  <div className="table-wrap">
                    <table className="data-table stack-on-phone">
                      <thead>
                        <tr>
                          <th>Part</th>
                          <th>Stock by plant</th>
                          <th>Suggested move</th>
                          <th className="align-right" aria-label="Actions" />
                        </tr>
                      </thead>
                      <tbody>
                        {filteredMultiPlantParts.map((mp) => {
                          const rec = mp.transfer_recommendations[0] ?? null;
                          return (
                            <tr key={mp.part_id} data-testid={`multi-plant-part-row-${mp.part_id}`}>
                              <td className="lead-on-phone">
                                <div className="cell-focal">{mp.name !== mp.part_id ? mp.name : mp.part_id}</div>
                                {mp.name !== mp.part_id && (
                                  <div className="mono cell-muted" style={{ fontSize: "var(--text-xs)" }}>
                                    {mp.part_id}
                                  </div>
                                )}
                              </td>
                              <td data-label="Stock by plant">
                                {mp.by_plant.map((bp) => {
                                  const atp = parseDecimal(bp.net_atp);
                                  const inTransit = parseDecimal(bp.in_transit_in);
                                  return (
                                    <div key={`${mp.part_id}-${bp.plant_id}`} className="num">
                                      <span className="cell-muted">{bp.plant_id}</span> {bp.available} unreserved · {bp.transferable_qty} to spare
                                      {parseDecimal(bp.transfer_out_qty) > 0 && ` · ${bp.transfer_out_qty} for transfers`}
                                      {inTransit > 0 ? ` · ${bp.in_transit_in} on the way` : ""}
                                      {atp < 0 && (
                                        <span style={{ color: "var(--err-ink)" }}> · short {Math.abs(atp)}</span>
                                      )}
                                    </div>
                                  );
                                })}
                              </td>
                              <td data-label="Suggested move">
                                {rec ? (
                                  <span>
                                    {rec.suggested_transfer_qty} from {rec.from_plant_id} to {rec.to_plant_id}
                                    {rec.earliest_arrival && ` · arrives ${formatShortDate(rec.earliest_arrival)}`}
                                  </span>
                                ) : (
                                  <span className="cell-muted">Nothing to move</span>
                                )}
                              </td>
                              <td className="align-right" onClick={(e) => e.stopPropagation()}>
                                <RowActionMenu
                                  primary={
                                    rec && canRequest
                                      ? {
                                          label: requesting ? "Requesting…" : "Request transfer",
                                          disabled: requesting,
                                          testId: `shelf-expedite-transfer-${mp.part_id}-${rec.from_plant_id}-${rec.to_plant_id}`,
                                          onClick: () =>
                                            requestTransfer({
                                              partId: mp.part_id,
                                              fromPlantId: rec.from_plant_id,
                                              toPlantId: rec.to_plant_id,
                                              qty: rec.suggested_transfer_qty,
                                              requiredDate: rec.earliest_arrival,
                                            }),
                                        }
                                      : undefined
                                  }
                                  menuLabel={`Multi-plant actions for ${mp.part_id}`}
                                />
                              </td>
                            </tr>
                          );
                        })}
                      </tbody>
                    </table>
                  </div>
                )}

                {multiPlantActiveTransfers.length > 0 && (
                  <div
                    data-testid="shelf-active-transfers"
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
                      On the way between plants
                    </div>
                    <div className="table-wrap">
                      <table className="data-table stack-on-phone">
                        <thead>
                          <tr>
                            <th>Transfer</th>
                            <th>Part</th>
                            <th>From</th>
                            <th className="align-right">Shipped</th>
                            <th>Due</th>
                            <th>Status</th>
                            {caps.can_post_stock && <th className="align-right" aria-label="Actions" />}
                          </tr>
                        </thead>
                        <tbody>
                          {multiPlantActiveTransfers.map((t) => {
                            const statusNorm = String(t.status ?? "").trim().toLowerCase();
                            const isFinished =
                              statusNorm === "received" ||
                              statusNorm === "completed" ||
                              statusNorm === "closed" ||
                              statusNorm === "cancelled";
                            const transferId = t.transfer_id || t.sto_id;
                            const inTransitNum = parseDecimal(t.qty_in_transit);
                            const canReceiveRow = !isFinished && inTransitNum > 0;
                            const canShipRow = !isFinished && unshipped(t) > 0;
                            const isShipping = shippingTransferId === transferId;
                            const isReceiving = receivingTransferId === transferId;
                            return (
                              <tr key={transferId} data-testid={`shelf-active-sto-${transferId}`}>
                                <td className="mono" style={{ fontWeight: 650 }}>{transferId}</td>
                                <td data-label="Part" className="mono">{t.part_id}</td>
                                <td data-label="From">{t.from_plant_id} to {t.to_plant_id}</td>
                                <td data-label="Shipped" className="align-right num">
                                  {formatQty(parseDecimal(t.qty_received) + inTransitNum)} of {t.qty_ordered}
                                </td>
                                <td data-label="Due" className="num">{formatShortDate(t.due_date)}</td>
                                <td data-label="Status">
                                  {formatStatusLabel(t.status)}
                                  {t.priority && t.priority !== "normal" && (
                                    <span style={{ color: "var(--warn-ink)" }}> · {formatEnumLabel(t.priority)}</span>
                                  )}
                                </td>
                                {caps.can_post_stock && (
                                  <td className="align-right" style={{ whiteSpace: "nowrap" }}>
                                    {canReceiveRow || canShipRow ? (
                                      <div style={{ display: "inline-flex", gap: 6, justifyContent: "flex-end" }}>
                                        {canShipRow && (
                                          <button
                                            type="button"
                                            className={canReceiveRow ? "btn" : "btn btn-primary"}
                                            style={{ padding: "3px 10px", fontSize: "var(--text-xs)" }}
                                            data-testid={`shelf-ship-sto-${transferId}`}
                                            disabled={isShipping || isReceiving}
                                            onClick={() => setShipment(t)}
                                          >
                                            {isShipping ? "Shipping…" : "Ship"}
                                          </button>
                                        )}
                                        {canReceiveRow && (
                                          <button
                                            type="button"
                                            className="btn btn-primary"
                                            style={{ padding: "3px 10px", fontSize: "var(--text-xs)" }}
                                            data-testid={`shelf-receive-sto-${transferId}`}
                                            disabled={isReceiving || isShipping}
                                            onClick={() => void handleReceiveShelfTransfer(t)}
                                          >
                                            {isReceiving ? "Receiving…" : "Receive"}
                                          </button>
                                        )}
                                      </div>
                                    ) : (
                                      <span className="cell-muted">—</span>
                                    )}
                                  </td>
                                )}
                              </tr>
                            );
                          })}
                        </tbody>
                      </table>
                    </div>
                  </div>
                )}
              </div>
            )}
          {personalCopy && <StockInWorkspace />}
        </div>
      )}

      {subtab === "purchasing" && (
        <div
          data-testid="inv-purchasing-panel"
          style={{ display: "flex", flexDirection: "column", gap: "var(--gap-md)" }}
        >
          {purchaseOrders.length === 0 && openRequisitions.length === 0 ? (
            <div className="ops-empty" data-testid="purchasing-empty">
              {isLiveServerConnected && posQuery.isLoading ? (
                <p className="ops-empty-text">Loading purchase orders…</p>
              ) : (
                <>
                  <h2 className="ops-empty-title">No purchase orders yet</h2>
                  <p className="ops-empty-text">
                    Buy parts, shop supplies or outside work from your suppliers. When stock runs short, Planning
                    suggests what to buy.
                  </p>
                  <div className="ops-empty-actions">
                    {canCreateDraftPo && (
                      <button type="button" className="btn btn-primary" data-testid="new-po-btn" onClick={() => openNewPoModal()}>
                        <Plus size={13} />
                        <span>{canApprovePo ? "New Purchase Order" : "New Draft PO"}</span>
                      </button>
                    )}
                    {canCreateReq && (
                      <button
                        type="button"
                        className="btn"
                        data-testid="new-requisition-btn"
                        onClick={() => {
                          setNewReqInitialMode("stock");
                          setNewReqOpen(true);
                        }}
                      >
                        <span>Request a purchase</span>
                      </button>
                    )}
                  </div>
                </>
              )}
            </div>
          ) : (
            <>
              {purchaseOrders.length > 0 && (
                <div className="card">
                  <div className="table-wrap">
                    <table className="data-table stack-on-phone purchase-order-table">
                      <thead>
                        <tr>
                          <th>Supplier</th>
                          <th>For</th>
                          <th>Delivery</th>
                          <th className="align-right">Amount</th>
                          <th className="align-right" aria-label="Actions" />
                        </tr>
                      </thead>
                      <tbody>
                        {purchaseOrders.map((po) => {
                          const lines = po.lines ?? [];
                          const poTotal = sumPoLines(po);
                          const delivery = poDelivery(po);
                          const statusMeta = formatPoStatus(po.status);
                          const isDraft = (po.status ?? "").toLowerCase() === "draft";
                          const partial = (po.status ?? "").toLowerCase() === "partially_received";
                          const isOpen = isOpenPoStatus(po.status);
                          const vendorName = vendorNameById.get(po.vendor_id) ?? po.vendor_id;
                          const linkedWo = lines.find((l) => l.work_order_id)?.work_order_id;
                          const primary: RowActionItem | undefined =
                            isDraft && canApprovePo
                              ? {
                                  label: issuingPoId === po.id ? "Issuing…" : "Issue PO",
                                  disabled: issuingPoId === po.id,
                                  testId: `po-issue-btn-${po.id}`,
                                  onClick: () => void handleIssuePo(po),
                                }
                              : isOpen && !isDraft && canPostStock
                                ? {
                                    label: "Receive",
                                    disabled: lines.length === 0,
                                    testId: `po-receive-btn-${po.id}`,
                                    onClick: () => openReceivePoModal(po),
                                  }
                                : undefined;
                          const secondary: RowActionItem | undefined =
                            isOpen && (canApprovePo || canCreateDraftPo)
                              ? {
                                  label: "Expedite",
                                  testId: `po-reschedule-btn-${po.id}`,
                                  onClick: () => setExpeditingPo(po),
                                }
                              : undefined;
                          const overflow: RowActionItem[] = [];
                          if (isOpen && lines.length > 0 && canApprovePo) {
                            overflow.push({
                              label: "Edit lines",
                              testId: `po-edit-line-btn-${po.id}`,
                              onClick: () => openEditPoLineModal(po),
                            });
                          }
                          overflow.push({
                            label: downloadingPdfPoId === po.id ? "Preparing PDF…" : "Download PDF",
                            disabled: downloadingPdfPoId === po.id,
                            testId: `po-pdf-btn-${po.id}`,
                            onClick: () => void handleDownloadPoPdf(po),
                          });
                          if (isOpen && canApprovePo) {
                            overflow.push({
                              label: "Cancel PO",
                              tone: "danger",
                              dividerBefore: true,
                              testId: `po-cancel-btn-${po.id}`,
                              onClick: () => {
                                setCancellingPo(po);
                                setCancelPoReason("Order no longer needed");
                              },
                            });
                          }
                          return (
                            <tr
                              key={po.id}
                              className={selectedId === po.id ? "selected" : undefined}
                              data-testid={`po-row-${po.id}`}
                              onClick={() => inspectPo(po)}
                            >
                              <td className="lead-on-phone">
                                <div className="cell-focal">{vendorName}</div>
                                <div className="cell-muted" style={{ fontSize: "var(--text-xs)" }}>
                                  <span className="mono">{po.id}</span>
                                  {(isDraft || !isOpen || partial) && (
                                    <span> · {statusMeta.label}</span>
                                  )}
                                </div>
                              </td>
                              <td data-label="For">
                                {lines.length === 0
                                  ? "No lines yet"
                                  : lines.length === 1
                                    ? `${lines[0].qty_ordered} ${lines[0].unit} ${lines[0].description || lines[0].item_id}`
                                    : `${lines[0].description || lines[0].item_id} and ${lines.length - 1} more`}
                                {partial && lines.length === 1 && (
                                  <div className="cell-muted" style={{ fontSize: "var(--text-xs)" }}>
                                    {lines[0].qty_received} received · {formatQty(Math.max(0, parseDecimal(lines[0].qty_ordered) - parseDecimal(lines[0].qty_received ?? "0")))} still due
                                  </div>
                                )}
                                {linkedWo && (
                                  <div className="cell-muted" style={{ fontSize: "var(--text-xs)" }}>
                                    For work order <span className="mono">{linkedWo}</span>
                                  </div>
                                )}
                              </td>
                              <td data-label="Delivery">
                                {delivery.requiredDate && (
                                  <div className="num">Needed {formatShortDate(delivery.requiredDate)}</div>
                                )}
                                {!delivery.confirmedDate && po.expected_date && po.expected_date !== delivery.requiredDate && (
                                  <div className="num">Expected {formatShortDate(po.expected_date)}</div>
                                )}
                                {delivery.confirmedDate && (
                                  <div className="num">Promised {formatShortDate(delivery.confirmedDate)}</div>
                                )}
                                {!delivery.requiredDate && !delivery.confirmedDate && (!isOpen || isDraft) && "—"}
                                {isOpen && !isDraft && (
                                  <span
                                    className={`status-signal ${SIGNAL_BY_TONE[delivery.delta.tone] ?? "neutral"}`}
                                    data-testid={`po-delta-badge-${po.id}`}
                                    style={{ fontSize: "var(--text-xs)" }}
                                  >
                                    <span className="dot" />
                                    <span>{delivery.delta.label}</span>
                                  </span>
                                )}
                              </td>
                              <td className="align-right money" data-label="Amount" style={{ fontWeight: 600 }}>
                                {formatMoney(poTotal, po.currency)}
                                {partial && (
                                  <div className="cell-muted" style={{ fontSize: "var(--text-xs)" }}>
                                    {formatMoney(sumPoLines(po, "outstanding"), po.currency)} on order
                                  </div>
                                )}
                              </td>
                              <td className="row-actions align-right" onClick={(e) => e.stopPropagation()}>
                                <RowActionMenu
                                  primary={primary}
                                  secondary={secondary}
                                  overflow={overflow}
                                  menuLabel={`Actions for ${po.id}`}
                                />
                              </td>
                            </tr>
                          );
                        })}
                      </tbody>
                    </table>
                  </div>
                </div>
              )}

              {openRequisitions.length > 0 && (
                <div className="card" data-testid="purchase-requisitions-panel">
                  <div className="card-header">
                    <h2 className="card-title">
                      <span>Requests to order</span>
                    </h2>
                  </div>
                  <div className="table-wrap">
                    <table className="data-table stack-on-phone">
                      <thead>
                        <tr>
                          <th>Item</th>
                          <th className="align-right">Quantity</th>
                          <th>Needed by</th>
                          <th>Supplier</th>
                          <th className="align-right" aria-label="Actions" />
                        </tr>
                      </thead>
                      <tbody>
                        {openRequisitions.map((req) => {
                          const isBusy = convertingReqId === req.id;
                          const reqCat = String(req.item_category ?? "stock").toLowerCase();
                          const bqMeta = buyerQueueOpenPrById.get(req.id);
                          const isNonStockPr =
                            reqCat === "non_stock" ||
                            reqCat === "service" ||
                            Boolean(bqMeta?.is_non_stock) ||
                            req.id.toUpperCase().startsWith("PR-NS-");
                          const estimate =
                            req.estimated_unit_cost && parseDecimal(req.estimated_unit_cost) > 0
                              ? `about ${formatMoney(req.estimated_unit_cost, req.currency || companyCurrency)} each`
                              : "";
                          return (
                            <tr key={req.id} data-testid={`pr-row-${req.id}`}>
                              <td className="lead-on-phone">
                                <div className="cell-focal">
                                  {req.description && req.description !== req.item_id ? req.description : req.item_id}
                                </div>
                                <div className="cell-muted" style={{ fontSize: "var(--text-xs)" }}>
                                  {[
                                    req.id,
                                    reqCat === "non_stock" ? "Non-stock" : reqCat === "service" ? "Service" : "",
                                    req.work_order_id ? `for ${req.work_order_id}` : "",
                                    req.cost_center ? `cost center ${req.cost_center}` : "",
                                    estimate,
                                  ]
                                    .filter(Boolean)
                                    .join(" · ")}
                                </div>
                              </td>
                              <td data-label="Quantity" className="align-right num">
                                {req.qty} {req.unit}
                              </td>
                              <td data-label="Needed by" className="num">{formatShortDate(req.needed_date)}</td>
                              <td data-label="Supplier" onClick={(e) => e.stopPropagation()}>
                                {supplierForRequest(req)}
                              </td>
                              <td className="row-actions align-right" onClick={(e) => e.stopPropagation()}>
                                <RowActionMenu
                                  primary={
                                    canApprovePo
                                      ? {
                                          label: isBusy ? "Ordering…" : "Order",
                                          disabled: isBusy || !bqMeta?.ready_to_convert || !requisitionVendor(req),
                                          title: bqMeta?.pending_one_time_vendor_request_id
                                            ? "Approve the new supplier in the buyer queue first"
                                            : undefined,
                                          testId: `pr-convert-btn-${req.id}`,
                                          onClick: () => void handleConvertReqToPo(req),
                                        }
                                      : undefined
                                  }
                                  secondary={
                                    isNonStockPr && isLiveServerConnected
                                      ? {
                                          label: "History",
                                          testId: `pr-trace-btn-${req.id}`,
                                          onClick: () => setTracePrId(req.id),
                                        }
                                      : undefined
                                  }
                                  menuLabel={`Actions for ${req.id}`}
                                />
                              </td>
                            </tr>
                          );
                        })}
                      </tbody>
                    </table>
                  </div>
                </div>
              )}
            </>
          )}
        </div>
      )}

      {subtab === "buyer-queue" && (
        <div
          data-testid="inv-buyer-queue-panel"
          style={{ display: "flex", flexDirection: "column", gap: "var(--gap-md)" }}
        >
          <div className="kpi-grid">
            <div className="kpi-card">
              <span className="kpi-label">Open Requisitions</span>
              <span className="kpi-value mono num">{buyerQueueSummary.openPrCount}</span>
              <span className="kpi-sub">
                {buyerQueueSummary.nonStockPrCount} non-stock
              </span>
            </div>
            <div className="kpi-card">
              <span className="kpi-label">Pending One-Time Vendors</span>
              <span
                className="kpi-value mono num"
                style={{ color: pendingOtvCount > 0 ? "var(--status-orange)" : "var(--status-green)" }}
              >
                {pendingOtvCount}
              </span>
              <span className="kpi-sub">Awaiting procurement or finance approval</span>
            </div>
            <div className="kpi-card">
              <span className="kpi-label">Draft POs Awaiting Issue</span>
              <span className="kpi-value mono num">{buyerQueueSummary.draftPoCount}</span>
              <span className="kpi-sub">Ready for buyer release</span>
            </div>
            <div className="kpi-card">
              <span className="kpi-label">Total Queue Value</span>
              <span className="kpi-value money">
                {formatMoney(buyerQueueSummary.totalQueueValue, companyCurrency)}
              </span>
              <span className="kpi-sub">Open PRs + draft POs</span>
            </div>
          </div>

          {/* One-Time Vendor Requests */}
          <div className="card" data-testid="buyer-queue-otv-card">
            <div className="card-header" style={{ flexWrap: "wrap", gap: 8 }}>
              <h2 className="card-title">
                <UserCheck size={14} />
                <span>One-Time Vendor Requests</span>
              </h2>
              <div className="chip-group" role="group" aria-label="Filter one-time vendor requests">
                {(["all", "pending", "approved", "rejected"] as const).map((st) => (
                  <button
                    key={st}
                    type="button"
                    className={`filter-chip${otvStatusFilter === st ? " active" : ""}`}
                    onClick={() => setOtvStatusFilter(st)}
                  >
                    {st === "all" ? `All (${otvRequests.length})` : formatStatusLabel(st)}
                  </button>
                ))}
              </div>
            </div>
            {filteredOtvRequests.length === 0 ? (
              <div className="card-body" style={{ fontSize: "var(--text-sm)", color: "var(--text-secondary)" }}>
                No one-time vendor requests in this filter. Submit a non-stock requisition with a new supplier to route onboarding approval here.
              </div>
            ) : (
              <div className="table-wrap">
                <table className="data-table stack-on-phone">
                  <thead>
                    <tr>
                      <th>Request #</th>
                      <th>Vendor &amp; Contact</th>
                      <th>Tax ID / Terms</th>
                      <th>Linked PR</th>
                      <th>Status</th>
                      <th className="align-right">Actions</th>
                    </tr>
                  </thead>
                  <tbody>
                    {filteredOtvRequests.map((otv) => {
                      const isPending = otv.status === "pending";
                      const isBusy = busyOtvId === otv.id;
                      const overflow: RowActionItem[] = [];
                      if (otv.linked_pr_id && isLiveServerConnected) {
                        overflow.push({
                          label: "Non-Stock Trace",
                          testId: `otv-trace-btn-${otv.id}`,
                          onClick: () => setTracePrId(otv.linked_pr_id!),
                        });
                      }
                      return (
                        <tr key={otv.id} data-testid={`otv-row-${otv.id}`}>
                          <td className="mono" style={{ fontWeight: 700 }}>{otv.id}</td>
                          <td data-label="Vendor & Contact">
                            <div style={{ fontWeight: 600 }}>{otv.vendor_name}</div>
                            <div style={{ fontSize: "var(--text-xs)", color: "var(--text-secondary)" }}>
                              {[otv.email, otv.justification].filter(Boolean).join(" · ") || "—"}
                            </div>
                          </td>
                          <td data-label="Tax ID / Terms" className="mono" style={{ fontSize: "var(--text-xs)" }}>
                            <div>{otv.tax_id || "—"}</div>
                            <div style={{ color: "var(--text-muted)" }}>
                              Net {otv.payment_terms_days ?? 30}d
                            </div>
                          </td>
                          <td data-label="Linked PR" className="mono">
                            {otv.linked_pr_id ? (
                              <span className="badge badge-neutral mono">{otv.linked_pr_id}</span>
                            ) : (
                              "—"
                            )}
                          </td>
                          <td data-label="Status">
                            <span
                              className={`badge ${
                                otv.status === "approved"
                                  ? "badge-green"
                                  : otv.status === "rejected"
                                    ? "badge-red"
                                    : "badge-amber"
                              }`}
                            >
                              {formatStatusLabel(otv.status)}
                            </span>
                            {otv.approved_vendor_id && (
                              <div className="mono" style={{ fontSize: 10.5, color: "var(--text-muted)", marginTop: 2 }}>
                                Vendor {otv.approved_vendor_id}
                              </div>
                            )}
                            {otv.rejection_reason && (
                              <div style={{ fontSize: 10.5, color: "var(--status-red)", marginTop: 2 }}>
                                {otv.rejection_reason}
                              </div>
                            )}
                          </td>
                          <td className="align-right" onClick={(e) => e.stopPropagation()}>
                            <RowActionMenu
                              primary={
                                isPending && canDecideOtv
                                  ? {
                                      label: isBusy ? "Approving…" : "Approve",
                                      disabled: isBusy,
                                      testId: `otv-approve-btn-${otv.id}`,
                                      onClick: () => void handleApproveOtv(otv),
                                    }
                                  : undefined
                              }
                              secondary={
                                isPending && canDecideOtv
                                  ? {
                                      label: "Reject",
                                      tone: "danger",
                                      disabled: isBusy,
                                      testId: `otv-reject-btn-${otv.id}`,
                                      onClick: () => {
                                        setRejectingOtv(otv);
                                        setRejectOtvReason("");
                                      },
                                    }
                                  : undefined
                              }
                              overflow={overflow}
                              menuLabel={`Actions for ${otv.id}`}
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

          {/* Unified Buyer Queue Open PRs */}
          <div className="card" data-testid="buyer-queue-prs-card">
            <div className="card-header">
              <h2 className="card-title">
                <ClipboardCheck size={14} />
                <span>Open Requisitions in Queue</span>
              </h2>
              <span className="badge badge-teal mono">{buyerQueueOpenPrs.length} open</span>
            </div>
            {buyerQueueOpenPrs.length === 0 ? (
              <div className="card-body" style={{ fontSize: "var(--text-sm)", color: "var(--text-secondary)" }}>
                No open requisitions waiting in the buyer queue.
              </div>
            ) : (
              <div className="table-wrap">
                <table className="data-table stack-on-phone">
                  <thead>
                    <tr>
                      <th>PR #</th>
                      <th>Description &amp; Accounting</th>
                      <th className="align-right">Qty / Est Total</th>
                      <th>Supplier / Status</th>
                      <th>Needed</th>
                      <th className="align-right">Actions</th>
                    </tr>
                  </thead>
                  <tbody>
                    {buyerQueueOpenPrs.map((pr) => {
                      const prId = pr.pr_id || pr.id;
                      const isBusy = convertingReqId === prId;
                      const reqRecord: ExtendedRequisitionRecord = pr.requisition ?? {
                        id: prId,
                        company: activeCompany,
                        plant_id: pr.plant_id,
                        item_id: pr.item_id,
                        qty: pr.qty,
                        unit: pr.unit,
                        needed_date: pr.needed_date,
                        status: pr.status as ExtendedRequisitionRecord["status"],
                        item_category: pr.item_category,
                        preferred_vendor_id: pr.preferred_vendor_id ?? undefined,
                        description: pr.description ?? undefined,
                        expense_account: pr.expense_account ?? undefined,
                        cost_center: pr.cost_center ?? undefined,
                        work_order_id: pr.work_order_id ?? undefined,
                        estimated_unit_cost: pr.estimated_unit_cost,
                      };
                      return (
                        <tr key={prId} data-testid={`buyer-queue-pr-row-${prId}`}>
                          <td className="mono nowrap" style={{ fontWeight: 700, whiteSpace: "nowrap" }}>{prId}</td>
                          <td data-label="Description & Accounting">
                            <div style={{ display: "flex", alignItems: "center", gap: 5, flexWrap: "wrap" }}>
                              <span style={{ fontWeight: 600 }}>
                                {pr.description || pr.item_id}
                              </span>
                              {pr.is_non_stock && <span className="badge badge-amber">Non-Stock</span>}
                              {pr.urgency && pr.urgency !== "routine" && (
                                <span
                                  className={`badge ${pr.urgency === "line_down" ? "badge-red" : "badge-orange"}`}
                                >
                                  {formatEnumLabel(pr.urgency)}
                                </span>
                              )}
                            </div>
                            <div className="mono" style={{ fontSize: "var(--text-xs)", color: "var(--text-muted)", marginTop: 2 }}>
                              {[
                                pr.expense_account ? `Acct ${pr.expense_account}` : "",
                                pr.cost_center ? `CC ${pr.cost_center}` : "",
                                pr.work_order_id ? `WO ${pr.work_order_id}` : "",
                              ]
                                .filter(Boolean)
                                .join(" · ") || pr.plant_id}
                            </div>
                          </td>
                          <td data-label="Qty / Est Total" className="align-right mono num">
                            <div>{pr.qty} {pr.unit}</div>
                            <div style={{ fontSize: "var(--text-xs)", color: "var(--text-muted)" }}>
                              {formatMoney(pr.estimated_total ?? "0", companyCurrency)}
                            </div>
                          </td>
                          <td data-label="Supplier / Status">
                            {supplierForRequest(reqRecord)}
                          </td>
                          <td data-label="Needed" className="mono date-cell">{pr.needed_date}</td>
                          <td className="align-right" onClick={(e) => e.stopPropagation()}>
                            <RowActionMenu
                              primary={
                                canApprovePo
                                  ? {
                                      label: isBusy ? "Converting…" : "Convert to PO",
                                      disabled: isBusy || !pr.ready_to_convert || !requisitionVendor(reqRecord),
                                      title: !pr.ready_to_convert
                                        ? "Approve pending one-time vendor first"
                                        : undefined,
                                      testId: `buyer-queue-convert-pr-${prId}`,
                                      onClick: () => void handleConvertReqToPo(reqRecord),
                                    }
                                  : undefined
                              }
                              secondary={
                                pr.is_non_stock
                                  ? {
                                      label: "Trace",
                                      testId: `buyer-queue-trace-pr-${prId}`,
                                      onClick: () => setTracePrId(prId),
                                    }
                                  : undefined
                              }
                              menuLabel={`Buyer queue actions for ${prId}`}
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

          {/* Draft Purchase Orders in Buyer Queue */}
          <div className="card" data-testid="buyer-queue-draft-pos-card">
            <div className="card-header">
              <h2 className="card-title">
                <ShoppingCart size={14} />
                <span>Draft Purchase Orders Awaiting Issue</span>
              </h2>
              <span className="badge badge-neutral mono">{buyerQueueDraftPos.length} draft</span>
            </div>
            {buyerQueueDraftPos.length === 0 ? (
              <div className="card-body" style={{ fontSize: "var(--text-sm)", color: "var(--text-secondary)" }}>
                No draft purchase orders waiting to be issued.
              </div>
            ) : (
              <div className="table-wrap">
                <table className="data-table stack-on-phone">
                  <thead>
                    <tr>
                      <th>PO #</th>
                      <th>Vendor</th>
                      <th>Scope</th>
                      <th className="align-right">Total</th>
                      <th>Expected</th>
                      <th className="align-right">Actions</th>
                    </tr>
                  </thead>
                  <tbody>
                    {buyerQueueDraftPos.map((po) => {
                      const poId = po.po_id || po.id;
                      const linkedPr = po.linked_pr_ids?.[0] ?? null;
                      const targetPo: PurchaseOrderRecord = po.purchase_order ?? {
                        id: poId,
                        company: activeCompany,
                        plant_id: po.plant_id,
                        vendor_id: po.vendor_id,
                        order_date: po.order_date,
                        expected_date: po.expected_date ?? undefined,
                        currency: po.currency,
                        status: po.status as PurchaseOrderRecord["status"],
                        lines: [],
                      };
                      return (
                        <tr key={poId} data-testid={`buyer-queue-draft-po-${poId}`}>
                          <td className="mono nowrap" style={{ fontWeight: 700, whiteSpace: "nowrap" }}>{poId}</td>
                          <td data-label="Vendor">{po.vendor_name || po.vendor_id}</td>
                          <td data-label="Scope">
                            <div style={{ display: "flex", gap: 4, flexWrap: "wrap" }}>
                              <span className="badge badge-neutral mono">
                                {po.line_count} line{po.line_count === 1 ? "" : "s"}
                              </span>
                              {po.is_non_stock && <span className="badge badge-amber">Non-Stock</span>}
                              {po.linked_work_order_ids.map((wid) => (
                                <span key={wid} className="badge badge-teal mono">WO {wid}</span>
                              ))}
                            </div>
                          </td>
                          <td data-label="Total" className="align-right money">{formatMoney(po.total_value, po.currency)}</td>
                          <td data-label="Expected" className="mono date-cell">{po.expected_date || "—"}</td>
                          <td className="align-right" onClick={(e) => e.stopPropagation()}>
                            <RowActionMenu
                              primary={
                                canApprovePo
                                  ? {
                                      label: issuingPoId === poId ? "Issuing…" : "Issue PO",
                                      disabled: issuingPoId === poId,
                                      testId: `buyer-queue-issue-po-${poId}`,
                                      onClick: () => void handleIssuePo(targetPo),
                                    }
                                  : undefined
                              }
                              secondary={
                                linkedPr && po.is_non_stock
                                  ? {
                                      label: "Trace",
                                      testId: `buyer-queue-trace-po-${poId}`,
                                      onClick: () => setTracePrId(linkedPr),
                                    }
                                  : undefined
                              }
                              menuLabel={`Draft PO actions for ${poId}`}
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

      {subtab === "remnants" && (
        <div className="card" data-testid="inv-remnants-panel">
          <div className="card-header" style={{ flexWrap: "wrap", gap: 8 }}>
            <h2 className="card-title">
              <Scissors size={14} />
              <span>Heat-Tracked Bar Stock Remnants</span>
            </h2>
            <div style={{ display: "inline-flex", alignItems: "center", gap: 8, flexWrap: "wrap" }}>
              <label style={{ display: "inline-flex", alignItems: "center", gap: 5, fontSize: "var(--text-xs)" }}>
                <span>Order ID:</span>
                <input
                  className="input mono"
                  style={{ width: 162 }}
                  list="remnant-orders"
                  placeholder="Work order"
                  value={cutOrderId}
                  onChange={(e) => setCutOrderId(e.target.value)}
                  aria-label="Work Order ID for saw cut"
                />
              </label>
              <label style={{ display: "inline-flex", alignItems: "center", gap: 5, fontSize: "var(--text-xs)" }}>
                <span>Blanks:</span>
                <input
                  type="number"
                  min={1}
                  className="input mono num"
                  style={{ width: 58 }}
                  value={cutBlankCount}
                  onChange={(e) => setCutBlankCount(e.target.value)}
                  aria-label="Blank count"
                />
              </label>
              <label style={{ display: "inline-flex", alignItems: "center", gap: 5, fontSize: "var(--text-xs)" }}>
                <span>Cut (in):</span>
                <input
                  className="input mono num"
                  style={{ width: 102 }}
                  value={cutLengthIn}
                  onChange={(e) => setCutLengthIn(e.target.value)}
                  aria-label="Cut length inches"
                />
              </label>
              <label style={{ display: "inline-flex", alignItems: "center", gap: 5, fontSize: "var(--text-xs)" }}>
                <span>Kerf (in):</span>
                <input
                  className="input mono num"
                  style={{ width: 90 }}
                  value={sawKerfOverrideIn}
                  onChange={(e) => setSawKerfOverrideIn(e.target.value)}
                  aria-label="Saw kerf override inches"
                />
              </label>
            </div>
          </div>
          <DataTable
            data={remnants}
            columns={remnantColumns}
            getRowId={(r) => r.id}
            selectedId={selectedId}
            emptyMessage="No bar stock or remnants tracked yet. Receive bar stock with heat lots and MTR certificates to cut blanks and restock usable drops."
            onSelectRow={(rem) => {
              setSelectedId(rem.id);
              const statusMeta = REMNANT_STATUS_META[rem.status];
              inspect({
                id: rem.id,
                kind: "Bar remnant",
                area: "operations",
                title: `${rem.material} · ${rem.profile}`,
                status: { label: statusMeta.label, tone: statusMeta.tone },
                deepLink: `bomcad://${activeTenant}/operations/remnants/${rem.id}`,
                sections: [
                  {
                    title: "Traceability & Drop Length",
                    items: [
                      { label: "Heat Lot", value: rem.heatLot, mono: true },
                      {
                        label: "MTR Certificate",
                        value: rem.mtrId ?? "Missing MTR",
                        mono: Boolean(rem.mtrId),
                        tone: rem.mtrId ? "green" : "red",
                      },
                      { label: "Rack Bin", value: rem.rackBin, mono: true },
                      { label: "Status", value: statusMeta.label, tone: statusMeta.tone },
                      { label: "Remaining Length", value: `${rem.remainingIn} in`, mono: true },
                      { label: "Original Bar", value: `${rem.originalIn} in`, mono: true },
                    ],
                  },
                ],
              });
            }}
          />
        </div>
      )}

      {subtab === "movements" && (
        <div className="card" data-testid="inv-movements-panel">
          <div className="frontline-table-toolbar">
            <div style={{ display: "flex", alignItems: "center", gap: 8, flexWrap: "wrap" }}>
              <input
                type="search"
                className="input mono"
                style={{ width: 220 }}
                value={mvtPartFilter}
                onChange={(e) => setMvtPartFilter(e.target.value)}
                placeholder="Filter by part ID…"
                aria-label="Filter stock movements by part ID"
              />
              <span className="badge badge-neutral mono">{movementsList.length} movements</span>
            </div>
            {!inBrowserSample && <button
              type="button"
              className="btn"
              onClick={() => void movementsQuery.refetch()}
              disabled={movementsQuery.isFetching}
            >
              <RefreshCw size={12} />
              <span>Refresh</span>
            </button>}
          </div>

          {movementsList.length === 0 ? (
            <div className="card-body" style={{ color: "var(--text-secondary)", fontSize: "var(--text-sm)" }}>
              {inBrowserSample ? <button type="button" className="btn" onClick={() => {
                setSubtab("shelf");
                setCounting("new");
              }}>Add your first item</button> : isLiveServerConnected && movementsQuery.isLoading
                ? "Loading stock movement history…"
                : "No stock movements recorded yet. Post a movement, receive a purchase order, or issue materials to a work order to build the audit trail."}
            </div>
          ) : (
            <div className="table-wrap">
              <table className="data-table stack-on-phone">
                <thead>
                  <tr>
                    <th>Date</th>
                    <th>Type / Code</th>
                    <th>Part</th>
                    <th>Plant / Location</th>
                    <th className="align-right">Qty</th>
                    <th className="align-right">Unit Cost</th>
                    <th>Reference</th>
                  </tr>
                </thead>
                <tbody>
                  {movementsList.map((m) => {
                    const qtyNum = parseDecimal(m.qty);
                    const label = formatMovementLabel(m, profileConfig.showHanaTabs);
                    const receipt = m.counter_receipt;
                    const orderId = receipt?.order_id || m.order_id;
                    const openReceipt = () => {
                      if (!receipt) return;
                      emitNavHints({ "bomcad.books.focusInvoiceId": receipt.id, "bomcad.books.invoiceDate": receipt.date });
                      navigate("books.money-in");
                    };
                    return (
                      <tr
                        key={m.id}
                        className={selectedId === m.id ? "selected" : undefined}
                        onClick={() => {
                          setSelectedId(m.id);
                          inspect({
                            id: m.id,
                            kind: `Stock Movement · ${m.sap_code}`,
                            area: "operations",
                            title: `${m.part_id} (${m.qty} ${m.unit})`,
                            status: {
                              label: m.reversed ? "Reversed" : label,
                              tone: m.reversed ? "red" : qtyNum >= 0 ? "green" : "orange",
                            },
                            deepLink: `bomcad://${activeTenant}/operations/inventory/movements/${m.id}`,
                            sections: [
                              {
                                title: "Movement Details",
                                items: [
                                  { label: "Posting Date", value: m.date, mono: true },
                                  { label: "Code", value: m.sap_code || m.movement_type, mono: true },
                                  { label: "Part ID", value: m.part_id, mono: true },
                                  { label: "Plant / Location", value: `${m.plant} · ${m.sloc}`, mono: true },
                                  { label: "Quantity", value: `${m.qty} ${m.unit}`, mono: true },
                                  { label: "Unit Cost", value: formatMoney(m.unit_cost, m.currency), mono: true },
                                  { label: "Total Value", value: formatMoney(m.total_value, m.currency), mono: true },
                                  ...(receipt ? [{ label: "Receipt", value: receipt.id, mono: true }]
                                    : m.reference ? [{ label: "Reference", value: m.reference, mono: true }] : []),
                                  ...(orderId ? [{ label: "Order", value: orderId, mono: true }] : []),
                                  ...(m.reason ? [{ label: "Reason", value: m.reason }] : []),
                                ],
                                actions: receipt ? [{ label: "Open receipt in Books", onClick: openReceipt }] : undefined,
                              },
                            ],
                          });
                        }}
                      >
                        <td className="mono date-cell">{m.date}</td>
                        <td data-label="Type / Code">
                          <span className={`badge ${qtyNum >= 0 ? "badge-green" : "badge-orange"}`}>
                            {label}
                          </span>
                        </td>
                        <td data-label="Part" className="mono" style={{ fontWeight: 700 }}>
                          {m.part_id}
                        </td>
                        <td data-label="Plant / Location" className="mono">
                          {m.plant} · {m.sloc}
                        </td>
                        <td data-label="Qty" className={`align-right mono num ${qtyNum < 0 ? "money-neg" : "money-pos"}`} style={{ fontWeight: 700 }}>
                          {qtyNum > 0 ? `+${m.qty}` : m.qty} {m.unit}
                        </td>
                        <td data-label="Unit Cost" className="align-right money">{formatMoney(m.unit_cost, m.currency)}</td>
                        <td data-label="Reference" className="mono" style={{ color: "var(--text-secondary)" }}>
                          {receipt ? <button type="button" className="btn-link" aria-label={`Open receipt ${receipt.id}`}
                            onClick={e => { e.stopPropagation(); openReceipt(); }}>{receipt.id}</button>
                            : m.reference || m.order_id || "—"}
                        </td>
                      </tr>
                    );
                  })}
                </tbody>
              </table>
            </div>
          )}
        </div>
      )}

      {subtab === "reconcile" && (
        <div data-testid="inv-reconcile-panel" style={{ display: "flex", flexDirection: "column", gap: "var(--gap-md)" }}>
          {isLiveServerConnected && reconcileQuery.isLoading ? (
            <p className="cell-muted">Adding up stock and the inventory accounts…</p>
          ) : (() => {
            const offlinePreviewBuckets = [
              { account: "1300", label: "Raw materials and bar stock", subledger_value: "314.47", gl_value: "314.47", variance: "0.00", verified: true },
              { account: "1310", label: "Work in process", subledger_value: "1781.25", gl_value: "1781.25", variance: "0.00", verified: true },
              { account: "1320", label: "Finished goods", subledger_value: "1989.90", gl_value: "1989.90", variance: "0.00", verified: true },
            ];
            const stockTotal = reconcileData?.subledger_total ?? (isLiveServerConnected ? "0.00" : "4085.62");
            const booksTotal = reconcileData?.gl_total ?? (isLiveServerConnected ? "0.00" : "4085.62");
            const difference = reconcileData?.variance ?? "0.00";
            const matches = reconcileData ? reconcileData.verified : !isLiveServerConnected;
            const rows = isLiveServerConnected
              ? (reconcileData?.buckets ?? [])
              : (reconcileData?.buckets ?? offlinePreviewBuckets);
            if (rows.length === 0) {
              return (
                <div className="ops-empty">
                  <h2 className="ops-empty-title">Nothing to value yet</h2>
                  <p className="ops-empty-text">
                    Once stock is received or a work order is finished, its value is set here beside the inventory
                    accounts in your books.
                  </p>
                </div>
              );
            }
            return (
              <div className="card">
                <div className="card-header">
                  <h2 className="card-title">
                    <span>Stock value against the books</span>
                  </h2>
                  <span
                    className={`status-signal ${matches ? "ok" : "err"}`}
                    data-testid={matches ? "gl-proof-verified-badge" : "gl-proof-variance-badge"}
                  >
                    <span className="dot" />
                    <span>{matches ? "Matches the books" : `Off by ${formatMoney(difference)}`}</span>
                  </span>
                </div>
                <div className="table-wrap">
                  <table className="data-table stack-on-phone">
                    <thead>
                      <tr>
                        <th>Account</th>
                        <th className="align-right">Stock value</th>
                        <th className="align-right">In the books</th>
                        <th className="align-right">Difference</th>
                      </tr>
                    </thead>
                    <tbody>
                      {rows.map((bucket) => (
                        <tr key={bucket.account}>
                          <td className="lead-on-phone">
                            <span className="mono cell-muted">{bucket.account}</span> {bucket.label}
                          </td>
                          <td data-label="Stock value" className="align-right money">
                            {formatMoney(bucket.subledger_value)}
                          </td>
                          <td data-label="In the books" className="align-right money">
                            {formatMoney(bucket.gl_value)}
                          </td>
                          <td
                            data-label="Difference"
                            className="align-right money"
                            style={{ color: bucket.verified ? "var(--ink-muted)" : "var(--err-ink)" }}
                          >
                            {bucket.verified ? "—" : formatMoney(bucket.variance)}
                          </td>
                        </tr>
                      ))}
                      <tr>
                        <td className="lead-on-phone" style={{ fontWeight: 600 }}>
                          Total
                        </td>
                        <td data-label="Stock value" className="align-right money" style={{ fontWeight: 600 }}>
                          {formatMoney(stockTotal)}
                        </td>
                        <td data-label="In the books" className="align-right money" style={{ fontWeight: 600 }}>
                          {formatMoney(booksTotal)}
                        </td>
                        <td
                          data-label="Difference"
                          className="align-right money"
                          style={{ fontWeight: 600, color: matches ? "var(--ink-muted)" : "var(--err-ink)" }}
                        >
                          {matches ? "—" : formatMoney(difference)}
                        </td>
                      </tr>
                    </tbody>
                  </table>
                </div>
              </div>
            );
          })()}
        </div>
      )}

      {subtab === "hana-mmbe" && profileConfig.showHanaTabs && (
        <div data-testid="hana-mmbe-matrix" style={{ display: "flex", flexDirection: "column", gap: "var(--gap-md)" }}>
          {expiredMmbeRows.length > 0 && (
            <div className="banner banner-warn">
              <AlertTriangle size={15} style={{ flexShrink: 0 }} />
              <span>
                {expiredMmbeRows
                  .map(
                    (r) =>
                      `Batch ${r.batchOrOwner} of ${r.material} (${r.qty} ${r.unit}) expired${r.expiryDate ? ` ${formatShortDate(r.expiryDate, true)}` : ""}`,
                  )
                  .join("; ")}
                . Planning and promise dates leave expired batches out.
              </span>
            </div>
          )}

          <div className="card">
            {mmbeMaterials.length > 1 && (
              <div className="filter-bar ops-card-filters">
                <select
                  className="select inline-select"
                  aria-label="Material"
                  value={mmbeFilter}
                  onChange={(e) => setMmbeFilter(e.target.value)}
                >
                  <option value="all">Every material</option>
                  {mmbeMaterials.map((mat) => (
                    <option key={mat} value={mat}>
                      {mat}
                    </option>
                  ))}
                </select>
              </div>
            )}
            {filteredMmbeRows.length === 0 ? (
              <div className="ops-empty">
                <p className="ops-empty-text">
                  {hanaSpecialStockQuery.isLoading ? "Loading stock from SAP…" : "No stock came across from SAP."}
                </p>
              </div>
            ) : (
              <div className="table-wrap">
                <table className="data-table stack-on-phone">
                  <thead>
                    <tr>
                      <th>Material</th>
                      <th>Kind</th>
                      <th>Plant</th>
                      <th>Batch or owner</th>
                      <th className="align-right">Quantity</th>
                      <th className="align-right">Value</th>
                      <th>Planning</th>
                    </tr>
                  </thead>
                  <tbody>
                    {filteredMmbeRows.map((row) => (
                      <tr
                        key={row.id}
                        className={selectedId === row.id ? "selected" : undefined}
                        data-testid={`mmbe-row-${row.id}`}
                        onClick={() => inspectMmbeRow(row)}
                      >
                        <td className="mono lead-on-phone" style={{ fontWeight: 600 }}>
                          {row.material}
                        </td>
                        <td data-label="Kind">{row.bucketLabel}</td>
                        <td data-label="Plant" className="num">
                          {row.plant}
                          {row.sloc && <span className="cell-muted"> · {row.sloc}</span>}
                        </td>
                        <td data-label="Batch or owner">
                          <div>{row.batchOrOwner}</div>
                          {row.zzHeatLot && (
                            <div className="cell-muted" style={{ fontSize: "var(--text-xs)" }}>
                              Heat lot {row.zzHeatLot}
                            </div>
                          )}
                        </td>
                        <td data-label="Quantity" className="align-right num">
                          {row.qty} {row.unit}
                        </td>
                        <td data-label="Value" className="align-right money">
                          {row.valuation}
                        </td>
                        <td data-label="Planning">
                          {row.expired ? (
                            <span style={{ color: "var(--err-ink)" }} data-testid={`batch-expired-${row.batchOrOwner}`}>
                              Expired{row.expiryDate ? ` ${formatShortDate(row.expiryDate, true)}` : ""}
                            </span>
                          ) : (
                            <span className={row.nettableForMrp ? undefined : "cell-muted"}>
                              {row.nettableForMrp ? "Counts" : "Left out"}
                            </span>
                          )}
                          {row.note && (
                            <div className="cell-muted" style={{ fontSize: "var(--text-xs)" }}>
                              {row.note}
                            </div>
                          )}
                        </td>
                      </tr>
                    ))}
                  </tbody>
                </table>
              </div>
            )}
          </div>

          {isLiveServerConnected && lquaBins.length > 0 && (
            <div className="card">
              <div className="card-header">
                <h2 className="card-title">Storage bins</h2>
              </div>
              <div className="table-wrap">
                <table className="data-table stack-on-phone">
                  <thead>
                    <tr>
                      <th>Warehouse and bin</th>
                      <th>Material</th>
                      <th>Plant</th>
                      <th className="align-right">Available</th>
                    </tr>
                  </thead>
                  <tbody>
                    {lquaBins.slice(0, 30).map((b, idx) => (
                      <tr key={`mmbe-lqua-${idx}`}>
                        <td className="mono lead-on-phone" style={{ fontWeight: 600 }}>
                          {String(b.lgnum ?? "")} / {String(b.lgpla ?? b.bin ?? "")}
                        </td>
                        <td data-label="Material" className="mono">{String(b.matnr ?? b.material ?? "")}</td>
                        <td data-label="Plant" className="num">
                          {String(b.werks ?? b.plant ?? "")} / {String(b.lgort ?? b.sloc ?? "")}
                        </td>
                        <td data-label="Available" className="align-right num">
                          {String(b.verme ?? b.qty ?? "0")} {String(b.meins ?? b.uom ?? "EA")}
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

      <datalist id="remnant-orders">
        {openWorkOrders.filter(wo => wo.company === activeCompany).map(wo =>
          <option key={wo.id} value={wo.id}>{wo.item_id}</option>
        )}
      </datalist>
      <datalist id="inv-part-options">
        {itemsList.map((it) => (
          <option key={it.id} value={it.id}>
            {it.name}
          </option>
        ))}
      </datalist>

      {deliveryOrder && deliveryPlant && <ReceivingAddress
        key={deliveryOrder.id} tenant={activeTenant} plant={deliveryPlant} order={deliveryOrder.id}
        close={() => setDeliveryOrder(null)}
        download={async () => {
          setDeliveryOrder(null);
          await plantsQuery.refetch();
          await handleDownloadPoPdf(deliveryOrder, true);
        }} />}
      <DrawerModal
        open={newPoOpen}
        onClose={() => setNewPoOpen(false)}
        title="New Purchase Order"
        subtitle="Create a purchase order for stock parts, direct-expense shop supplies, or outside services."
        variant="drawer"
        width="xl"
        testId="new-po-modal"
        footer={
          <div style={{ display: "flex", width: "100%", justifyContent: "space-between", alignItems: "center", gap: 8 }}>
            <div style={{ fontSize: "var(--text-sm)", fontWeight: 650 }}>
              Order Total:{" "}
              <span className="money">{formatMoney(newPoTotal, derivedNewPoCurrency)}</span>
              <span className="mono" style={{ marginLeft: 6, fontSize: "var(--text-xs)", color: "var(--text-muted)" }}>
                ({derivedNewPoCurrency})
              </span>
            </div>
            <div style={{ display: "flex", gap: 8 }}>
              <button type="button" className="btn" onClick={() => setNewPoOpen(false)}>
                Cancel
              </button>
              <button
                type="submit"
                form="new-po-form"
                className="btn btn-primary"
                data-testid="submit-new-po-btn"
                disabled={submittingPo}
              >
                <ShoppingCart size={13} />
                <span>
                  {submittingPo
                    ? "Creating…"
                    : canApprovePo && newPoStatus === "issued"
                      ? "Issue Purchase Order"
                      : "Create Draft PO"}
                </span>
              </button>
            </div>
          </div>
        }
      >
        <form id="new-po-form" onSubmit={(e) => void handleCreatePurchaseOrder(e)} style={{ display: "flex", flexDirection: "column", gap: 14 }}>
          <div className="form-grid">
            <div className="field">
              <label htmlFor="po-id-input">PO Number</label>
              <input
                id="po-id-input"
                className="input mono"
                required
                value={newPoId}
                onChange={(e) => setNewPoId(e.target.value)}
              />
            </div>
            <div className="field">
              <label htmlFor="po-vendor-select">Supplier</label>
              {vendorsList.length > 0 ? (
                <select
                  id="po-vendor-select"
                  className="select"
                  required
                  value={newPoVendorId}
                  onChange={(e) => setNewPoVendorId(e.target.value)}
                >
                  <option value="">Choose supplier…</option>
                  {vendorsList.map((v) => (
                    <option key={v.id} value={v.id}>
                      {v.name} ({v.code || v.id})
                    </option>
                  ))}
                </select>
              ) : (
                <input
                  id="po-vendor-select"
                  className="input mono"
                  required
                  placeholder="e.g. VEND-SUPPLIER-01"
                  value={newPoVendorId}
                  onChange={(e) => setNewPoVendorId(e.target.value)}
                />
              )}
            </div>
            <div className="field" style={{ gridColumn: "1 / -1" }}>
              <label htmlFor="po-plant-select">Location / Plant</label>
              {plantsList.length > 0 ? (
                <select
                  id="po-plant-select"
                  className="select"
                  style={{ width: "100%" }}
                  value={newPoPlantId}
                  onChange={(e) => setNewPoPlantId(e.target.value)}
                >
                  {plantsList.map((p) => (
                    <option key={p.plant_id} value={p.plant_id}>
                      {p.name && p.name !== p.plant_id ? `${p.plant_id} — ${p.name}` : p.plant_id}
                    </option>
                  ))}
                </select>
              ) : (
                <input
                  id="po-plant-select"
                  className="input mono"
                  value={newPoPlantId}
                  onChange={(e) => setNewPoPlantId(e.target.value)}
                />
              )}
            </div>
            <div className="field">
              <label htmlFor="po-expected-date">Expected Delivery Date</label>
              <input
                id="po-expected-date"
                type="date"
                className="input mono"
                value={newPoExpectedDate}
                onChange={(e) => setNewPoExpectedDate(e.target.value)}
              />
            </div>
            <div className="field">
              <label htmlFor="po-initial-status">Order Status</label>
              {canApprovePo ? (
                <select
                  id="po-initial-status"
                  className="select"
                  data-testid="new-po-status-select"
                  value={newPoStatus}
                  onChange={(e) => setNewPoStatus(e.target.value as "draft" | "issued")}
                >
                  <option value="draft">Draft (Requires Buyer Approval)</option>
                  <option value="issued">Issued (Approved Immediately)</option>
                </select>
              ) : (
                <input
                  id="po-initial-status"
                  className="input"
                  data-testid="new-po-status-readonly"
                  value="Draft (Planner Submission)"
                  readOnly
                />
              )}
            </div>
          </div>

          <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", marginTop: 4 }}>
            <strong style={{ fontSize: "var(--text-sm)" }}>Line Items ({newPoLines.length})</strong>
            <button
              type="button"
              className="btn"
              data-testid="po-add-line-btn"
              onClick={() => setNewPoLines((prev) => [...prev, createEmptyPoLine(newPoExpectedDate)])}
            >
              <Plus size={12} />
              <span>Add Line</span>
            </button>
          </div>

          <div style={{ display: "flex", flexDirection: "column", gap: 10 }}>
            {newPoLines.map((line, idx) => {
              const isExpense = line.item_category === "non_stock" || line.item_category === "service";
              return (
                <div
                  key={idx}
                  style={{
                    border: "1px solid var(--border-hairline)",
                    borderRadius: "var(--radius-md)",
                    padding: 10,
                    background: "var(--bg-panel)",
                    display: "flex",
                    flexDirection: "column",
                    gap: 8,
                  }}
                >
                  <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center" }}>
                    <span className="mono" style={{ fontSize: "var(--text-xs)", color: "var(--text-muted)", fontWeight: 650 }}>
                      LINE {(idx + 1) * 10}
                    </span>
                    {newPoLines.length > 1 && (
                      <button
                        type="button"
                        className="btn btn-ghost"
                        style={{ padding: "2px 6px", fontSize: "var(--text-xs)" }}
                        onClick={() => setNewPoLines((prev) => prev.filter((_, i) => i !== idx))}
                      >
                        <Trash2 size={12} />
                        <span>Remove</span>
                      </button>
                    )}
                  </div>
                  <div className="form-grid">
                    <div className="field">
                      <label>Line Category</label>
                      <select
                        className="select"
                        aria-label={`Line ${idx + 1} category`}
                        value={line.item_category}
                        onChange={(e) => {
                          const nextCat = e.target.value as PoItemCategory;
                          setNewPoLines((prev) =>
                            prev.map((l, i) =>
                              i === idx
                                ? {
                                    ...l,
                                    item_category: nextCat,
                                    expense_account:
                                      nextCat === "service"
                                        ? l.expense_account || "5200"
                                        : nextCat === "non_stock"
                                          ? l.expense_account || "6320"
                                          : l.expense_account,
                                  }
                                : l,
                            ),
                          );
                        }}
                      >
                        <option value="stock">Stock (Inventory)</option>
                        <option value="non_stock">Non-Stock (Expense)</option>
                        <option value="service">Service</option>
                      </select>
                    </div>
                    <div className="field">
                      <label>Part / Item Code</label>
                      <input
                        className="input mono"
                        list="inv-part-options"
                        placeholder={isExpense ? "e.g. SHOP-GLOVES" : "Choose or enter part ID"}
                        value={line.item_id}
                        onChange={(e) => {
                          const val = e.target.value;
                          const matched = itemsList.find((it) => it.id === val || it.sku === val);
                          setNewPoLines((prev) =>
                            prev.map((l, i) =>
                              i === idx
                                ? {
                                    ...l,
                                    item_id: val,
                                    ...(matched
                                      ? {
                                          description: matched.name,
                                          unit: matched.base_unit || l.unit,
                                          unit_cost:
                                            parseDecimal(matched.standard_unit_cost_6dp) > 0
                                              ? matched.standard_unit_cost_6dp
                                              : l.unit_cost,
                                        }
                                      : {}),
                                  }
                                : l,
                            ),
                          );
                        }}
                      />
                    </div>
                    <div className="field">
                      <label>Description</label>
                      <input
                        className="input"
                        placeholder="Part or supply description"
                        value={line.description}
                        onChange={(e) =>
                          setNewPoLines((prev) =>
                            prev.map((l, i) => (i === idx ? { ...l, description: e.target.value } : l)),
                          )
                        }
                      />
                    </div>
                    <div className="field">
                      <label>Quantity</label>
                      <input
                        className="input mono num"
                        required
                        value={line.qty_ordered}
                        onChange={(e) =>
                          setNewPoLines((prev) =>
                            prev.map((l, i) => (i === idx ? { ...l, qty_ordered: e.target.value } : l)),
                          )
                        }
                      />
                    </div>
                    <div className="field">
                      <label>Unit</label>
                      <select
                        className="select mono"
                        value={line.unit}
                        onChange={(e) =>
                          setNewPoLines((prev) =>
                            prev.map((l, i) => (i === idx ? { ...l, unit: e.target.value } : l)),
                          )
                        }
                      >
                        {unitOptions.map(u => <option key={u.value} value={u.value}>{u.label}</option>)}
                      </select>
                    </div>
                    <div className="field">
                      <label>Unit Cost ({derivedNewPoCurrency})</label>
                      <input
                        className="input mono num"
                        required
                        value={line.unit_cost}
                        onChange={(e) =>
                          setNewPoLines((prev) =>
                            prev.map((l, i) => (i === idx ? { ...l, unit_cost: e.target.value } : l)),
                          )
                        }
                      />
                    </div>
                    <div className="field">
                      <label>Supplier Promise Date</label>
                      <input
                        type="date"
                        className="input mono"
                        value={line.vendor_promise_date}
                        onChange={(e) =>
                          setNewPoLines((prev) =>
                            prev.map((l, i) => (i === idx ? { ...l, vendor_promise_date: e.target.value } : l)),
                          )
                        }
                      />
                    </div>
                    {isExpense && (
                      <>
                        <div className="field">
                          <label>Expense Account</label>
                          <input
                            className="input mono"
                            list="po-expense-account-options"
                            placeholder="6320"
                            value={line.expense_account}
                            onChange={(e) =>
                              setNewPoLines((prev) =>
                                prev.map((l, i) => (i === idx ? { ...l, expense_account: e.target.value } : l)),
                              )
                            }
                          />
                        </div>
                        <div className="field">
                          <label>Cost Center</label>
                          <input
                            className="input mono"
                            data-testid={`po-line-cost-center-${idx}`}
                            placeholder="e.g. SHOP-CNC"
                            value={line.cost_center}
                            onChange={(e) =>
                              setNewPoLines((prev) =>
                                prev.map((l, i) => (i === idx ? { ...l, cost_center: e.target.value } : l)),
                              )
                            }
                          />
                        </div>
                        <div className="field">
                          <label>
                            Work Order / Job{profileConfig.showHanaTabs ? " (Account F)" : ""}
                          </label>
                          {openWorkOrders.length > 0 ? (
                            <select
                              className="select mono"
                              data-testid={`po-line-work-order-${idx}`}
                              value={line.work_order_id}
                              onChange={(e) =>
                                setNewPoLines((prev) =>
                                  prev.map((l, i) => (i === idx ? { ...l, work_order_id: e.target.value } : l)),
                                )
                              }
                            >
                              <option value="">None (overhead / cost center)</option>
                              {openWorkOrders.map((wo) => (
                                <option key={wo.id} value={wo.id}>
                                  {wo.id} · {wo.item_id}
                                </option>
                              ))}
                            </select>
                          ) : (
                            <input
                              className="input mono"
                              data-testid={`po-line-work-order-${idx}`}
                              placeholder="Optional WO #"
                              value={line.work_order_id}
                              onChange={(e) =>
                                setNewPoLines((prev) =>
                                  prev.map((l, i) => (i === idx ? { ...l, work_order_id: e.target.value } : l)),
                                )
                              }
                            />
                          )}
                        </div>
                      </>
                    )}
                  </div>
                </div>
              );
            })}
          </div>
          <datalist id="po-expense-account-options">
            {EXPENSE_ACCOUNT_PRESETS.map((acct) => (
              <option key={acct.code} value={acct.code}>
                {acct.label}
              </option>
            ))}
          </datalist>
        </form>
      </DrawerModal>

      <DrawerModal
        open={Boolean(receivingPo)}
        onClose={() => setReceivingPo(null)}
        title={receivingPo ? `Receive Delivery · ${receivingPo.id}` : "Receive Delivery"}
        subtitle="Stock lines are added to shelf inventory. Work-order non-stock/service lines post directly to WIP (1310); overhead lines expense directly."
        variant="modal"
        width="md"
        testId="receive-po-modal"
        footer={
          <div style={{ display: "flex", gap: 8, justifyContent: "flex-end" }}>
            <button type="button" className="btn" onClick={() => setReceivingPo(null)}>
              Cancel
            </button>
            <button
              type="submit"
              form="receive-po-form"
              className="btn btn-primary"
              data-testid="confirm-receive-po-btn"
              disabled={submittingPoReceive}
            >
              <PackageCheck size={13} />
              <span>{submittingPoReceive ? "Receiving…" : "Confirm Receipt"}</span>
            </button>
          </div>
        }
      >
        {receivingPo && (
          <form id="receive-po-form" onSubmit={(e) => void handleReceivePoSubmit(e)} style={{ display: "flex", flexDirection: "column", gap: 12 }}>
            <div className="form-grid">
              <div className="field">
                <label htmlFor="rcv-po-sloc">Storage Location</label>
                <input
                  id="rcv-po-sloc"
                  className="input mono"
                  value={receivePoSloc}
                  onChange={(e) => setReceivePoSloc(e.target.value)}
                />
              </div>
              <div className="field">
                <label htmlFor="rcv-po-note">Packing Slip / Delivery Note</label>
                <input
                  id="rcv-po-note"
                  className="input"
                  placeholder="Optional carrier or packing slip #"
                  value={receivePoNote}
                  onChange={(e) => setReceivePoNote(e.target.value)}
                />
              </div>
            </div>

            <div className="table-wrap">
              <table className="data-table stack-on-phone">
                <thead>
                  <tr>
                    <th>Line / Item</th>
                    <th>Category</th>
                    <th className="align-right">Open Qty</th>
                    <th className="align-right">Receive Now</th>
                  </tr>
                </thead>
                <tbody>
                  {(receivingPo.lines ?? []).map((line) => {
                    const openQty = Math.max(0, parseDecimal(line.qty_ordered) - parseDecimal(line.qty_received ?? "0"));
                    const cat = String(line.item_category ?? "stock");
                    return (
                      <tr key={line.line_no}>
                        <td>
                          <div style={{ fontWeight: 600 }}>{line.description || line.item_id}</div>
                          <div className="mono" style={{ fontSize: "var(--text-xs)", color: "var(--text-muted)" }}>
                            #{line.line_no} · {line.item_id}
                          </div>
                        </td>
                        <td data-label="Category">
                          {cat === "non_stock" && line.work_order_id ? (
                            <span className="badge badge-teal mono">WO WIP (1310) · {line.work_order_id}</span>
                          ) : cat === "service" && line.work_order_id ? (
                            <span className="badge badge-teal mono">Service WIP · {line.work_order_id}</span>
                          ) : cat === "non_stock" ? (
                            <span className="badge badge-amber">Non-Stock Expense</span>
                          ) : cat === "service" ? (
                            <span className="badge badge-blue">Service</span>
                          ) : (
                            <span className="badge badge-green">Stock</span>
                          )}
                        </td>
                        <td data-label="Open Qty" className="align-right mono num">
                          {formatQty(openQty)} {line.unit}
                        </td>
                        <td data-label="Receive Now" className="align-right">
                          <input
                            className="input mono num"
                            style={{ width: 92, textAlign: "right" }}
                            value={receivePoQtys[line.line_no] ?? "0"}
                            onChange={(e) =>
                              setReceivePoQtys((prev) => ({ ...prev, [line.line_no]: e.target.value }))
                            }
                          />
                        </td>
                      </tr>
                    );
                  })}
                </tbody>
              </table>
            </div>
          </form>
        )}
      </DrawerModal>

      <PoExpediteDrawer
        po={expeditingPo}
        vendorName={expeditingPo ? (vendorNameById.get(expeditingPo.vendor_id) ?? expeditingPo.vendor_id) : ""}
        activeTenant={activeTenant}
        activeCompany={activeCompany}
        isLiveServerConnected={isLiveServerConnected}
        authorName={authUser?.display_name ?? authUser?.email ?? "Buyer"}
        onClose={() => setExpeditingPo(null)}
        onUpdated={(updated) => {
          setExpeditingPo(updated);
          if (!isLiveServerConnected) {
            setPreviewPos((prev) => prev.map((p) => (p.id === updated.id ? updated : p)));
          }
        }}
        onInvalidate={invalidateInventoryQueries}
        pushToast={pushToast}
        reportApiError={reportApiError}
      />

      <PoNewRequisitionModal
        open={newReqOpen}
        onClose={() => setNewReqOpen(false)}
        activeTenant={activeTenant}
        activeCompany={activeCompany}
        defaultPlantId={defaultPlantId}
        defaultCurrency={companyCurrency}
        initialMode={newReqInitialMode}
        isLiveServerConnected={isLiveServerConnected}
        itemsList={itemsList}
        vendorsList={vendorsList}
        plantsList={plantsList}
        openWorkOrders={openWorkOrders}
        onCreatedPreview={(req) => setPreviewReqs((prev) => [req, ...prev])}
        onInvalidate={invalidateInventoryQueries}
        pushToast={pushToast}
        reportApiError={reportApiError}
      />

      {/* MODAL: Reject One-Time Vendor Request */}
      <DrawerModal
        open={Boolean(rejectingOtv)}
        onClose={() => setRejectingOtv(null)}
        title={rejectingOtv ? `Reject One-Time Vendor · ${rejectingOtv.id}` : "Reject One-Time Vendor"}
        subtitle={rejectingOtv ? rejectingOtv.vendor_name : undefined}
        variant="modal"
        width="sm"
        testId="otv-reject-modal"
        footer={
          <div style={{ display: "flex", gap: 8, justifyContent: "flex-end" }}>
            <button type="button" className="btn" onClick={() => setRejectingOtv(null)}>
              Cancel
            </button>
            <button
              type="submit"
              form="otv-reject-form"
              className="btn btn-danger"
              disabled={submittingOtvReject || !rejectOtvReason.trim()}
              data-testid="otv-reject-confirm-btn"
            >
              {submittingOtvReject ? "Rejecting…" : "Confirm Rejection"}
            </button>
          </div>
        }
      >
        <form
          id="otv-reject-form"
          onSubmit={(e) => void handleRejectOtvSubmit(e)}
          style={{ display: "flex", flexDirection: "column", gap: 10 }}
        >
          <label className="form-field">
            <span>Rejection Reason</span>
            <textarea
              className="textarea"
              rows={3}
              required
              placeholder="Explain why this one-time vendor request cannot be approved…"
              value={rejectOtvReason}
              onChange={(e) => setRejectOtvReason(e.target.value)}
              data-testid="otv-reject-reason-input"
            />
          </label>
        </form>
      </DrawerModal>

      <DrawerModal
        open={Boolean(tracePrId)}
        onClose={() => setTracePrId(null)}
        title={tracePrId ? `History of ${tracePrId}` : "History"}
        subtitle="From the request to the supplier's approval, the order, the receipt, the books and the work order."
        variant="modal"
        width="lg"
        testId="non-stock-trace-modal"
        footer={
          <div style={{ display: "flex", justifyContent: "flex-end" }}>
            <button type="button" className="btn btn-primary" onClick={() => setTracePrId(null)}>
              Done
            </button>
          </div>
        }
      >
        {nonStockTraceQuery.isLoading ? (
          <div style={{ fontSize: "var(--text-sm)", color: "var(--text-secondary)", padding: 10 }}>
            Loading non-stock audit chain…
          </div>
        ) : nonStockTraceQuery.isError || !nonStockTraceData ? (
          <div className="banner banner-error">
            Could not load trace details for {tracePrId}.
          </div>
        ) : (
          <div style={{ display: "flex", flexDirection: "column", gap: 14 }}>
            {/* Overall Stage Banner */}
            <div
              style={{
                display: "flex",
                justifyContent: "space-between",
                alignItems: "center",
                flexWrap: "wrap",
                gap: 8,
                padding: "8px 12px",
                borderRadius: "var(--radius-sm)",
                border: "1px solid var(--border-hairline)",
                background: "var(--bg-panel)",
              }}
            >
              <div style={{ display: "inline-flex", alignItems: "center", gap: 8 }}>
                <GitBranch size={14} style={{ color: "var(--accent-ink)" }} />
                <strong style={{ fontSize: "var(--text-sm)" }}>
                  Stage: {formatStatusLabel(nonStockTraceData.status_summary?.stage ?? "open_requisition")}
                </strong>
              </div>
              <div style={{ display: "inline-flex", gap: 6, flexWrap: "wrap" }}>
                <span className="badge badge-neutral mono">
                  Rcvd {nonStockTraceData.status_summary?.qty_received ?? "0"} / {nonStockTraceData.status_summary?.qty_ordered ?? "0"}
                </span>
                {(nonStockTraceData.status_summary?.journal_entry_count ?? 0) > 0 && (
                  <span
                    className={`badge ${nonStockTraceData.status_summary?.gl_balanced ? "badge-green" : "badge-red"} mono`}
                  >
                    GL {formatMoney(nonStockTraceData.status_summary?.total_gl_posted ?? "0", companyCurrency)}{" "}
                    {nonStockTraceData.status_summary?.gl_balanced ? "Balanced" : "Unbalanced"}
                  </span>
                )}
              </div>
            </div>

            {/* 7-Link Audit Chain Strip: PR -> OTV -> Vendor -> PO -> GR -> GL -> WO */}
            <div
              data-testid="non-stock-trace-chain"
              style={{
                display: "grid",
                gridTemplateColumns: "repeat(auto-fit, minmax(112px, 1fr))",
                gap: 8,
              }}
            >
              {[
                {
                  step: "1. PR",
                  id: nonStockTraceData.pr_id,
                  active: Boolean(nonStockTraceData.requisition || nonStockTraceData.non_stock_meta),
                  sub: formatStatusLabel(nonStockTraceData.status_summary?.pr_status ?? "open"),
                },
                {
                  step: "2. OTV",
                  id: nonStockTraceData.one_time_vendor_request?.id ?? "None",
                  active: Boolean(nonStockTraceData.one_time_vendor_request),
                  sub: nonStockTraceData.one_time_vendor_request
                    ? formatStatusLabel(nonStockTraceData.one_time_vendor_request.status)
                    : "Approved vendor",
                },
                {
                  step: "3. Vendor",
                  id: nonStockTraceData.vendor?.id ?? "Pending",
                  active: Boolean(nonStockTraceData.vendor),
                  sub: nonStockTraceData.vendor?.name ?? "Unassigned",
                },
                {
                  step: "4. PO",
                  id: nonStockTraceData.purchase_order?.id ?? "Not converted",
                  active: Boolean(nonStockTraceData.purchase_order),
                  sub: nonStockTraceData.purchase_order
                    ? formatStatusLabel(nonStockTraceData.purchase_order.status)
                    : "Awaiting buyer",
                },
                {
                  step: "5. GR",
                  id: `${countOf(nonStockTraceData.receipts?.length ?? 0, "receipt")}`,
                  active: (nonStockTraceData.receipts?.length ?? 0) > 0,
                  sub: `Qty ${nonStockTraceData.status_summary?.qty_received ?? "0"}`,
                },
                {
                  step: "6. GL",
                  id: `${countOf(nonStockTraceData.journal_entries?.length ?? 0, "JE")}`,
                  active: (nonStockTraceData.journal_entries?.length ?? 0) > 0,
                  sub: formatMoney(nonStockTraceData.status_summary?.total_gl_posted ?? "0", companyCurrency),
                },
                {
                  step: "7. WO",
                  id: nonStockTraceData.work_order?.id ?? "Direct Exp",
                  active: Boolean(nonStockTraceData.work_order),
                  sub: nonStockTraceData.work_order
                    ? formatStatusLabel(nonStockTraceData.work_order.status)
                    : "No WO linked",
                },
              ].map((node) => (
                <div
                  key={node.step}
                  style={{
                    padding: "8px 10px",
                    borderRadius: "var(--radius-sm)",
                    border: `1px solid ${node.active ? "var(--accent)" : "var(--border-hairline)"}`,
                    background: node.active ? "var(--bg-panel)" : "transparent",
                  }}
                >
                  <div style={{ fontSize: 10, fontWeight: 700, color: "var(--text-muted)", textTransform: "uppercase" }}>
                    {node.step}
                  </div>
                  <div className="mono" style={{ fontSize: "var(--text-xs)", fontWeight: 700, marginTop: 2 }}>
                    {node.id}
                  </div>
                  <div style={{ fontSize: 10.5, color: "var(--text-secondary)", marginTop: 2 }}>
                    {node.sub}
                  </div>
                </div>
              ))}
            </div>

            {/* Goods Receipts & Balanced GL Journal Lines */}
            {Array.isArray(nonStockTraceData.journal_entries) && nonStockTraceData.journal_entries.length > 0 && (
              <div style={{ display: "flex", flexDirection: "column", gap: 6 }}>
                <div style={{ fontSize: "var(--text-xs)", fontWeight: 650, color: "var(--text-muted)" }}>
                  POSTED GENERAL LEDGER ENTRIES
                </div>
                {nonStockTraceData.journal_entries.map((je) => (
                  <div
                    key={je.id}
                    style={{
                      border: "1px solid var(--border-hairline)",
                      borderRadius: "var(--radius-sm)",
                      overflow: "hidden",
                    }}
                  >
                    <div
                      style={{
                        padding: "6px 10px",
                        background: "var(--bg-panel)",
                        display: "flex",
                        justifyContent: "space-between",
                        fontSize: "var(--text-xs)",
                      }}
                    >
                      <strong className="mono">{je.id}</strong>
                      <span className="mono" style={{ color: "var(--text-muted)" }}>
                        {je.posting_date || "—"}
                      </span>
                    </div>
                    {Array.isArray(je.lines) && je.lines.length > 0 && (
                      <table className="data-table stack-on-phone">
                        <thead>
                          <tr>
                            <th>Account</th>
                            <th>Memo</th>
                            <th className="align-right">Debit</th>
                            <th className="align-right">Credit</th>
                          </tr>
                        </thead>
                        <tbody>
                          {je.lines.map((ln, idx) => (
                            <tr key={`${je.id}-${idx}`}>
                              <td className="mono" style={{ fontWeight: 650 }}>{ln.account || "—"}</td>
                              <td data-label="Memo" style={{ fontSize: "var(--text-xs)" }}>{ln.memo || je.description || "—"}</td>
                              <td data-label="Debit" className="align-right money">
                                {parseDecimal(ln.debit) > 0 ? formatMoney(ln.debit, companyCurrency) : "—"}
                              </td>
                              <td data-label="Credit" className="align-right money">
                                {parseDecimal(ln.credit) > 0 ? formatMoney(ln.credit, companyCurrency) : "—"}
                              </td>
                            </tr>
                          ))}
                        </tbody>
                      </table>
                    )}
                  </div>
                ))}
              </div>
            )}

            {nonStockTraceData.work_order && (
              <div
                style={{
                  padding: "8px 12px",
                  borderRadius: "var(--radius-sm)",
                  border: "1px solid var(--border-hairline)",
                  display: "flex",
                  justifyContent: "space-between",
                  alignItems: "center",
                  fontSize: "var(--text-xs)",
                }}
              >
                <span>
                  Work Order <strong className="mono">{nonStockTraceData.work_order.id}</strong> (
                  {nonStockTraceData.work_order.item_id}) ·{" "}
                  {formatStatusLabel(nonStockTraceData.work_order.status)}
                </span>
                <span className="mono">
                  Outside Cost:{" "}
                  <strong>
                    {formatMoney(
                      nonStockTraceData.status_summary?.work_order_actual_outside_cost ??
                        nonStockTraceData.work_order.actual_outside_cost ??
                        "0",
                      companyCurrency,
                    )}
                  </strong>
                </span>
              </div>
            )}
          </div>
        )}
      </DrawerModal>

      {/* Modal: Manual inter-plant expedite transfer */}
      {shipment && (
        <DrawerModal
          open
          onClose={() => setShipment(null)}
          title={`Ship ${shipment.transfer_id}?`}
          variant="modal"
          width="sm"
          footer={
            <>
              <button className="btn" onClick={() => setShipment(null)}>Cancel</button>
              <button className="btn btn-primary" disabled={Boolean(shippingTransferId)}
                onClick={() => void handleShipShelfTransfer(shipment)}>
                {shippingTransferId ? "Shipping…" : "Ship now"}
              </button>
            </>
          }
        >
          <p>
            Move {formatQty(unshipped(shipment))} of{" "}
            <strong>{shipment.part_id}</strong> from {shipment.from_plant_id} into transit to {shipment.to_plant_id}.
          </p>
        </DrawerModal>
      )}
      <DrawerModal
        open={manualTransferOpen}
        onClose={() => setManualTransferOpen(false)}
        title="Request a stock transfer"
        variant="modal"
        width="sm"
        testId="shelf-expedite-transfer-modal"
        footer={
          <div style={{ display: "flex", gap: 8, justifyContent: "flex-end" }}>
            <button type="button" className="btn" onClick={() => setManualTransferOpen(false)}>
              Cancel
            </button>
            <button
              type="submit"
              form="shelf-expedite-transfer-form"
              className="btn btn-primary"
              disabled={requesting || transferExceedsStock}
              data-testid="shelf-expedite-transfer-submit-btn"
            >
              <Truck size={12} />
              {requesting ? "Requesting…" : "Request transfer"}
            </button>
          </div>
        }
      >
        <form
          id="shelf-expedite-transfer-form"
          onSubmit={(e) => void handleManualTransferSubmit(e)}
          className="form-grid"
        >
          <div className="field" style={{ gridColumn: "1 / -1" }}>
            <label htmlFor="exp-part">Part ID</label>
            <input
              id="exp-part"
              className="input mono"
              list="inv-part-options"
              required
              value={manualTransferPartId}
              onChange={(e) => setManualTransferPartId(e.target.value)}
            />
          </div>
          <div className="field" style={{ gridColumn: "1 / -1" }}>
            <label htmlFor="exp-from-plant">From Plant (Supplying)</label>
            <select
              id="exp-from-plant"
              className="select"
              style={{ width: "100%" }}
              required
              value={manualTransferFromPlant}
              onChange={(e) => setManualTransferFromPlant(e.target.value)}
            >
              {multiPlantPlants.map((pl) => (
                <option key={pl.plant_id} value={pl.plant_id}>
                  {pl.name && pl.name !== pl.plant_id ? `${pl.plant_id} — ${pl.name}` : pl.plant_id}
                </option>
              ))}
            </select>
          </div>
          <div className="field" style={{ gridColumn: "1 / -1" }}>
            <label htmlFor="exp-to-plant">To Plant (Receiving)</label>
            <select
              id="exp-to-plant"
              className="select"
              style={{ width: "100%" }}
              required
              value={manualTransferToPlant}
              onChange={(e) => setManualTransferToPlant(e.target.value)}
            >
              {multiPlantPlants.map((pl) => (
                <option key={pl.plant_id} value={pl.plant_id}>
                  {pl.name && pl.name !== pl.plant_id ? `${pl.plant_id} — ${pl.name}` : pl.plant_id}
                </option>
              ))}
            </select>
          </div>
          <div className="field">
            <label htmlFor="exp-qty">Quantity</label>
            <input
              id="exp-qty"
              type="number"
              min="0.001"
              step="any"
              className="input mono num"
              required
              max={transferLimit}
              value={manualTransferQty}
              onChange={(e) => setManualTransferQty(e.target.value)}
            />
            {transferSource && (
              <span className="cell-muted" aria-live="polite">
                {transferSource.transferable_qty} to spare at {transferSource.plant_id}
              </span>
            )}
          </div>
          <div className="field">
            <label htmlFor="exp-notes">Notes (optional)</label>
            <input
              id="exp-notes"
              className="input"
              placeholder="e.g. Rush line-down replenishment"
              value={manualTransferNotes}
              onChange={(e) => setManualTransferNotes(e.target.value)}
            />
          </div>
        </form>
      </DrawerModal>

      <DrawerModal
        open={Boolean(editingPoLinesPo)}
        onClose={() => setEditingPoLinesPo(null)}
        title={editingPoLinesPo ? `Edit PO Lines · ${editingPoLinesPo.id}` : "Edit PO Lines"}
        subtitle={
          editingPoLinesPo
            ? `Adjust unit cost, quantity, cost center, or Work Order assignment before goods receipt (${editingPoLinesPo.currency}).`
            : undefined
        }
        variant="drawer"
        width="lg"
        testId="po-edit-line-modal"
        footer={
          <div style={{ display: "flex", gap: 8, justifyContent: "flex-end" }}>
            <button type="button" className="btn" onClick={() => setEditingPoLinesPo(null)}>
              Cancel
            </button>
            <button
              type="submit"
              form="po-edit-line-form"
              className="btn btn-primary"
              data-testid="po-edit-line-save-btn"
              disabled={submittingEditPoLines}
            >
              <Pencil size={13} />
              <span>{submittingEditPoLines ? "Saving…" : "Save Line Changes"}</span>
            </button>
          </div>
        }
      >
        {editingPoLinesPo && (
          <form
            id="po-edit-line-form"
            onSubmit={(e) => void handleSaveEditPoLines(e)}
            style={{ display: "flex", flexDirection: "column", gap: 12 }}
          >
            {editPoLineDrafts.map((line, idx) => {
              const alreadyReceived = parseDecimal(line.qty_received) > 0;
              const lineTotal = Math.max(0, parseDecimal(line.qty_ordered)) * Math.max(0, parseDecimal(line.unit_cost));
              return (
                <div
                  key={line.line_no}
                  style={{
                    padding: 12,
                    borderRadius: "var(--radius-md)",
                    border: "1px solid var(--border-hairline)",
                    background: "var(--bg-panel)",
                    display: "flex",
                    flexDirection: "column",
                    gap: 10,
                  }}
                >
                  <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", gap: 8, flexWrap: "wrap" }}>
                    <div style={{ display: "inline-flex", alignItems: "center", gap: 6 }}>
                      <span className="badge badge-neutral mono">Line #{line.line_no}</span>
                      <strong className="mono">{line.item_id}</strong>
                      <span style={{ fontSize: "var(--text-xs)", color: "var(--text-secondary)" }}>
                        {line.description}
                      </span>
                    </div>
                    <span className="money" style={{ fontWeight: 700 }}>
                      {formatMoney(lineTotal, editingPoLinesPo.currency)}
                    </span>
                  </div>
                  <div className="form-grid">
                    <div className="field">
                      <label htmlFor={`po-edit-cost-${line.line_no}`}>
                        Unit Cost ({editingPoLinesPo.currency})
                      </label>
                      <input
                        id={`po-edit-cost-${line.line_no}`}
                        className="input mono num"
                        data-testid={`po-edit-line-cost-${line.line_no}`}
                        disabled={alreadyReceived}
                        value={line.unit_cost}
                        onChange={(e) =>
                          setEditPoLineDrafts((prev) =>
                            prev.map((l, i) => (i === idx ? { ...l, unit_cost: e.target.value } : l)),
                          )
                        }
                      />
                      {alreadyReceived && (
                        <span style={{ fontSize: "var(--text-xs)", color: "var(--text-muted)" }}>
                          Price locked after partial receipt ({line.qty_received} received)
                        </span>
                      )}
                    </div>
                    <div className="field">
                      <label htmlFor={`po-edit-qty-${line.line_no}`}>Qty Ordered ({line.unit})</label>
                      <input
                        id={`po-edit-qty-${line.line_no}`}
                        className="input mono num"
                        data-testid={`po-edit-line-qty-${line.line_no}`}
                        required
                        value={line.qty_ordered}
                        onChange={(e) =>
                          setEditPoLineDrafts((prev) =>
                            prev.map((l, i) => (i === idx ? { ...l, qty_ordered: e.target.value } : l)),
                          )
                        }
                      />
                    </div>
                    <div className="field">
                      <label htmlFor={`po-edit-cc-${line.line_no}`}>Cost Center</label>
                      <input
                        id={`po-edit-cc-${line.line_no}`}
                        className="input mono"
                        data-testid={`po-edit-line-cc-${line.line_no}`}
                        placeholder="e.g. SHOP-CNC"
                        value={line.cost_center}
                        onChange={(e) =>
                          setEditPoLineDrafts((prev) =>
                            prev.map((l, i) => (i === idx ? { ...l, cost_center: e.target.value } : l)),
                          )
                        }
                      />
                    </div>
                    <div className="field">
                      <label htmlFor={`po-edit-wo-${line.line_no}`}>
                        Work Order{profileConfig.showHanaTabs ? " (Account F)" : ""}
                      </label>
                      <input
                        id={`po-edit-wo-${line.line_no}`}
                        className="input mono"
                        data-testid={`po-edit-line-wo-${line.line_no}`}
                        placeholder="Optional WO #"
                        value={line.work_order_id}
                        onChange={(e) =>
                          setEditPoLineDrafts((prev) =>
                            prev.map((l, i) => (i === idx ? { ...l, work_order_id: e.target.value } : l)),
                          )
                        }
                      />
                    </div>
                  </div>
                </div>
              );
            })}
          </form>
        )}
      </DrawerModal>

      <MrpItemMasterModal
        open={mm02Modal.open}
        mode="edit"
        existingRow={mm02Modal.row}
        activeCompany={activeCompany}
        defaultPlant={defaultPlantId}
        plantsList={plantsList}
        vendorsList={vendorsList}
        catalogItems={itemsList}
        onClose={() => setMm02Modal({ open: false, row: null })}
        onSubmitPayload={handleSubmitShelfMm02}
        pushToast={pushToast}
      />

      <DrawerModal
        open={Boolean(cancellingPo)}
        onClose={() => setCancellingPo(null)}
        title={cancellingPo ? `Cancel Purchase Order ${cancellingPo.id}` : "Cancel Purchase Order"}
        subtitle="Cancels all remaining open quantities on this supplier order."
        variant="modal"
        width="sm"
        testId="cancel-po-modal"
        footer={
          <div style={{ display: "flex", gap: 8, justifyContent: "flex-end" }}>
            <button type="button" className="btn" onClick={() => setCancellingPo(null)}>
              Keep Open
            </button>
            <button
              type="submit"
              form="cancel-po-form"
              className="btn btn-danger"
              disabled={submittingPoCancel}
            >
              <XCircle size={13} />
              <span>{submittingPoCancel ? "Cancelling…" : "Cancel Purchase Order"}</span>
            </button>
          </div>
        }
      >
        <form id="cancel-po-form" onSubmit={(e) => void handleCancelPoSubmit(e)} style={{ display: "flex", flexDirection: "column", gap: 12 }}>
          <div className="field">
            <label htmlFor="cancel-po-reason">Cancellation Reason</label>
            <input
              id="cancel-po-reason"
              className="input"
              value={cancelPoReason}
              onChange={(e) => setCancelPoReason(e.target.value)}
            />
          </div>
        </form>
      </DrawerModal>

      <DrawerModal
        open={receiveDrawerOpen}
        onClose={() => setReceiveDrawerOpen(false)}
        title="Receive Bar Stock & Attach MTR"
        subtitle="Records a bar stock receipt with mill heat traceability and optional MTR certificate PDF."
        width="lg"
        testId="receive-bar-stock-drawer"
        footer={
          <div style={{ display: "flex", gap: 8, justifyContent: "flex-end" }}>
            <button type="button" className="btn" onClick={() => setReceiveDrawerOpen(false)}>
              Cancel
            </button>
            <button
              type="submit"
              form="receive-bar-form"
              className="btn btn-primary"
              disabled={submittingReceive}
            >
              <PackagePlus size={13} />
              <span>{submittingReceive ? "Receiving…" : "Receive Bar Stock"}</span>
            </button>
          </div>
        }
      >
        <form id="receive-bar-form" onSubmit={(e) => void handleReceiveBarStock(e)} className="form-grid">
          <div className="field">
            <label htmlFor="rcv-rem-id">Remnant ID</label>
            <input
              id="rcv-rem-id"
              className="input mono"
              required
              value={rcvRemnantId}
              onChange={(e) => setRcvRemnantId(e.target.value)}
            />
          </div>
          <div className="field">
            <label htmlFor="rcv-part-id">Part / SKU ID</label>
            <input
              id="rcv-part-id"
              className="input mono"
              required
              value={rcvPartId}
              onChange={(e) => setRcvPartId(e.target.value)}
            />
          </div>
          <div className="field">
            <label htmlFor="rcv-alloy">Alloy / Material Grade</label>
            <input
              id="rcv-alloy"
              className="input"
              required
              value={rcvAlloy}
              onChange={(e) => setRcvAlloy(e.target.value)}
            />
          </div>
          <div className="field">
            <label htmlFor="rcv-shape">Cross-Section Profile</label>
            <select
              id="rcv-shape"
              className="input"
              value={rcvShape}
              onChange={(e) => setRcvShape(e.target.value as typeof rcvShape)}
            >
              <option value="round">Round Bar</option>
              <option value="rectangle">Rectangular Flat Bar</option>
              <option value="square">Square Bar</option>
              <option value="hex">Hex Bar</option>
              <option value="tube">Round Tube</option>
            </select>
          </div>
          <div className="field">
            <label htmlFor="rcv-dim1">
              {rcvShape === "round"
                ? "Diameter (in)"
                : rcvShape === "rectangle"
                  ? "Width (in)"
                  : rcvShape === "tube"
                    ? "Outer Diameter (in)"
                    : rcvShape === "hex"
                      ? "Across Flats (in)"
                      : "Side (in)"}
            </label>
            <input
              id="rcv-dim1"
              className="input mono num"
              required
              value={rcvDim1}
              onChange={(e) => setRcvDim1(e.target.value)}
            />
          </div>
          {(rcvShape === "rectangle" || rcvShape === "tube") && (
            <div className="field">
              <label htmlFor="rcv-dim2">{rcvShape === "tube" ? "Wall Thickness (in)" : "Thickness (in)"}</label>
              <input
                id="rcv-dim2"
                className="input mono num"
                required
                value={rcvDim2}
                onChange={(e) => setRcvDim2(e.target.value)}
              />
            </div>
          )}
          <div className="field">
            <label htmlFor="rcv-len">Bar length (in)</label>
            <input
              id="rcv-len"
              className="input mono num"
              required
              value={rcvLengthIn}
              onChange={(e) => setRcvLengthIn(e.target.value)}
            />
          </div>
          <div className="field">
            <label htmlFor="rcv-bar-price">Total Bar Cost ($)</label>
            <input
              id="rcv-bar-price"
              className="input mono num"
              required
              value={rcvBarTotalPrice}
              onChange={(e) => setRcvBarTotalPrice(e.target.value)}
            />
            <span style={{ fontSize: "var(--text-xs)", color: "var(--text-muted)" }} className="mono">
              ${computedUnitCostPerIn} per inch
            </span>
          </div>
          <div className="field">
            <label htmlFor="rcv-min-usable">Min Usable Stub (in)</label>
            <input
              id="rcv-min-usable"
              className="input mono num"
              value={rcvMinUsableIn}
              onChange={(e) => setRcvMinUsableIn(e.target.value)}
            />
          </div>
          <div className="field">
            <label htmlFor="rcv-kerf">Default Saw Kerf (in)</label>
            <input
              id="rcv-kerf"
              className="input mono num"
              value={rcvKerfIn}
              onChange={(e) => setRcvKerfIn(e.target.value)}
            />
          </div>
          <div className="field">
            <label htmlFor="rcv-heat">Mill Heat / Lot Number</label>
            <input
              id="rcv-heat"
              className="input mono"
              required
              value={rcvHeatNumber}
              onChange={(e) => setRcvHeatNumber(e.target.value)}
            />
          </div>
          <div className="field">
            <label htmlFor="rcv-dfars">DFARS Melt Country (ISO-2)</label>
            <input
              id="rcv-dfars"
              className="input mono"
              value={rcvMeltCountry}
              onChange={(e) => setRcvMeltCountry(e.target.value)}
            />
          </div>
          <div className="field">
            <label htmlFor="rcv-rack">Rack / Bin Location</label>
            <input
              id="rcv-rack"
              className="input mono"
              required
              value={rcvRackLocation}
              onChange={(e) => setRcvRackLocation(e.target.value)}
            />
          </div>
          <div className="field">
            <label htmlFor="rcv-ref">PO / Receipt Reference</label>
            <input
              id="rcv-ref"
              className="input mono"
              value={rcvReference}
              onChange={(e) => setRcvReference(e.target.value)}
            />
          </div>
          <div className="field">
            <label htmlFor="rcv-mtr-id">MTR Cert Ref / File ID (optional)</label>
            <input
              id="rcv-mtr-id"
              className="input mono"
              placeholder="Leave blank to upload PDF or mark Missing MTR"
              value={rcvMtrAttachmentId}
              onChange={(e) => setRcvMtrAttachmentId(e.target.value)}
            />
          </div>
          <div className="field">
            <label htmlFor="rcv-mtr-file">Upload MTR PDF</label>
            <label className="btn" style={{ cursor: "pointer", justifyContent: "center" }}>
              <Upload size={13} />
              <span>{rcvMtrFile ? rcvMtrFile.name : "Choose MTR PDF…"}</span>
              <input
                id="rcv-mtr-file"
                type="file"
                accept="application/pdf,.pdf"
                hidden
                onChange={(e) => setRcvMtrFile(e.target.files?.[0] ?? null)}
              />
            </label>
          </div>
        </form>
      </DrawerModal>

      <DrawerModal
        open={returnDrawerOpen}
        onClose={() => setReturnDrawerOpen(false)}
        title="Return Usable Drop Remnant from Work Order"
        subtitle="Credits WIP and returns unused bar drop back into heat-tracked remnant inventory."
        width="sm"
        testId="return-drop-remnant-drawer"
        footer={
          <div style={{ display: "flex", gap: 8, justifyContent: "flex-end" }}>
            <button type="button" className="btn" onClick={() => setReturnDrawerOpen(false)}>
              Cancel
            </button>
            <button
              type="submit"
              form="return-drop-form"
              className="btn btn-primary"
              disabled={submittingReturn}
            >
              <RotateCcw size={13} />
              <span>{submittingReturn ? "Returning…" : "Return Drop Remnant"}</span>
            </button>
          </div>
        }
      >
        <form id="return-drop-form" onSubmit={(e) => void handleReturnDrop(e)} className="form-grid">
          <div className="field" style={{ gridColumn: "1 / -1" }}>
            <label htmlFor="ret-wo">Work Order ID</label>
            <input
              id="ret-wo"
              className="input mono"
              list="remnant-orders"
              required
              value={retWorkOrderId}
              onChange={(e) => setRetWorkOrderId(e.target.value)}
            />
          </div>
          <div className="field" style={{ gridColumn: "1 / -1" }}>
            <label htmlFor="ret-rem-id">Remnant ID (optional)</label>
            <input
              id="ret-rem-id"
              className="input mono"
              value={retRemnantId}
              onChange={(e) => setRetRemnantId(e.target.value)}
              placeholder="Existing remnant ID or leave blank for new drop"
            />
          </div>
          <div className="field">
            <label htmlFor="ret-len">Remaining Drop Length (in)</label>
            <input
              id="ret-len"
              className="input mono num"
              required
              value={retRemainingIn}
              onChange={(e) => setRetRemainingIn(e.target.value)}
            />
          </div>
          <div className="field">
            <label htmlFor="ret-rack">Rack Bin</label>
            <input
              id="ret-rack"
              className="input mono"
              value={retRackLocation}
              onChange={(e) => setRetRackLocation(e.target.value)}
            />
          </div>
          <div className="field" style={{ gridColumn: "1 / -1" }}>
            <label htmlFor="ret-notes">Notes</label>
            <input
              id="ret-notes"
              className="input"
              value={retNotes}
              onChange={(e) => setRetNotes(e.target.value)}
            />
          </div>
        </form>
      </DrawerModal>

      <DrawerModal
        open={movementDrawerOpen}
        onClose={() => setMovementDrawerOpen(false)}
        title={
          movementQuickMode === "receive"
            ? "Receive Stock onto Shelf"
            : "Post Stock Movement"
        }
        subtitle={
          movementQuickMode === "receive"
            ? (inBrowserSample ? "Receive more of an item you added to this sample." : "Use a purchase order to receive against a supplier order.")
            : profileConfig.showHanaTabs
                ? "Records a balanced stock movement (Receive 101, Issue 261, Transfer 311, Subcontract 541, Adjust 701)."
                : "Records a stock receipt, work-order issue, transfer, subcontract shipment, or cycle-count adjustment."
        }
        width="md"
        testId="post-stock-movement-drawer"
        footer={
          <div style={{ display: "flex", gap: 8, justifyContent: "flex-end" }}>
            <button type="button" className="btn" onClick={() => setMovementDrawerOpen(false)}>
              Cancel
            </button>
            <button
              type="submit"
              form="post-movement-form"
              className="btn btn-primary"
              data-testid="submit-stock-movement-btn"
              disabled={submittingMovement}
            >
              <ArrowRightLeft size={13} />
              <span>
                {submittingMovement
                  ? "Posting…"
                  : movementQuickMode === "receive"
                    ? "Receive Stock"
                    : "Post Movement"}
              </span>
            </button>
          </div>
        }
      >
        <form id="post-movement-form" onSubmit={(e) => void handlePostMovement(e)} className="form-grid">
          {movementQuickMode === "full" && (
            <div className="field" style={{ gridColumn: "1 / -1" }}>
              <label htmlFor="mvt-type">Movement Type</label>
              <select
                id="mvt-type"
                className="select"
                value={mvtType}
                onChange={(e) => setMvtType(e.target.value)}
              >
                <option value="101">
                  {profileConfig.showHanaTabs ? "Receive 101 — Add Stock onto Shelf" : "Receive Stock — Add Stock onto Shelf"}
                </option>
                <option value="201">
                  {profileConfig.showHanaTabs ? "Internal use (201) — Shop supplies" : "Internal use — Take supplies from stock"}
                </option>
                <option value="261">
                  {profileConfig.showHanaTabs ? "Issue 261 — Issue Parts to Work Order" : "Issue to Work Order — Consume Parts"}
                </option>
                <option value="311">
                  {profileConfig.showHanaTabs ? "Transfer 311 — Move Between Storage Locations" : "Location Transfer — Move Between Locations"}
                </option>
                <option value="541">
                  {profileConfig.showHanaTabs ? "Subcontract 541 — Ship Material to Vendor" : "Subcontract Shipment — Ship Material to Vendor"}
                </option>
                <option value="101-SUB">
                  {profileConfig.showHanaTabs ? "Receive 101-SUB — Return Finished Goods from Vendor" : "Subcontract Receipt — Return Finished Goods from Vendor"}
                </option>
                <option value="701">
                  {profileConfig.showHanaTabs ? "Adjust 701 — Cycle Count Adjustment" : "Count adjustment — Add or subtract units"}
                </option>
                <option value="531">
                  {profileConfig.showHanaTabs ? "By-Product 531 — Regrind / Drop Receipt" : "By-Product Receipt — Regrind / Drop"}
                </option>
                <option value="322">
                  {profileConfig.showHanaTabs ? "Quality Hold 322 — Move to Inspection / Quarantine" : "Quality Hold — Move to Inspection / Quarantine"}
                </option>
                <option value="321">
                  {profileConfig.showHanaTabs ? "Release 321 — Release from Inspection" : "Quality Release — Release from Inspection"}
                </option>
                <option value="551">
                  {profileConfig.showHanaTabs ? "Scrap 551 — Write Off Damaged Stock" : "Scrap Write-Off — Remove Damaged Stock"}
                </option>
                <option value="601">
                  {profileConfig.showHanaTabs ? "Ship 601 — Customer Delivery Issue" : "Customer Shipment — Ship to Customer"}
                </option>
              </select>
            </div>
          )}
          {movementQuickMode === "receive" && receiptParts.length > 0 ? (
            <div className="field" style={{ gridColumn: "1 / -1" }}>
              <label htmlFor="mvt-part">Item</label>
              <select id="mvt-part" className="select" required value={mvtPartId}
                onChange={(e) => chooseMovementPart(receiptParts.find((row) => row.partId === e.target.value))}>
                <option value="" disabled>Choose an item…</option>
                {receiptParts.map((row) => <option key={row.partId} value={row.partId}>{row.name} · {row.sku}</option>)}
              </select>
            </div>
          ) : (
          <div className="field">
            <label htmlFor="mvt-part">Part ID</label>
            <input
              id="mvt-part"
              list="inv-part-options"
              className="input mono"
              required
              value={mvtPartId}
              onChange={(e) => {
                const val = e.target.value;
                const row = shelfRows.find(r => r.partId === val || r.sku === val);
                if (row) {
                  chooseMovementPart(row);
                  return;
                }
                setMvtPartId(val);
                setMvtSloc("");
                setMvtLotId("");
                const matched = itemsList.find((i) => i.id === val || i.sku === val);
                if (matched) setMvtUnit(matched.base_unit || "ea");
                setMvtUnitCost(matched && parseDecimal(matched.standard_unit_cost_6dp) > 0
                  ? matched.standard_unit_cost_6dp : "");
              }}
              placeholder="Choose or enter part ID"
            />
          </div>
          )}
          <div className="field">
            <label htmlFor="mvt-qty">{mvtType === "701" ? "Change in quantity (+ or −)" : "Quantity"}</label>
            <input
              id="mvt-qty"
              type="number" step="any" min={mvtType === "101" ? 0.000001 : undefined}
              className="input mono num"
              required
              value={mvtQty}
              onChange={(e) => setMvtQty(e.target.value)}
            />
          </div>
          <div className="field">
            <label htmlFor="mvt-unit">Unit</label>
            <select
              id="mvt-unit"
              disabled={movementQuickMode === "receive" && Boolean(mvtPartId)}
              className="select mono"
              value={mvtUnit}
              onChange={(e) => setMvtUnit(e.target.value)}
            >
              {unitOptions.map(u => <option key={u.value} value={u.value}>{u.label}</option>)}
            </select>
          </div>
          <div className="field">
            <label htmlFor="mvt-sloc">Storage Location</label>
            <input
              id="mvt-sloc"
              required
              className="input mono"
              list="movement-locations"
              value={mvtSloc}
              onChange={(e) => setMvtSloc(e.target.value)}
            />
            <datalist id="movement-locations">
              {Array.from(new Set(stockPositions.filter(p => p.partId === mvtPartId && p.plant === mvtPlant)
                .map(p => p.storageLocation))).map(bin => <option value={bin} key={bin} />)}
            </datalist>
          </div>
          {(movementQuickMode === "full" || availableShelfPlants.length > 1) && (
            <div className="field">
              <label htmlFor="mvt-plant">Plant</label>
              {movementQuickMode === "receive" ? (
                <select id="mvt-plant" className="select" required value={mvtPlant}
                  onChange={(e) => chooseMovementPart(receiptParts.find((row) => row.partId === mvtPartId), e.target.value)}>
                  <option value="" disabled>Choose a plant…</option>
                  {availableShelfPlants.map((plant) => <option key={plant} value={plant}>{plant}</option>)}
                </select>
              ) : (
              <input
                id="mvt-plant"
                className="input mono"
                value={mvtPlant}
                onChange={(e) => {
                  const plant = e.target.value;
                  const row = shelfRows.find(r => r.partId === mvtPartId);
                  if (plant && row) chooseMovementPart(row, plant);
                  else {
                    setMvtPlant(plant);
                    setMvtSloc("");
                  }
                }}
                placeholder={defaultPlantId}
              />
              )}
            </div>
          )}
          {mvtType === "311" && (
            <div className="field">
              <label htmlFor="mvt-dest-sloc">Destination Location</label>
              <input
                id="mvt-dest-sloc"
                className="input mono"
                value={mvtDestSloc}
                onChange={(e) => setMvtDestSloc(e.target.value)}
              />
            </div>
          )}
          {(mvtType === "541" || mvtType === "101-SUB") && (
            <div className="field">
              <label htmlFor="mvt-vendor">Vendor ID</label>
              <input
                id="mvt-vendor"
                className="input mono"
                required
                value={mvtVendorId}
                onChange={(e) => setMvtVendorId(e.target.value)}
                placeholder="e.g. VEND-ANODIZE-01"
              />
            </div>
          )}
          {mvtType === "101-SUB" && (
            <div className="field">
              <label htmlFor="mvt-svc-fee">Subcontract Service Fee ($)</label>
              <input
                id="mvt-svc-fee"
                className="input mono num"
                value={mvtServiceFee}
                onChange={(e) => setMvtServiceFee(e.target.value)}
                placeholder="e.g. 240.00"
              />
            </div>
          )}
          {(mvtType === "101" || mvtType === "531" || mvtType === "701") && (
            <div className="field">
              <label htmlFor="mvt-cost">Unit cost ({companyCurrency})</label>
              <input
                id="mvt-cost"
                type="number" min="0" step="any" required={movementQuickMode === "receive"}
                className="input mono num"
                value={mvtUnitCost}
                onChange={(e) => setMvtUnitCost(e.target.value)}
                placeholder="e.g. 24.50"
              />
            </div>
          )}
          {movementQuickMode === "receive" && mvtPartId && mvtPlant && mvtSloc.trim() && parseDecimal(mvtQty) > 0 && (() => {
            const held = stockPositions.filter((p) => p.partId === mvtPartId && p.plant === mvtPlant && p.bucket === "Unrestricted"
              && p.storageLocation === mvtSloc.trim() && (p.lotId ?? "") === mvtLotId.trim())
              .reduce((sum, p) => sum + parseDecimal(p.onHand), 0);
            return <div style={{ gridColumn: "1 / -1" }} role="status">
              <strong>{formatQty(held)} → {formatQty(held + parseDecimal(mvtQty))} {mvtUnit}</strong> at {mvtSloc.trim()}
              {mvtUnitCost && ` · Receiving ${formatMoney(parseDecimal(mvtQty) * parseDecimal(mvtUnitCost), companyCurrency)}`}
            </div>;
          })()}
          {movementQuickMode === "full" && mvtType !== "201" && (
            <div className="field">
              <label htmlFor="mvt-order">{mvtType === "261" ? "Work order" : "Order ID (optional)"}</label>
              <input
                id="mvt-order" required={mvtType === "261"}
                className="input mono"
                value={mvtOrderId}
                onChange={(e) => setMvtOrderId(e.target.value)}
              />
            </div>
          )}
          <div className="field">
            <label htmlFor="mvt-lot">Lot / Heat # (optional)</label>
            <input
              id="mvt-lot"
              className="input mono"
              value={mvtLotId}
              onChange={(e) => setMvtLotId(e.target.value)}
            />
          </div>
          <div className="field">
            <label htmlFor="mvt-ref">{mvtType === "201" ? "Recipient or purpose" : "Reference"}</label>
            <input
              id="mvt-ref" required={mvtType === "201"}
              className="input mono"
              value={mvtReference}
              onChange={(e) => setMvtReference(e.target.value)}
              placeholder="Receipt or count reference"
            />
          </div>
          <div className="field" style={{ gridColumn: "1 / -1" }}>
            <label htmlFor="mvt-reason">Note / Reason</label>
            <input
              id="mvt-reason"
              className="input"
              value={mvtReason}
              onChange={(e) => setMvtReason(e.target.value)}
            />
          </div>
        </form>
      </DrawerModal>

      {/* MODAL: Build / Create Work Order for Manufactured Parts */}
      <DrawerModal
        open={Boolean(buildWoPart)}
        onClose={() => setBuildWoPart(null)}
        title={buildWoPart ? `Build / Create Work Order · ${buildWoPart.partId}` : "Create Work Order"}
        subtitle={
          buildWoPart
            ? `${buildWoPart.name} · Rev ${buildWoPart.revision} · Stage a planned work order from stock`
            : undefined
        }
        variant="modal"
        width="md"
        testId="shelf-create-wo-modal"
        footer={
          <div style={{ display: "flex", gap: 8, justifyContent: "flex-end" }}>
            <button type="button" className="btn" onClick={() => setBuildWoPart(null)}>
              Cancel
            </button>
            <button
              type="submit"
              form="shelf-create-wo-form"
              className="btn btn-primary"
              data-testid="shelf-create-wo-submit-btn"
              disabled={submittingBuildWo}
            >
              <Wrench size={13} />
              <span>
                {submittingBuildWo
                  ? "Creating…"
                  : buildWoAutoRelease
                    ? "Create & Release"
                    : "Create Work Order"}
              </span>
            </button>
          </div>
        }
      >
        {buildWoPart && (
          <form
            id="shelf-create-wo-form"
            onSubmit={(e) => void handleCreateWorkOrderFromShelf(e)}
            className="form-grid"
          >
            <div className="field">
              <label htmlFor="build-wo-qty">Quantity ({buildWoPart.unit})</label>
              <input
                id="build-wo-qty"
                type="number"
                min={1}
                step="any"
                className="input mono num"
                data-testid="shelf-create-wo-qty"
                required
                value={buildWoQty}
                onChange={(e) => setBuildWoQty(e.target.value)}
              />
            </div>
            <div className="field" style={{ gridColumn: "1 / -1" }}>
              <label htmlFor="build-wo-plant">Plant</label>
              {availableShelfPlants.length > 0 ? (
                <select
                  id="build-wo-plant"
                  className="select"
                  style={{ width: "100%" }}
                  value={buildWoPlantId}
                  onChange={(e) => setBuildWoPlantId(e.target.value)}
                >
                  {availableShelfPlants.map((pid) => {
                    const matchedPlant = plantsList.find((p) => p.plant_id === pid);
                    const label =
                      matchedPlant?.name && matchedPlant.name !== pid
                        ? `${pid} — ${matchedPlant.name}`
                        : pid;
                    return (
                      <option key={pid} value={pid}>
                        {label}
                      </option>
                    );
                  })}
                </select>
              ) : (
                <input
                  id="build-wo-plant"
                  className="input mono"
                  value={buildWoPlantId}
                  onChange={(e) => setBuildWoPlantId(e.target.value)}
                />
              )}
            </div>
            <div className="field" style={{ gridColumn: "1 / -1" }}>
              <label htmlFor="build-wo-due">Due Date</label>
              <input
                id="build-wo-due"
                type="date"
                className="input mono"
                required
                value={buildWoDueDate}
                onChange={(e) => setBuildWoDueDate(e.target.value)}
              />
            </div>
            <div className="field" style={{ gridColumn: "1 / -1" }}>
              <label
                htmlFor="build-wo-auto-release"
                style={{ display: "inline-flex", alignItems: "center", gap: 8, cursor: "pointer" }}
              >
                <input
                  id="build-wo-auto-release"
                  type="checkbox"
                  data-testid="shelf-create-wo-auto-release"
                  checked={buildWoAutoRelease}
                  disabled={!canReleaseProd}
                  onChange={(e) => setBuildWoAutoRelease(e.target.checked)}
                />
                <span>
                  <strong>Release to shop floor immediately</strong> — leave unchecked to stage as Planned for missing-parts review
                </span>
              </label>
            </div>
          </form>
        )}
      </DrawerModal>
    </>
  );
}
