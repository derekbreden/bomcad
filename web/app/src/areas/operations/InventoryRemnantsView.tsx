import { useEffect, useMemo, useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import type { ColumnDef } from "@tanstack/react-table";
import {
  AlertTriangle,
  ArrowRightLeft,
  Boxes,
  Layers,
  PackagePlus,
  RotateCcw,
  ScanLine,
  Scissors,
  ShieldCheck,
  Upload,
} from "lucide-react";
import { DataTable } from "../../components/DataTable";
import { DrawerModal } from "../../components/DrawerModal";
import { bomcadApi } from "../../api/client";
import { useQueryErrorToast } from "../../api/useQueryErrorToast";
import {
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
import { fileToBase64, formatMoney, parseDecimal, todayIsoDate } from "../../lib/format";
import { hasNativeBarcodeScanner, scanBarcodeNative } from "../../lib/nativeBridge";
import { getProfileConfig } from "../../lib/profiles";
import { useAppState } from "../../state/AppStateContext";
import type { StatusTone } from "../../types/domain";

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

interface StockPositionRow {
  id: string;
  partId: string;
  plant: string;
  storageLocation: string;
  bucket: StockBucketCode;
  bucketQualifier?: string;
  lotId: string;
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

const BUCKET_META: Record<StockBucketCode, { label: string; badgeClass: string; tone: StatusTone }> = {
  Unrestricted: { label: "Unrestricted", badgeClass: "badge-green", tone: "green" },
  QualityInspection: { label: "Quality Inspection", badgeClass: "badge-amber", tone: "amber" },
  Quarantine: { label: "Quarantine", badgeClass: "badge-red", tone: "red" },
  Blocked: { label: "Blocked", badgeClass: "badge-red", tone: "red" },
  ProjectQStock: { label: "Project Q-Stock", badgeClass: "badge-blue", tone: "blue" },
  SalesOrderEStock: { label: "Sales Order E-Stock", badgeClass: "badge-teal", tone: "teal" },
  AtSubcontractor: { label: "At Subcontractor (O)", badgeClass: "badge-orange", tone: "orange" },
  InTransit: { label: "In Transit", badgeClass: "badge-blue", tone: "blue" },
  VendorConsignmentKStock: { label: "Consignment (K)", badgeClass: "badge-amber", tone: "amber" },
  CustomerReturns: { label: "Customer Returns", badgeClass: "badge-red", tone: "red" },
  Unknown: { label: "Restricted / Other", badgeClass: "badge-neutral", tone: "neutral" },
};

const REMNANT_STATUS_META: Record<RemnantStatusCode, { label: string; badgeClass: string; tone: StatusTone }> = {
  Available: { label: "Available", badgeClass: "badge-green", tone: "green" },
  Allocated: { label: "Allocated", badgeClass: "badge-orange", tone: "orange" },
  Consumed: { label: "Consumed", badgeClass: "badge-neutral", tone: "neutral" },
  ScrappedStub: { label: "Scrapped Stub", badgeClass: "badge-red", tone: "red" },
};

/**
 * Decodes Rust `StockBucket` tagged wire format (`{ kind, wbs_id?, vendor_id?, sales_order_id? }`),
 * externally-tagged enum objects, and string forms without EVER mislabeling restricted buckets as
 * green `"Unrestricted"`.
 */
function normalizeBucket(raw: unknown): { bucket: StockBucketCode; qualifier?: string } {
  const mapKindString = (rawKind: string, qualifier?: string): { bucket: StockBucketCode; qualifier?: string } => {
    const norm = rawKind.trim().toLowerCase().replace(/[\s-]+/g, "_");
    if (norm === "unrestricted") return { bucket: "Unrestricted" };
    if (norm === "quality_inspection" || norm === "qualityinspection" || norm === "qi") {
      return { bucket: "QualityInspection", qualifier };
    }
    if (norm === "quarantine") return { bucket: "Quarantine", qualifier };
    if (norm === "blocked") return { bucket: "Blocked", qualifier };
    if (norm === "project_q_stock" || norm === "projectqstock" || norm.startsWith("project_q_stock:")) {
      const q = qualifier ?? (rawKind.includes(":") ? rawKind.split(":").slice(1).join(":") : undefined);
      return { bucket: "ProjectQStock", qualifier: q };
    }
    if (
      norm === "sales_order_e_stock" ||
      norm === "salesorderestock" ||
      norm === "sales_order_e" ||
      norm.startsWith("sales_order_e:")
    ) {
      const q = qualifier ?? (rawKind.includes(":") ? rawKind.split(":").slice(1).join(":") : undefined);
      return { bucket: "SalesOrderEStock", qualifier: q };
    }
    if (
      norm === "at_subcontractor" ||
      norm === "atsubcontractor" ||
      norm.startsWith("at_subcontractor:")
    ) {
      const q = qualifier ?? (rawKind.includes(":") ? rawKind.split(":").slice(1).join(":") : undefined);
      return { bucket: "AtSubcontractor", qualifier: q };
    }
    if (norm === "in_transit" || norm === "intransit") return { bucket: "InTransit", qualifier };
    if (
      norm === "vendor_consignment_k_stock" ||
      norm === "vendorconsignmentkstock" ||
      norm === "consignment_k_stock" ||
      norm.startsWith("vendor_consignment_k:")
    ) {
      const q = qualifier ?? (rawKind.includes(":") ? rawKind.split(":").slice(1).join(":") : undefined);
      return { bucket: "VendorConsignmentKStock", qualifier: q };
    }
    if (norm === "customer_returns" || norm === "customerreturns") {
      return { bucket: "CustomerReturns", qualifier };
    }
    return { bucket: "Unknown", qualifier: rawKind };
  };

  if (typeof raw === "string") {
    return mapKindString(raw);
  }

  if (raw && typeof raw === "object") {
    const obj = raw as Record<string, unknown>;
    if (typeof obj.kind === "string") {
      const qualifier =
        typeof obj.wbs_id === "string"
          ? obj.wbs_id
          : typeof obj.vendor_id === "string"
            ? obj.vendor_id
            : typeof obj.sales_order_id === "string"
              ? obj.sales_order_id
              : undefined;
      return mapKindString(obj.kind, qualifier);
    }
    const keys = Object.keys(obj);
    if (keys.length === 1) {
      const variant = keys[0];
      const inner = obj[variant];
      let qualifier: string | undefined;
      if (typeof inner === "string") {
        qualifier = inner;
      } else if (inner && typeof inner === "object") {
        const innerObj = inner as Record<string, unknown>;
        if (typeof innerObj.wbs_id === "string") qualifier = innerObj.wbs_id;
        else if (typeof innerObj.vendor_id === "string") qualifier = innerObj.vendor_id;
        else if (typeof innerObj.sales_order_id === "string") qualifier = innerObj.sales_order_id;
      }
      return mapKindString(variant, qualifier);
    }
  }

  return { bucket: "Unknown" };
}

function formatCrossSection(raw: unknown, fallback: string): string {
  if (typeof raw === "string" && raw.trim().length > 0) return raw.trim();
  if (raw && typeof raw === "object") {
    const cs = raw as Record<string, unknown>;
    const shape = String(cs.shape ?? "").toLowerCase();
    if (shape === "round" && cs.diameter_in !== undefined) {
      return `Ø${String(cs.diameter_in)}" Round`;
    }
    if (shape === "square" && cs.side_in !== undefined) {
      return `${String(cs.side_in)}" × ${String(cs.side_in)}" Square`;
    }
    if (shape === "rectangle" && cs.width_in !== undefined && cs.thickness_in !== undefined) {
      return `${String(cs.width_in)}" × ${String(cs.thickness_in)}" Rect`;
    }
    if (shape === "hex" && cs.across_flats_in !== undefined) {
      return `${String(cs.across_flats_in)}" Hex`;
    }
    if (shape === "tube" && cs.od_in !== undefined && cs.wall_in !== undefined) {
      return `Ø${String(cs.od_in)}" × ${String(cs.wall_in)}" Wall Tube`;
    }
    if (shape === "custom_area" && cs.area_sq_in !== undefined) {
      return `${String(cs.area_sq_in)} in²`;
    }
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

function extractLiveStock(raw: Record<string, unknown> | undefined): StockPositionRow[] | null {
  if (!raw || typeof raw !== "object" || !Array.isArray(raw.positions)) return null;
  return (raw.positions as Array<Record<string, unknown>>).map((pos, idx) => {
    const decoded = normalizeBucket(pos.bucket);
    return {
      id: `${String(pos.part_id ?? idx)}-${String(pos.plant ?? "")}-${String(pos.storage_location ?? "")}-${decoded.bucket}-${idx}`,
      partId: String(pos.part_id ?? ""),
      plant: String(pos.plant ?? "US-01"),
      storageLocation: String(pos.storage_location ?? "RAW"),
      bucket: decoded.bucket,
      bucketQualifier: decoded.qualifier,
      lotId: String(pos.lot_id ?? pos.serial_no ?? "—"),
      onHand: String(pos.on_hand ?? "0"),
      reserved: String(pos.reserved ?? "0"),
      available: String(pos.available ?? pos.on_hand ?? "0"),
      unit: String(pos.base_unit ?? "ea"),
      unitCost: String(pos.unit_cost ?? "0.00"),
      totalValue: String(pos.total_value ?? "0.00"),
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
    if (rawStatus.includes("scrapped")) {
      status = "ScrappedStub";
    } else if (rawStatus.includes("consum") || remainingNum <= 0) {
      status = "Consumed";
    } else if (rawStatus.includes("alloc")) {
      status = "Allocated";
    } else {
      status = "Available";
    }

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

export function InventoryRemnantsView() {
  const {
    activeTenant,
    activeTenantObj,
    activeTenantProfile,
    hanaMeta,
    isLiveServerConnected,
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

  const shouldDefaultHana = isOfflineBkq || (isLiveServerConnected && hanaMeta.active);

  const [subtab, setSubtab] = useState<"ledger-remnants" | "hana-mmbe">(
    shouldDefaultHana ? "hana-mmbe" : "ledger-remnants",
  );
  const [mmbeFilter, setMmbeFilter] = useState<string>("all");
  const [previewRemnants, setPreviewRemnants] = useState<BarRemnantRow[]>(() =>
    mapDemoRemnants(DEMO_REMNANTS),
  );
  const [selectedId, setSelectedId] = useState<string | null>(null);
  const [cutOrderId, setCutOrderId] = useState("WO-8821");
  const [cutBlankCount, setCutBlankCount] = useState("1");
  const [cutLengthIn, setCutLengthIn] = useState("6.250000");
  const [sawKerfOverrideIn, setSawKerfOverrideIn] = useState("0.125000");

  // Drawer 1: Receive Bar Stock + MTR (`POST /ledger/remnants/receive`)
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

  // Drawer 2: Return Drop Remnant (`POST /ops/work-orders/{id}/remnant-return`)
  const [returnDrawerOpen, setReturnDrawerOpen] = useState(false);
  const [retWorkOrderId, setRetWorkOrderId] = useState("WO-8821");
  const [retRemnantId, setRetRemnantId] = useState("");
  const [retRemainingIn, setRetRemainingIn] = useState("18.500000");
  const [retRackLocation, setRetRackLocation] = useState("RACK-DROP-B2");
  const [retNotes, setRetNotes] = useState("Usable saw drop returned from CNC job");
  const [submittingReturn, setSubmittingReturn] = useState(false);

  // Drawer 3: Post Stock Movement (`POST /ledger/movements` including 541 / 101-SUB / 531)
  const [movementDrawerOpen, setMovementDrawerOpen] = useState(false);
  const [mvtType, setMvtType] = useState<string>("541");
  const [mvtPartId, setMvtPartId] = useState("");
  const [mvtPlant, setMvtPlant] = useState("");
  const [mvtSloc, setMvtSloc] = useState("MAIN");
  const [mvtDestSloc, setMvtDestSloc] = useState("QA");
  const [mvtQty, setMvtQty] = useState("10");
  const [mvtUnit, setMvtUnit] = useState("ea");
  const [mvtUnitCost, setMvtUnitCost] = useState("");
  const [mvtVendorId, setMvtVendorId] = useState("");
  const [mvtServiceFee, setMvtServiceFee] = useState("");
  const [mvtOrderId, setMvtOrderId] = useState("");
  const [mvtLotId, setMvtLotId] = useState("");
  const [mvtReference, setMvtReference] = useState("");
  const [mvtReason, setMvtReason] = useState("");
  const [submittingMovement, setSubmittingMovement] = useState(false);

  useEffect(() => {
    const wantHana =
      (!isLiveServerConnected && isHanaSandboxTenant(activeTenant)) ||
      (isLiveServerConnected && hanaMeta.active);
    setSubtab(wantHana ? "hana-mmbe" : "ledger-remnants");
    setMmbeFilter("all");
  }, [activeTenant, isLiveServerConnected, hanaMeta.active]);

  useEffect(() => {
    if (subtab === "hana-mmbe" && !profileConfig.showHanaTabs) {
      setSubtab("ledger-remnants");
    }
  }, [subtab, profileConfig.showHanaTabs]);

  const stockQuery = useQuery({
    queryKey: ["ledger-stock", activeTenant],
    queryFn: () => bomcadApi.getStockLedger(activeTenant, { company: activeCompany }),
    enabled: isLiveServerConnected && subtab === "ledger-remnants",
    retry: false,
  });

  const remnantsQuery = useQuery({
    queryKey: ["ledger-remnants", activeTenant],
    queryFn: () => bomcadApi.getRemnants(activeTenant, { company: activeCompany }),
    enabled: isLiveServerConnected && subtab === "ledger-remnants",
    retry: false,
  });

  const hanaSpecialStockQuery = useQuery({
    queryKey: ["hana-special-stock", activeTenant],
    queryFn: () => bomcadApi.getHanaSpecialStock(activeTenant),
    enabled: isLiveServerConnected && subtab === "hana-mmbe",
    retry: false,
  });

  const hanaWmPmQmQuery = useQuery({
    queryKey: ["hana-wm-pm-qm-inv", activeTenant],
    queryFn: () => bomcadApi.getHanaWmPmQm(activeTenant),
    enabled: isLiveServerConnected && subtab === "hana-mmbe",
    retry: false,
  });

  useQueryErrorToast(
    "Stock ledger query",
    stockQuery.error,
    isLiveServerConnected && subtab === "ledger-remnants",
  );
  useQueryErrorToast(
    "Bar remnants query",
    remnantsQuery.error,
    isLiveServerConnected && subtab === "ledger-remnants",
  );
  useQueryErrorToast(
    "HANA special stock query",
    hanaSpecialStockQuery.error,
    isLiveServerConnected && subtab === "hana-mmbe",
  );

  const stockPositions = useMemo<StockPositionRow[]>(() => {
    const live = extractLiveStock(stockQuery.data);
    if (live) return live;
    return isLiveServerConnected ? [] : mapDemoStock(DEMO_STOCK_POSITIONS);
  }, [stockQuery.data, isLiveServerConnected]);

  const remnants = useMemo<BarRemnantRow[]>(() => {
    const live = extractLiveRemnants(remnantsQuery.data);
    if (live) return live;
    return isLiveServerConnected ? [] : previewRemnants;
  }, [remnantsQuery.data, isLiveServerConnected, previewRemnants]);

  // 100% Live HANA MMBE rows when live (NEVER falling back to BKQ_SPECIAL_STOCK_ROWS!)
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

  const liveMmbeStats = useMemo(() => {
    const mardRows = mmbeRows.filter((r) => r.sapTable === "MARD");
    const mardUnres = mardRows
      .filter((r) => r.nettableForMrp && !r.qalsLot)
      .reduce((acc, r) => acc + r.qty, 0);
    const mardQm = mardRows
      .filter((r) => Boolean(r.qalsLot) || r.bucketLabel.toLowerCase().includes("quality"))
      .reduce((acc, r) => acc + r.qty, 0);
    const mardBlocked = mardRows
      .filter((r) => r.bucketLabel.toLowerCase().includes("blocked"))
      .reduce((acc, r) => acc + r.qty, 0);
    const mslbRows = mmbeRows.filter(
      (r) => r.sapTable === "MSLB" || r.specialStockIndicator === "O",
    );
    const mslbQty = mslbRows.reduce((acc, r) => acc + r.qty, 0);
    const mskaRows = mmbeRows.filter(
      (r) => r.sapTable === "MSKA" || r.specialStockIndicator === "E",
    );
    const mskaQty = mskaRows.reduce((acc, r) => acc + r.qty, 0);
    const mkolRows = mmbeRows.filter(
      (r) => r.sapTable === "MKOL" || r.specialStockIndicator === "K",
    );
    const mkolQty = mkolRows.reduce((acc, r) => acc + r.qty, 0);
    const mchbRows = mmbeRows.filter((r) => r.sapTable === "MCHB" || Boolean(r.expiryDate));
    const mchbValidQty = mchbRows
      .filter((r) => !r.expired && r.nettableForMrp)
      .reduce((acc, r) => acc + r.qty, 0);
    const expiredRows = mmbeRows.filter((r) => r.expired);
    const expiredQty = expiredRows.reduce((acc, r) => acc + r.qty, 0);
    const uniqueMaterials = Array.from(
      new Set(mmbeRows.map((r) => r.material).filter((m) => m.trim().length > 0)),
    ).sort();
    const asOfDate = String(
      (hanaSpecialStockQuery.data as Record<string, unknown> | undefined)?.as_of_date ??
        hanaMeta.asOfDate ??
        "",
    );
    return {
      mardRows,
      mardUnres,
      mardQm,
      mardBlocked,
      mslbRows,
      mslbQty,
      mskaRows,
      mskaQty,
      mkolRows,
      mkolQty,
      mchbRows,
      mchbValidQty,
      expiredRows,
      expiredQty,
      uniqueMaterials,
      asOfDate,
    };
  }, [mmbeRows, hanaSpecialStockQuery.data, hanaMeta.asOfDate]);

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
        await queryClient.invalidateQueries({ queryKey: ["ledger-remnants", activeTenant] });
        await queryClient.invalidateQueries({ queryKey: ["ledger-stock", activeTenant] });
        const remOut = (res.remnant ?? {}) as Record<string, unknown>;
        const nextLen = String(
          remOut.remaining_length_in ?? Math.max(0, current - totalConsume).toFixed(6),
        );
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
        r.id === rem.id
          ? { ...r, remainingIn: nextLen, status: nextNum <= 0 ? "Consumed" : r.status }
          : r,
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
    if (rcvShape === "round") {
      crossSection = { shape: "round", diameter_in: rcvDim1 || "2.000" };
    } else if (rcvShape === "rectangle") {
      crossSection = { shape: "rectangle", width_in: rcvDim1 || "2.500", thickness_in: rcvDim2 || "4.000" };
    } else if (rcvShape === "square") {
      crossSection = { shape: "square", side_in: rcvDim1 || "2.000" };
    } else if (rcvShape === "hex") {
      crossSection = { shape: "hex", across_flats_in: rcvDim1 || "1.500" };
    } else {
      crossSection = { shape: "tube", od_in: rcvDim1 || "2.500", wall_in: rcvDim2 || "0.250" };
    }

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
        // Matches exact Rust `ReceiveBarRequest` (`crates/ledger/src/remnants.rs:552-579`)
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
        await queryClient.invalidateQueries({ queryKey: ["ledger-remnants", activeTenant] });
        await queryClient.invalidateQueries({ queryKey: ["ledger-stock", activeTenant] });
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
        await queryClient.invalidateQueries({ queryKey: ["ledger-remnants", activeTenant] });
        await queryClient.invalidateQueries({ queryKey: ["ledger-stock", activeTenant] });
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
    if (!partId || qtyNum <= 0) {
      pushToast({ tone: "error", title: "Part ID and positive quantity are required" });
      return;
    }
    setSubmittingMovement(true);
    try {
      if (isLiveServerConnected) {
        await bomcadApi.postStockMovement(activeTenant, {
          movement_type: mvtType,
          company: activeCompany,
          plant: mvtPlant.trim() || undefined,
          storage_location: mvtSloc.trim() || "MAIN",
          part_id: partId,
          qty: mvtQty.trim(),
          unit: mvtUnit.trim() || "ea",
          posting_date: todayIsoDate(),
          unit_cost: mvtUnitCost.trim() || undefined,
          vendor_id: mvtVendorId.trim() || undefined,
          service_fee_total: mvtServiceFee.trim() || undefined,
          dest_storage_location: mvtType === "311" ? mvtDestSloc.trim() || undefined : undefined,
          order_id: mvtOrderId.trim() || undefined,
          lot_id: mvtLotId.trim() || undefined,
          reference: mvtReference.trim() || `MVT-${mvtType}`,
          reason: mvtReason.trim() || undefined,
        });
        await queryClient.invalidateQueries({ queryKey: ["ledger-stock", activeTenant] });
        await queryClient.invalidateQueries({ queryKey: ["ledger-remnants", activeTenant] });
        await queryClient.invalidateQueries({ queryKey: ["overview", activeTenant] });
      }
      pushToast({
        tone: "ok",
        title: `Posted stock movement ${mvtType} (${qtyNum} ${mvtUnit} of ${partId})`,
        detail: mvtVendorId ? `Vendor ${mvtVendorId} · GL & Stock Ledger updated.` : "GL & Stock Ledger updated.",
      });
      setMovementDrawerOpen(false);
    } catch (err) {
      reportApiError(`Stock movement ${mvtType}`, err);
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

  const inspectMmbeRow = (row: HanaSpecialStockRow | undefined) => {
    if (!row) return;
    setSelectedId(row.id);
    const zzExtensions: Record<string, string> = {};
    if (row.zzHeatLot) zzExtensions.ZZ_HEAT_LOT = row.zzHeatLot;
    if (row.expiryDate) zzExtensions.MCHA_VFDAT = row.expiryDate;
    if (row.qalsLot) zzExtensions.QALS_PRUEFLOS = row.qalsLot;
    if (row.sapTable === "MKOL") zzExtensions.MRKO_VALUATION = "$0.00 until 411 K";

    inspect({
      id: `${row.sapTable}:${row.plant}:${row.material}:${row.batchOrOwner}`,
      kind: `MMBE · ${row.bucketLabel}`,
      area: "operations",
      title: `${row.material} (${row.qty} ${row.unit})`,
      status: {
        label: row.expired
          ? `EXPIRED ${row.expiryDate}`
          : row.nettableForMrp
            ? "Nettable for MRP"
            : "Segregated / Non-Nettable",
        tone: row.expired ? "red" : row.nettableForMrp ? "green" : "orange",
      },
      deepLink: `bomcad://${activeTenant}/operations/inventory/mmbe/${row.sapTable}/${row.plant}/${row.material}`,
      hanaLineageRef: isLiveServerConnected ? { entity: "material", id: row.material } : undefined,
      sapLineage: {
        sourceTable: row.qalsLot
          ? `${row.sapTable} / QALS`
          : row.sapTable === "MCHB"
            ? "MCHB / MCHA / MCH1"
            : row.sapTable,
        sapKey: `${row.plant} / ${row.sloc} / ${row.material} / ${row.batchOrOwner}`,
        mandt: isLiveServerConnected ? hanaMeta.mandt || "—" : "100",
        scalingNote:
          row.sapTable === "MKOL"
            ? "Vendor Consignment K · GL Valuation $0.00 until 411 K"
            : row.valuation.startsWith("¥")
              ? "TCURX JPY ×100 Verified"
              : `GL Account ${row.glAccount}`,
        rawColumnCount: 132,
        zzExtensions: Object.keys(zzExtensions).length > 0 ? zzExtensions : { SOBKZ: row.specialStockIndicator },
      },
      sections: [
        {
          title: "5-Way Special Stock & MRP Netting",
          items: [
            { label: "SAP Bucket", value: `${row.sapTable} · ${row.specialStockIndicator}`, mono: true },
            { label: "Plant / SLoc", value: `${row.plant} / ${row.sloc}`, mono: true },
            { label: "Batch / Owner", value: row.batchOrOwner, mono: true },
            { label: "Quantity", value: `${row.qty} ${row.unit}`, mono: true },
            { label: "GL Account / Valuation", value: `${row.glAccount} · ${row.valuation}`, mono: true },
            {
              label: "MRP / ATP Nettable",
              value: row.nettableForMrp ? "YES — Included" : "NO — Strictly Excluded",
              tone: row.nettableForMrp ? "green" : "red",
            },
            { label: "Rule Detail", value: row.note },
          ],
        },
      ],
    });
  };

  const stockColumns = useMemo<ColumnDef<StockPositionRow, unknown>[]>(
    () => [
      {
        accessorKey: "partId",
        header: "Part ID",
        cell: ({ row }) => (
          <span className="mono" style={{ fontWeight: 700 }}>
            {row.original.partId}
          </span>
        ),
      },
      {
        accessorKey: "plant",
        header: "Plant / Bin",
        cell: ({ row }) => (
          <span className="mono">
            {row.original.plant} · {row.original.storageLocation}
          </span>
        ),
      },
      {
        accessorKey: "bucket",
        header: "Stock Bucket",
        cell: ({ row }) => {
          const meta = BUCKET_META[row.original.bucket] ?? BUCKET_META.Unknown;
          return (
            <div style={{ display: "inline-flex", alignItems: "center", gap: 6, flexWrap: "wrap" }}>
              <span className={`badge ${meta.badgeClass}`}>{meta.label}</span>
              {row.original.bucketQualifier && (
                <span className="mono" style={{ fontSize: "var(--text-xs)", color: "var(--text-muted)" }}>
                  {row.original.bucketQualifier}
                </span>
              )}
            </div>
          );
        },
      },
      {
        accessorKey: "lotId",
        header: "Heat / Lot",
        cell: ({ row }) => <span className="mono">{row.original.lotId}</span>,
      },
      {
        accessorKey: "onHand",
        header: "On Hand",
        meta: { align: "right" },
        cell: ({ row }) => <span className="mono num">{row.original.onHand}</span>,
      },
      {
        accessorKey: "available",
        header: "Available",
        meta: { align: "right" },
        cell: ({ row }) => <span className="mono num">{row.original.available}</span>,
      },
      {
        accessorKey: "totalValue",
        header: "Valuation",
        meta: { align: "right" },
        cell: ({ row }) => <span className="money">{formatMoney(row.original.totalValue)}</span>,
      },
    ],
    [],
  );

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
        header: "Remaining (in · 6-dp)",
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
            row.original.status === "Consumed" ||
            row.original.status === "ScrappedStub" ||
            parseDecimal(row.original.remainingIn) <= 0;
          return (
            <button
              type="button"
              className="btn"
              disabled={disabled}
              onClick={(e) => {
                e.stopPropagation();
                void handleCutRemnant(row.original);
              }}
            >
              <Scissors size={12} />
              <span>Cut {cutLengthIn.slice(0, 5)}"</span>
            </button>
          );
        },
      },
    ],
    [cutLengthIn, cutOrderId, cutBlankCount, sawKerfOverrideIn, isLiveServerConnected, activeTenant, activeCompany],
  );

  const mmbeFilterOptions = isLiveServerConnected
    ? ["all", ...liveMmbeStats.uniqueMaterials]
    : ["all", "BK-VALVE-BODY-316", "BK-SEAL-VITON-80", "BK-VLV-400"];

  return (
    <>
      <div className="view-header">
        <div>
          <h1 className="view-title">Inventory Buckets & 6-dp Bar Remnants</h1>
          <p className="view-subtitle">
            Strict isolation across Unrestricted, Quality Inspection, Quarantine, Blocked, Q-Stock, Subcontractor (O), MTO (E), Consignment (K), and 6-dp bar drops.
          </p>
        </div>
        {subtab === "ledger-remnants" && (
          <div className="view-actions" style={{ flexWrap: "wrap" }}>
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
            <button
              type="button"
              className="btn"
              data-testid="post-stock-movement-btn"
              onClick={() => setMovementDrawerOpen(true)}
            >
              <ArrowRightLeft size={13} />
              <span>Post Movement (541 / 101-SUB / 531)</span>
            </button>
            {hasNativeBarcodeScanner() && (
              <button type="button" className="btn" onClick={() => void handleScanBarcode()}>
                <ScanLine size={13} />
                <span>Scan Barcode</span>
              </button>
            )}
          </div>
        )}
      </div>

      <div className="subtabs" role="tablist" aria-label="Inventory sections">
        <button
          type="button"
          role="tab"
          aria-selected={subtab === "ledger-remnants"}
          className={`subtab${subtab === "ledger-remnants" ? " active" : ""}`}
          onClick={() => setSubtab("ledger-remnants")}
        >
          <Scissors size={13} />
          <span>Stock Ledger & 6-dp Remnants</span>
        </button>
        {profileConfig.showHanaTabs && (
          <button
            type="button"
            role="tab"
            aria-selected={subtab === "hana-mmbe"}
            className={`subtab${subtab === "hana-mmbe" ? " active" : ""}`}
            onClick={() => setSubtab("hana-mmbe")}
            data-testid="hana-mmbe-tab"
          >
            <Layers size={13} />
            <span>SAP HANA 5-Way Special Stock (MMBE)</span>
          </button>
        )}
      </div>

      {subtab === "ledger-remnants" && (
        <>
          <div className="card">
            <div className="card-header">
              <h2 className="card-title">
                <Boxes size={14} />
                <span>Stock Ledger Positions</span>
              </h2>
              <span className="badge badge-teal">FIFO / Moving Average</span>
            </div>
            <DataTable
              data={stockPositions}
              columns={stockColumns}
              getRowId={(r) => r.id}
              selectedId={selectedId}
              onSelectRow={(pos) => {
                setSelectedId(pos.id);
                const bucketMeta = BUCKET_META[pos.bucket] ?? BUCKET_META.Unknown;
                inspect({
                  id: pos.id,
                  kind: `Stock · ${bucketMeta.label}`,
                  area: "operations",
                  title: `${pos.partId} @ ${pos.storageLocation}`,
                  status: { label: bucketMeta.label, tone: bucketMeta.tone },
                  deepLink: `bomcad://${activeTenant}/operations/inventory/${pos.partId}/${pos.lotId}`,
                  sections: [
                    {
                      title: "Quantities & Valuation",
                      items: [
                        { label: "Plant / Bin", value: `${pos.plant} · ${pos.storageLocation}`, mono: true },
                        {
                          label: "Bucket",
                          value: pos.bucketQualifier
                            ? `${bucketMeta.label} (${pos.bucketQualifier})`
                            : bucketMeta.label,
                          tone: bucketMeta.tone,
                        },
                        { label: "Heat / Lot", value: pos.lotId, mono: true },
                        { label: "On Hand (6-dp)", value: pos.onHand, mono: true },
                        { label: "Available", value: pos.available, mono: true },
                        { label: "Total Value", value: formatMoney(pos.totalValue), mono: true },
                      ],
                    },
                  ],
                });
              }}
              searchPlaceholder="Filter stock by part, bucket, or heat lot…"
            />
          </div>

          <div className="card">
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
                    style={{ width: 96 }}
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
              onSelectRow={(rem) => {
                setSelectedId(rem.id);
                const statusMeta = REMNANT_STATUS_META[rem.status];
                inspect({
                  id: rem.id,
                  kind: "6-dp Bar Remnant",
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
        </>
      )}

      {subtab === "hana-mmbe" && (
        <div data-testid="hana-mmbe-matrix" style={{ display: "flex", flexDirection: "column", gap: "var(--gap-md)" }}>
          {/* 5-Way MMBE KPI Strip: 100% Dynamic in Live Mode, Preserved BKQ Preview Offline */}
          {isLiveServerConnected ? (
            <div className="kpi-grid">
              <div className="kpi-card" onClick={() => inspectMmbeRow(liveMmbeStats.mardRows[0])}>
                <span className="kpi-label">MARD Plant Stock</span>
                <span className="kpi-value mono num">
                  {liveMmbeStats.mardUnres} / {liveMmbeStats.mardQm} / {liveMmbeStats.mardBlocked} EA
                </span>
                <span className="kpi-sub">Unres · QM Inspection · Blocked ({liveMmbeStats.mardRows.length} rows)</span>
              </div>
              <div className="kpi-card" onClick={() => inspectMmbeRow(liveMmbeStats.mslbRows[0])}>
                <span className="kpi-label">MSLB Subcontract (O)</span>
                <span className="kpi-value mono num">{liveMmbeStats.mslbQty} EA</span>
                <span className="kpi-sub">{liveMmbeStats.mslbRows.length} vendor-held pool(s)</span>
              </div>
              <div className="kpi-card" onClick={() => inspectMmbeRow(liveMmbeStats.mskaRows[0])}>
                <span className="kpi-label">MSKA MTO Stock (E)</span>
                <span className="kpi-value mono num">{liveMmbeStats.mskaQty} EA</span>
                <span className="kpi-sub">{liveMmbeStats.mskaRows.length} sales-order pegged pool(s)</span>
              </div>
              <div className="kpi-card" onClick={() => inspectMmbeRow(liveMmbeStats.mkolRows[0])}>
                <span className="kpi-label">MKOL Consignment (K)</span>
                <span className="kpi-value mono num">{liveMmbeStats.mkolQty} EA @ $0.00</span>
                <span className="kpi-sub">Vendor-owned until 411 K ({liveMmbeStats.mkolRows.length} rows)</span>
              </div>
              <div className="kpi-card" onClick={() => inspectMmbeRow(liveMmbeStats.mchbRows[0])}>
                <span className="kpi-label">MCHB Batch Nettable</span>
                <span className="kpi-value mono num" style={{ color: "var(--status-green)" }}>
                  {liveMmbeStats.mchbValidQty} EA Nettable
                </span>
                <span
                  className="kpi-sub"
                  style={{ color: liveMmbeStats.expiredQty > 0 ? "var(--status-red)" : undefined }}
                >
                  {liveMmbeStats.expiredQty > 0
                    ? `${liveMmbeStats.expiredQty} EA Expired (${liveMmbeStats.expiredRows.length} batch) Excluded`
                    : "0 Expired Batches"}
                </span>
              </div>
            </div>
          ) : (
            <div className="kpi-grid">
              <div className="kpi-card" onClick={() => inspectMmbeRow(mmbeRows[0])}>
                <span className="kpi-label">MARD Plant Stock (1010)</span>
                <span className="kpi-value mono num">40 / 12 / 6 EA</span>
                <span className="kpi-sub">Unres · QM (QALS 01000049210) · Blocked</span>
              </div>
              <div className="kpi-card" onClick={() => inspectMmbeRow(mmbeRows[3])}>
                <span className="kpi-label">MSLB Subcontract (O)</span>
                <span className="kpi-value mono num">25 EA</span>
                <span className="kpi-sub">At VEND-JP-COAT · GL 1315</span>
              </div>
              <div className="kpi-card" onClick={() => inspectMmbeRow(mmbeRows[4])}>
                <span className="kpi-label">MSKA MTO Stock (E)</span>
                <span className="kpi-value mono num">18 EA</span>
                <span className="kpi-sub">Pegged SO 0000501887/000010</span>
              </div>
              <div className="kpi-card" onClick={() => inspectMmbeRow(mmbeRows[5])}>
                <span className="kpi-label">MKOL Consignment (K)</span>
                <span className="kpi-value mono num">100 EA @ $0.00</span>
                <span className="kpi-sub">VEND-PARKER · $0.00 GL until 411 K</span>
              </div>
              <div className="kpi-card" onClick={() => inspectMmbeRow(mmbeRows[7])}>
                <span className="kpi-label">MCHB Nettable (3010)</span>
                <span className="kpi-value mono num" style={{ color: "var(--status-green)" }}>
                  50 EA Nettable
                </span>
                <span className="kpi-sub" style={{ color: "var(--status-red)" }}>
                  30 EA Expired (B2025-041) Excluded
                </span>
              </div>
            </div>
          )}

          {/* Dynamic Expired Batch Shelf-Life Guard Banner */}
          {isLiveServerConnected ? (
            liveMmbeStats.expiredRows.length > 0 && (
              <div className="banner banner-warn" style={{ alignItems: "center", justifyContent: "space-between", flexWrap: "wrap" }}>
                <span style={{ display: "inline-flex", alignItems: "center", gap: 8 }}>
                  <AlertTriangle size={15} style={{ color: "var(--status-red)" }} />
                  <span>
                    <strong>Batch Shelf-Life Guard{liveMmbeStats.asOfDate ? ` (As Of ${liveMmbeStats.asOfDate})` : ""}:</strong>{" "}
                    {liveMmbeStats.expiredRows.length} expired batch(es) totaling{" "}
                    <strong className="mono">{liveMmbeStats.expiredQty} EA</strong> (
                    {liveMmbeStats.expiredRows
                      .slice(0, 3)
                      .map((r) => `${r.material} ${r.batchOrOwner} VFDAT ${r.expiryDate ?? "expired"}`)
                      .join(", ")}
                    ) strictly excluded from MRP/ATP netting.
                  </span>
                </span>
                <span className="badge badge-green mono">Nettable Batches: {liveMmbeStats.mchbValidQty} EA</span>
              </div>
            )
          ) : (
            <div className="banner banner-warn" style={{ alignItems: "center", justifyContent: "space-between", flexWrap: "wrap" }}>
              <span style={{ display: "inline-flex", alignItems: "center", gap: 8 }}>
                <AlertTriangle size={15} style={{ color: "var(--status-red)" }} />
                <span>
                  <strong>Batch Shelf-Life Guard (As Of 2026-06-15):</strong> BK-SEAL-VITON-80 in Plant 3010 holds 80 EA raw MARD.LABST, but Batch{" "}
                  <strong className="mono">B2025-041 (30 EA · VFDAT 2026-05-31)</strong> is <strong style={{ color: "var(--status-red)" }}>EXPIRED 2026-05-31</strong> and excluded — Nettable Supply ={" "}
                  <strong className="mono">50 EA</strong> (Batch B2026-099).
                </span>
              </span>
              <span className="badge badge-green mono">Nettable: 50 EA</span>
            </div>
          )}

          <div className="card">
            <div className="card-header">
              <h2 className="card-title">
                <Boxes size={14} />
                <span>
                  5-Way MMBE Special Stock & Batch Shelf-Life Matrix (MANDT {isLiveServerConnected ? hanaMeta.mandt || "—" : "100"})
                </span>
              </h2>
              <div className="segmented" role="group" aria-label="Filter MMBE by material">
                {mmbeFilterOptions.map((mat) => (
                  <button
                    key={mat}
                    type="button"
                    className={mmbeFilter === mat ? "active" : ""}
                    onClick={() => setMmbeFilter(mat)}
                  >
                    {mat === "all" ? "All Materials" : mat}
                  </button>
                ))}
              </div>
            </div>
            {filteredMmbeRows.length === 0 ? (
              <div className="card-body" style={{ color: "var(--text-muted)", fontSize: "var(--text-sm)" }}>
                {hanaSpecialStockQuery.isLoading
                  ? "Loading live HANA MMBE special stock…"
                  : "No special stock rows imported for this snapshot."}
              </div>
            ) : (
              <div className="table-wrap">
                <table className="data-table">
                  <thead>
                    <tr>
                      <th>SAP Table / Bucket</th>
                      <th>Material</th>
                      <th>Plant / SLoc</th>
                      <th>Batch / Special Owner</th>
                      <th className="align-right">Qty</th>
                      <th>GL / Valuation</th>
                      <th>Shelf-Life / QM Status</th>
                      <th>MRP Nettable</th>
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
                        <td>
                          <div style={{ display: "flex", alignItems: "center", gap: 6 }}>
                            <span className="badge badge-teal mono">{row.sapTable}</span>
                            <span style={{ fontWeight: 600 }}>{row.specialStockIndicator}</span>
                          </div>
                        </td>
                        <td className="mono" style={{ fontWeight: 700 }}>{row.material}</td>
                        <td className="mono">{row.plant} / {row.sloc}</td>
                        <td>
                          <div className="mono" style={{ fontWeight: 600 }}>{row.batchOrOwner}</div>
                          {row.zzHeatLot && (
                            <div className="mono" style={{ fontSize: "var(--text-xs)", color: "var(--text-muted)" }}>
                              ZZ_HEAT_LOT={row.zzHeatLot}
                            </div>
                          )}
                        </td>
                        <td className="align-right mono num" style={{ fontWeight: 700 }}>
                          {row.qty} {row.unit}
                        </td>
                        <td>
                          <div className="money" style={{ fontWeight: 700 }}>{row.valuation}</div>
                          <div className="mono" style={{ fontSize: "var(--text-xs)", color: "var(--text-muted)" }}>
                            GL {row.glAccount}
                          </div>
                        </td>
                        <td>
                          {row.expired ? (
                            <span className="badge badge-red mono" data-testid={`batch-expired-${row.batchOrOwner}`}>
                              EXPIRED {row.expiryDate}
                            </span>
                          ) : row.expiryDate ? (
                            <span className="badge badge-green mono">VALID · {row.expiryDate}</span>
                          ) : row.qalsLot ? (
                            <span className="badge badge-orange mono">QALS {row.qalsLot}</span>
                          ) : (
                            <span className="badge badge-neutral">{row.bucketLabel}</span>
                          )}
                        </td>
                        <td>
                          {row.nettableForMrp ? (
                            <span className="badge badge-green">
                              <ShieldCheck size={11} />
                              <span>Included</span>
                            </span>
                          ) : (
                            <span className="badge badge-red">Excluded</span>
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
                <h2 className="card-title">WM Storage Bin Quants (LQUA)</h2>
                <span className="badge badge-teal mono">{lquaBins.length} bin quant(s)</span>
              </div>
              <div className="table-wrap">
                <table className="data-table">
                  <thead>
                    <tr>
                      <th>Warehouse / Bin</th>
                      <th>Material</th>
                      <th>Plant / SLoc</th>
                      <th className="align-right">Available Qty</th>
                    </tr>
                  </thead>
                  <tbody>
                    {lquaBins.slice(0, 30).map((b, idx) => (
                      <tr key={`mmbe-lqua-${idx}`}>
                        <td className="mono" style={{ fontWeight: 650 }}>
                          {String(b.lgnum ?? "")} / {String(b.lgpla ?? b.bin ?? "")}
                        </td>
                        <td className="mono">{String(b.matnr ?? b.material ?? "")}</td>
                        <td className="mono">
                          {String(b.werks ?? b.plant ?? "")} / {String(b.lgort ?? b.sloc ?? "")}
                        </td>
                        <td className="align-right mono num">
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

      {/* Drawer 1: Receive Bar Stock + MTR (`POST /ledger/remnants/receive`) */}
      <DrawerModal
        open={receiveDrawerOpen}
        onClose={() => setReceiveDrawerOpen(false)}
        title="Receive Bar Stock & Attach MTR"
        subtitle="Posts 6-dp bar stock receipt with heat traceability and optional binary MTR PDF."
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
            <label htmlFor="rcv-len">Bar Length (in · 6-dp)</label>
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
              Computed 6-dp cost: ${computedUnitCostPerIn} / in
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
            <label htmlFor="rcv-mtr-file">Upload Binary MTR PDF</label>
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

      {/* Drawer 2: Return Drop Remnant (`POST /ops/work-orders/{id}/remnant-return`) */}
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

      {/* Drawer 3: Post Stock Movement (`POST /ledger/movements`: 541 / 101-SUB / 531 / 101 / 261 / 311 / 322 / 321 / 551 / 601) */}
      <DrawerModal
        open={movementDrawerOpen}
        onClose={() => setMovementDrawerOpen(false)}
        title="Post Stock Movement"
        subtitle="Posts balanced StockLedger + GL movement including 541 Subcontract Ship, 101-SUB Receive, and 531 By-Product."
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
              disabled={submittingMovement}
            >
              <ArrowRightLeft size={13} />
              <span>{submittingMovement ? "Posting…" : "Post Stock Movement"}</span>
            </button>
          </div>
        }
      >
        <form id="post-movement-form" onSubmit={(e) => void handlePostMovement(e)} className="form-grid">
          <div className="field" style={{ gridColumn: "1 / -1" }}>
            <label htmlFor="mvt-type">SAP Movement Type</label>
            <select
              id="mvt-type"
              className="input mono"
              value={mvtType}
              onChange={(e) => setMvtType(e.target.value)}
            >
              <option value="541">541 — Subcontract Ship to Vendor (O-Stock)</option>
              <option value="101-SUB">101-SUB — Receive Finished from Subcontractor</option>
              <option value="531">531 — By-Product / Regrind Receipt</option>
              <option value="101">101 — Goods Receipt (PO / Unrestricted)</option>
              <option value="261">261 — Goods Issue to Work Order</option>
              <option value="311">311 — Storage Location Transfer</option>
              <option value="322">322 — Move to Quarantine / Quality Hold</option>
              <option value="321">321 — Release from Quarantine</option>
              <option value="551">551 — Scrap Write-Off</option>
              <option value="601">601 — Sales Delivery Goods Issue</option>
              <option value="701">701 — Cycle Count Adjustment</option>
            </select>
          </div>
          <div className="field">
            <label htmlFor="mvt-part">Part ID</label>
            <input
              id="mvt-part"
              className="input mono"
              required
              value={mvtPartId}
              onChange={(e) => setMvtPartId(e.target.value)}
              placeholder="e.g. PRT-MNT-401"
            />
          </div>
          <div className="field">
            <label htmlFor="mvt-qty">Quantity</label>
            <input
              id="mvt-qty"
              className="input mono num"
              required
              value={mvtQty}
              onChange={(e) => setMvtQty(e.target.value)}
            />
          </div>
          <div className="field">
            <label htmlFor="mvt-unit">Unit</label>
            <input
              id="mvt-unit"
              className="input mono"
              value={mvtUnit}
              onChange={(e) => setMvtUnit(e.target.value)}
            />
          </div>
          <div className="field">
            <label htmlFor="mvt-plant">Plant (optional)</label>
            <input
              id="mvt-plant"
              className="input mono"
              value={mvtPlant}
              onChange={(e) => setMvtPlant(e.target.value)}
              placeholder="Default company plant"
            />
          </div>
          <div className="field">
            <label htmlFor="mvt-sloc">Storage Location</label>
            <input
              id="mvt-sloc"
              className="input mono"
              value={mvtSloc}
              onChange={(e) => setMvtSloc(e.target.value)}
            />
          </div>
          {mvtType === "311" && (
            <div className="field">
              <label htmlFor="mvt-dest-sloc">Destination SLoc</label>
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
              <label htmlFor="mvt-vendor">Subcontractor Vendor ID</label>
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
              <label htmlFor="mvt-svc-fee">Subcontract Service Fee Total ($)</label>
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
              <label htmlFor="mvt-cost">Unit Cost ($)</label>
              <input
                id="mvt-cost"
                className="input mono num"
                value={mvtUnitCost}
                onChange={(e) => setMvtUnitCost(e.target.value)}
                placeholder="e.g. 24.50"
              />
            </div>
          )}
          <div className="field">
            <label htmlFor="mvt-order">Order ID (WO / PO / SO)</label>
            <input
              id="mvt-order"
              className="input mono"
              value={mvtOrderId}
              onChange={(e) => setMvtOrderId(e.target.value)}
            />
          </div>
          <div className="field">
            <label htmlFor="mvt-lot">Heat / Lot ID</label>
            <input
              id="mvt-lot"
              className="input mono"
              value={mvtLotId}
              onChange={(e) => setMvtLotId(e.target.value)}
            />
          </div>
          <div className="field">
            <label htmlFor="mvt-ref">Reference</label>
            <input
              id="mvt-ref"
              className="input mono"
              value={mvtReference}
              onChange={(e) => setMvtReference(e.target.value)}
              placeholder={`MVT-${mvtType}`}
            />
          </div>
          <div className="field" style={{ gridColumn: "1 / -1" }}>
            <label htmlFor="mvt-reason">Reason / Memo</label>
            <input
              id="mvt-reason"
              className="input"
              value={mvtReason}
              onChange={(e) => setMvtReason(e.target.value)}
            />
          </div>
        </form>
      </DrawerModal>
    </>
  );
}
