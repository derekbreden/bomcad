import React, { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import type { ColumnDef } from "@tanstack/react-table";
import {
  AlertTriangle,
  Ban,
  Box,
  Calculator,
  CheckCircle2,
  ChevronDown,
  ChevronRight,
  Crosshair,
  Eye,
  FileText,
  FolderSync,
  Layers,
  ListTree,
  Maximize2,
  MousePointerClick,
  RotateCw,
  Ruler,
  ShieldAlert,
  Upload,
} from "lucide-react";
import {
  BomcadViewer3D,
  isLocalDirectCadFormat,
  requiresServerCadConversion,
  supportsWebGL2,
  type BomcadViewerBounds,
  type BomcadViewerFeatureRef,
  type BomcadViewerLoadDetail,
  type BomcadViewerPickDetail,
} from "../../components/BomcadViewer3D";
import { DataTable } from "../../components/DataTable";
import { DrawerModal } from "../../components/DrawerModal";
import { bomcadApi, formatApiError } from "../../api/client";
import { useQueryErrorToast } from "../../api/useQueryErrorToast";
import { DEMO_ENGINEERING_PARTS, type EngineeringPart } from "../../data/demoWorkspace";
import {
  BKQ_AUSP_CLASSIFICATION,
  BKQ_DMS_DOCUMENTS,
  BKQ_ENGINEERING_PARTS,
  BKQ_PLANT_GOVERNANCE,
  isHanaSandboxTenant,
} from "../../data/hanaSandboxData";
import { arrayBufferToBase64, formatDualLength, formatMoney, parseDecimal } from "../../lib/format";
import { consumeNavHint, useNavHintListener } from "../../lib/navHints";
import { useAppState } from "../../state/AppStateContext";
import type { PurchaseOrderRecord, SapSourceLineage, TenantFileMeta } from "../../types/domain";
import { PdmVaultPanel } from "./PdmVaultPanel";

interface StagePart {
  id: string;
  name: string;
  revision: string | null;
  category: EngineeringPart["category"];
  material: string;
  alloyDensityGcm3: number | null;
  obbMm: [number, number, number] | null;
  billetMm: [number, number, number] | null;
  volumeCm3: number | null;
  mrrPct: number | null;
  holeCount: number | null;
  setupCount: number | null;
  cadSha256: string;
  stockOnHand: number;
  stockReserved: number;
  stockOnOrder: number;
  unitCost: string;
  fitStatus: "in_range" | "tight" | "interference" | "unverified";
  minGapMm: number | null;
  targetGapRangeMm: [number, number] | null;
  heatLot: string;
  colorHex: string;
}

function fromDemoPart(p: EngineeringPart): StagePart {
  return { ...p };
}

const SOLID_OFFSETS_MM: Array<[number, number, number]> = [
  [0, 0, 0],
  [0, 0, 36],
  [-92, 0, 6],
  [88, 12, 10],
];

const BKQ_SOLID_OFFSETS_MM: Array<[number, number, number]> = [
  [-125, -18, 4],
  [-12, -48, 56],
  [12, 62, -16],
  [145, 10, 8],
];

const LIVE_PALETTE = ["#3589AF", "#007A76", "#D17A49", "#30A46C", "#6E56CF", "#E5484D"];

interface Point3D {
  x: number;
  y: number;
  z: number;
}

interface LiveDmsDocRow {
  dokar: string;
  doknr: string;
  dokvr: string;
  dokst: string;
  label: string;
  linkedObject: string;
  linkedObjectKey: string;
  supplierReleasable: boolean;
}

interface LiveClassificationProfile {
  objectKey: string;
  classType: string;
  className: string;
  attributes: Array<{ atnam: string; value: string }>;
  zzExtensions: Record<string, string>;
}

interface LivePlantStatusRow {
  matnr: string;
  mstae: string;
  werks: string;
  mmsta: string;
  mmstd: string;
  revlv: string;
  t141Text: string;
  blocksProcurement: boolean;
  blocksProduction: boolean;
  orderAllowed: boolean;
}

interface LiveRevlvDriftFinding {
  code: string;
  objectId: string;
  plant?: string;
  message: string;
}

interface LiveQmelRow {
  qmnum: string;
  qmart: string;
  matnr: string;
  werks: string;
  description: string;
  status: string;
  priority: string;
  createdDate: string;
}

function isCadModelFilename(filename: string): boolean {
  return isLocalDirectCadFormat(filename) || requiresServerCadConversion(filename);
}

function formatVector3(vec?: [number, number, number]): string | null {
  if (!vec || vec.length < 3 || !vec.every((n) => typeof n === "number" && Number.isFinite(n))) {
    return null;
  }
  return `(${vec[0].toFixed(3)}, ${vec[1].toFixed(3)}, ${vec[2].toFixed(3)})`;
}

function formatFeatureName(feature: string | BomcadViewerFeatureRef): string {
  if (typeof feature === "string") return feature.trim();
  if (feature && typeof feature === "object") {
    return feature.label?.trim() || feature.id?.trim() || feature.key?.trim() || "";
  }
  return "";
}

function formatPickKindLabel(kind?: string): string {
  switch ((kind ?? "").toLowerCase()) {
    case "plane":
      return "Planar Face";
    case "cylinder":
      return "Cylindrical Face";
    case "curved":
      return "Curved Surface";
    case "circle":
      return "Circular Edge";
    case "arc":
      return "Arc Edge";
    case "straight":
      return "Straight Edge";
    case "curve":
      return "Curved Edge";
    case "click":
      return "Surface Point";
    default:
      return kind ? kind.replace(/_/g, " ").replace(/\b\w/g, (c) => c.toUpperCase()) : "Surface Pick";
  }
}

function boundsDimensionsMm(bounds?: BomcadViewerBounds): [number, number, number] | null {
  if (!bounds) return null;
  const dx = Math.abs(bounds.max[0] - bounds.min[0]);
  const dy = Math.abs(bounds.max[1] - bounds.min[1]);
  const dz = Math.abs(bounds.max[2] - bounds.min[2]);
  if (![dx, dy, dz].every(Number.isFinite)) return null;
  return [dx, dy, dz];
}

function projectPoint(p: Point3D, yawDeg: number, pitchDeg: number, scale: number, cx: number, cy: number) {
  const yaw = (yawDeg * Math.PI) / 180;
  const pitch = (pitchDeg * Math.PI) / 180;
  const x1 = p.x * Math.cos(yaw) - p.y * Math.sin(yaw);
  const y1 = p.x * Math.sin(yaw) + p.y * Math.cos(yaw);
  const z1 = p.z;
  const y2 = y1 * Math.cos(pitch) - z1 * Math.sin(pitch);
  const z2 = y1 * Math.sin(pitch) + z1 * Math.cos(pitch);
  return { sx: cx + x1 * scale, sy: cy - z2 * scale, depth: y2 };
}

function buildBoxFaces(
  dims: [number, number, number],
  offset: [number, number, number],
  yaw: number,
  pitch: number,
  scale: number,
  cx: number,
  cy: number,
) {
  const [w, d, h] = dims;
  const [ox, oy, oz] = offset;
  const hw = w / 2;
  const hd = d / 2;
  const hh = h / 2;
  const verts: Point3D[] = [
    { x: ox - hw, y: oy - hd, z: oz - hh },
    { x: ox + hw, y: oy - hd, z: oz - hh },
    { x: ox + hw, y: oy + hd, z: oz - hh },
    { x: ox - hw, y: oy + hd, z: oz - hh },
    { x: ox - hw, y: oy - hd, z: oz + hh },
    { x: ox + hw, y: oy - hd, z: oz + hh },
    { x: ox + hw, y: oy + hd, z: oz + hh },
    { x: ox - hw, y: oy + hd, z: oz + hh },
  ];
  const proj = verts.map((v) => projectPoint(v, yaw, pitch, scale, cx, cy));
  const faceDefs: Array<{ idx: number[]; shade: number }> = [
    { idx: [4, 5, 6, 7], shade: 1.05 }, // top
    { idx: [0, 1, 5, 4], shade: 0.88 }, // front
    { idx: [1, 2, 6, 5], shade: 0.74 }, // right
    { idx: [2, 3, 7, 6], shade: 0.82 }, // back
    { idx: [3, 0, 4, 7], shade: 0.68 }, // left
    { idx: [0, 1, 2, 3], shade: 0.55 }, // bottom
  ];

  return faceDefs
    .map((f) => {
      const pts = f.idx.map((i) => proj[i]);
      const avgDepth = pts.reduce((acc, p) => acc + p.depth, 0) / pts.length;
      return {
        points: pts.map((p) => `${p.sx.toFixed(1)},${p.sy.toFixed(1)}`).join(" "),
        depth: avgDepth,
        shade: f.shade,
      };
    })
    .sort((a, b) => a.depth - b.depth);
}

function buildOfflineBkqSapLineage(part: StagePart): SapSourceLineage | undefined {
  if (part.id === "BK-HSG-400") {
    return {
      sourceTable: "MARA / MARC / DRAW / AUSP",
      sapKey: "2010 / BK-HSG-400 · REVLV 03",
      mandt: "100",
      scalingNote: "CAD-BK-HSG-400 v03 [RL] · DRW v04 [IA] blocked",
      rawColumnCount: 218,
      zzExtensions: {
        ZZ_EXPORT_ECCN: "2B201",
        ZZ_ROHS_CERT: "ROHS3-2026-DE",
        Z_ALLOY: "316L-VAR",
        Z_ATEX_CERT: "II 2G Ex db IIC T4",
        MTR_TRACE: "MTR-HL-JP-88412 (B2026-099)",
      },
    };
  }
  if (part.id === "BK-SEAL-VITON-70") {
    return {
      sourceTable: "MARA / MARC / T141",
      sapKey: "2010 / BK-SEAL-VITON-70 · MMSTA=04 · REVLV=03",
      mandt: "100",
      scalingNote: "PLM-CROSS-PLANT-REVLV-DRIFT (2010 Rev 03 vs 1010 Rev 01)",
      zzExtensions: {
        MARC_MMSTA_2010: "04 (Blocked)",
        MARC_REVLV_2010: "03",
        MARC_REVLV_1010: "01 (DRIFT)",
      },
    };
  }
  if (part.id.startsWith("BK-")) {
    return {
      sourceTable: "MARA / MARC / MBEW",
      sapKey: `2010 / ${part.id} · REVLV ${part.revision}`,
      mandt: "100",
      zzExtensions: {
        HEAT_LOT: part.heatLot,
      },
    };
  }
  return undefined;
}

function mapCategoryFromItemKind(rawKind: unknown): EngineeringPart["category"] {
  const k = String(rawKind ?? "").toLowerCase();
  if (k === "purchased" || k === "raw_bar_stock" || k === "service" || k === "non_inventory") {
    return "Purchased";
  }
  if (k === "phantom") return "Assembly";
  return "Machined";
}

function parseLiveDmsDocs(raw: Record<string, unknown> | undefined): LiveDmsDocRow[] {
  if (!raw || !Array.isArray(raw.dms_documents)) return [];
  return (raw.dms_documents as Array<Record<string, unknown>>).map((d) => {
    const dokst = String(d.dokst ?? "").trim().toUpperCase();
    const isRel =
      typeof d.is_released === "boolean" ? d.is_released : dokst === "RL";
    const linkedType = String(d.linked_object_type ?? "MARA");
    const linkedKey = String(d.linked_object_key ?? "");
    return {
      dokar: String(d.dokar ?? "DRW"),
      doknr: String(d.doknr ?? "DOC"),
      dokvr: String(d.dokvr ?? "00"),
      dokst: dokst || "IA",
      label: String(d.description ?? d.label ?? "SAP Document Info Record"),
      linkedObject: linkedKey ? `${linkedType} / ${linkedKey}` : linkedType,
      linkedObjectKey: linkedKey,
      supplierReleasable: isRel,
    };
  });
}

function parseLiveClassifications(
  raw: Record<string, unknown> | undefined,
): LiveClassificationProfile[] {
  if (!raw || !Array.isArray(raw.classifications)) return [];
  return (raw.classifications as Array<Record<string, unknown>>).map((c) => {
    const attrs: Array<{ atnam: string; value: string }> = [];
    if (Array.isArray(c.attributes)) {
      for (const a of c.attributes as Array<Record<string, unknown>>) {
        const key = String(a.atnam ?? a.cabn ?? a.name ?? "").trim();
        const val = String(a.value ?? "").trim();
        const unit = typeof a.unit === "string" && a.unit.trim() ? ` ${a.unit.trim()}` : "";
        if (key) attrs.push({ atnam: key, value: `${val}${unit}` });
      }
    } else if (c.attributes && typeof c.attributes === "object") {
      for (const [k, v] of Object.entries(c.attributes as Record<string, unknown>)) {
        attrs.push({ atnam: k, value: String(v ?? "") });
      }
    }
    const zzExtensions: Record<string, string> = {};
    if (c.zz_extensions && typeof c.zz_extensions === "object") {
      for (const [k, v] of Object.entries(c.zz_extensions as Record<string, unknown>)) {
        if (v !== undefined && v !== null && String(v).trim().length > 0) {
          zzExtensions[k] = String(v);
        }
      }
    }
    return {
      objectKey: String(c.object_key ?? c.material ?? ""),
      classType: String(c.class_type ?? "001"),
      className: String(c.class_name ?? "Classification"),
      attributes: attrs,
      zzExtensions,
    };
  });
}

function parseLivePlantStatuses(
  raw: Record<string, unknown> | undefined,
): LivePlantStatusRow[] {
  if (!raw || !Array.isArray(raw.material_plant_statuses)) return [];
  const rulesMap = new Map<string, { desc: string; blockPo: boolean; blockWo: boolean }>();
  if (Array.isArray(raw.plant_status_rules)) {
    for (const r of raw.plant_status_rules as Array<Record<string, unknown>>) {
      const code = String(r.status_code ?? r.mmsta ?? "").trim();
      if (!code) continue;
      rulesMap.set(code, {
        desc: String(r.description ?? ""),
        blockPo: Boolean(r.block_purchasing ?? r.blocks_procurement),
        blockWo: Boolean(r.block_production ?? r.blocks_production),
      });
    }
  }
  return (raw.material_plant_statuses as Array<Record<string, unknown>>).map((s) => {
    const mmsta = String(s.mmsta ?? "").trim();
    const rule = mmsta ? rulesMap.get(mmsta) : undefined;
    const blocksPo = Boolean(s.blocks_procurement ?? rule?.blockPo);
    const blocksWo = Boolean(s.blocks_production ?? rule?.blockWo);
    const desc = String(s.status_description ?? rule?.desc ?? (mmsta ? `Status ${mmsta}` : "Active"));
    return {
      matnr: String(s.matnr ?? ""),
      mstae: String(s.mstae ?? "").trim(),
      werks: String(s.werks ?? ""),
      mmsta,
      mmstd: s.mmstd ? String(s.mmstd) : "—",
      revlv: String(s.revlv ?? "—"),
      t141Text: desc,
      blocksProcurement: blocksPo,
      blocksProduction: blocksWo,
      orderAllowed: !blocksPo && !blocksWo,
    };
  });
}

function parseLiveDriftFindings(
  raw: Record<string, unknown> | undefined,
): LiveRevlvDriftFinding[] {
  if (!raw || !Array.isArray(raw.revlv_drift_findings)) return [];
  return (raw.revlv_drift_findings as Array<Record<string, unknown>>).map((f, idx) => ({
    code: String(f.code ?? "PLM-CROSS-PLANT-REVLV-DRIFT"),
    objectId: String(f.object_id ?? f.part_id ?? `DRIFT-${idx + 1}`),
    plant: f.plant ? String(f.plant) : undefined,
    message: String(f.message ?? f.summary ?? "Cross-plant revision mismatch detected."),
  }));
}

function parseLiveQmelNotifications(
  raw: Record<string, unknown> | undefined,
): LiveQmelRow[] {
  const source = Array.isArray(raw?.qmel_notifications)
    ? (raw.qmel_notifications as Array<Record<string, unknown>>)
    : Array.isArray(raw?.quality_notifications)
      ? (raw.quality_notifications as Array<Record<string, unknown>>)
      : [];
  return source.map((q, idx) => ({
    qmnum: String(q.qmnum ?? q.notification_id ?? q.id ?? `QMEL-${idx + 1}`),
    qmart: String(q.qmart ?? q.notification_type ?? "Q1"),
    matnr: String(q.matnr ?? q.material ?? "—"),
    werks: String(q.werks ?? q.plant ?? "—"),
    description: String(q.qmtxt ?? q.description ?? q.short_text ?? "Quality notification"),
    status: String(q.status ?? q.phase ?? "Open"),
    priority: String(q.priok ?? q.priority ?? "—"),
    createdDate: String(q.erdat ?? q.created_date ?? q.qmdat ?? "—"),
  }));
}

export function PartsStageView() {
  const queryClient = useQueryClient();
  const {
    activeTenant,
    activeTenantObj,
    isLiveServerConnected,
    liveAuthenticated,
    selectedPartId: ctxSelectedPartId,
    setSelectedPartId: setCtxSelectedPartId,
    selectedCadFileId: ctxSelectedCadFileId,
    setSelectedCadFileId: setCtxSelectedCadFileId,
    hanaMeta,
    theme,
    unitDisplay,
    setUnitDisplay,
    inspected,
    inspect,
    navigate,
    pushToast,
    reportApiError,
  } = useAppState();

  const activeCompany = activeTenantObj?.companies?.[0] ?? "US01";
  const isOfflineBkq = !isLiveServerConnected && isHanaSandboxTenant(activeTenant);
  const showHanaPlm = isLiveServerConnected ? hanaMeta.active : isOfflineBkq;

  // Live Master Data items, stock positions, and uploaded tenant files (gated on liveAuthenticated)
  const itemsQuery = useQuery({
    queryKey: ["master", activeTenant, "items"],
    queryFn: () => bomcadApi.listMaster(activeTenant, "items", { include_archived: false }),
    enabled: liveAuthenticated,
    retry: false,
  });
  useQueryErrorToast("Master items query", itemsQuery.error, liveAuthenticated);

  const stockQuery = useQuery({
    queryKey: ["ledger-stock", activeTenant],
    queryFn: () => bomcadApi.getStockLedger(activeTenant),
    enabled: liveAuthenticated,
    retry: false,
  });

  const filesQuery = useQuery({
    queryKey: ["tenant-files", activeTenant],
    queryFn: () => bomcadApi.listTenantFiles(activeTenant),
    enabled: liveAuthenticated,
    retry: false,
  });

  const purchaseOrdersQuery = useQuery({
    queryKey: ["master", activeTenant, "purchase-orders"],
    queryFn: () =>
      bomcadApi.listMaster<PurchaseOrderRecord>(activeTenant, "purchase-orders", {
        include_archived: false,
      }),
    enabled: liveAuthenticated,
    retry: false,
  });

  const fitRunsQuery = useQuery({
    queryKey: ["cad-fit-runs", activeTenant],
    queryFn: () => bomcadApi.listCadFitRuns(activeTenant, { company: activeCompany }),
    enabled: liveAuthenticated,
    retry: false,
  });

  const hanaPlmQuery = useQuery({
    queryKey: ["hana-engineering-plm-parts", activeTenant],
    queryFn: () => bomcadApi.getHanaEngineeringPlm(activeTenant),
    enabled: liveAuthenticated && showHanaPlm,
    retry: false,
  });
  useQueryErrorToast("HANA PLM query", hanaPlmQuery.error, liveAuthenticated && showHanaPlm);

  // Stock summary map keyed by part_id
  const stockByPart = useMemo(() => {
    const map = new Map<string, { onHand: number; reserved: number; lotId?: string }>();
    const raw = stockQuery.data;
    if (!raw || !Array.isArray(raw.positions)) return map;
    for (const pos of raw.positions as Array<Record<string, unknown>>) {
      const partId = String(pos.part_id ?? "").trim();
      if (!partId) continue;
      const cur = map.get(partId) ?? { onHand: 0, reserved: 0 };
      cur.onHand += parseDecimal(String(pos.on_hand ?? "0"));
      cur.reserved += parseDecimal(String(pos.reserved ?? "0"));
      if (!cur.lotId && pos.lot_id) cur.lotId = String(pos.lot_id);
      map.set(partId, cur);
    }
    return map;
  }, [stockQuery.data]);

  // Real stockOnOrder hydrated from open Purchase Orders (`master/purchase-orders`)
  const onOrderByPart = useMemo(() => {
    const map = new Map<string, number>();
    const poItems = purchaseOrdersQuery.data?.items ?? [];
    for (const entry of poItems) {
      if (entry.archived) continue;
      const po = entry.data;
      if (!po) continue;
      const status = String(po.status ?? "draft").toLowerCase();
      if (status === "received" || status === "closed" || status === "cancelled") continue;
      for (const line of po.lines ?? []) {
        const partId = String(line.item_id ?? "").trim();
        if (!partId) continue;
        const ordered = parseDecimal(String(line.qty_ordered ?? "0"));
        const received = parseDecimal(String(line.qty_received ?? "0"));
        const openQty = Math.max(0, ordered - received);
        if (openQty > 0) {
          map.set(partId, (map.get(partId) ?? 0) + openQty);
        }
      }
    }
    return map;
  }, [purchaseOrdersQuery.data]);

  // Real latest fit/clash verdict per part from `/cad/fit-runs`
  const fitRunByPart = useMemo(() => {
    const map = new Map<string, { status: StagePart["fitStatus"]; minGapMm: number | null }>();
    const runs = fitRunsQuery.data?.runs ?? [];
    for (const run of runs) {
      const pid = String(run.part_id ?? "").trim();
      if (!pid || map.has(pid)) continue;
      const verdict = String(run.verdict ?? "").toLowerCase();
      const resObj = run.results && typeof run.results === "object" ? run.results : null;
      const rawMin = resObj?.min_clearance_mm ?? resObj?.least_clearance_mm;
      const minGap = typeof rawMin === "number" && Number.isFinite(rawMin) ? rawMin : null;
      const status: StagePart["fitStatus"] =
        verdict === "fail"
          ? "interference"
          : verdict === "warn"
            ? "tight"
            : verdict === "pass"
              ? "in_range"
              : "unverified";
      map.set(pid, { status, minGapMm: minGap });
    }
    return map;
  }, [fitRunsQuery.data]);

  const livePlmDms = useMemo(() => parseLiveDmsDocs(hanaPlmQuery.data), [hanaPlmQuery.data]);
  const livePlmClassifications = useMemo(
    () => parseLiveClassifications(hanaPlmQuery.data),
    [hanaPlmQuery.data],
  );
  const livePlmPlantStatuses = useMemo(
    () => parseLivePlantStatuses(hanaPlmQuery.data),
    [hanaPlmQuery.data],
  );
  const livePlmDriftFindings = useMemo(
    () => parseLiveDriftFindings(hanaPlmQuery.data),
    [hanaPlmQuery.data],
  );
  const livePlmQmel = useMemo(
    () => parseLiveQmelNotifications(hanaPlmQuery.data),
    [hanaPlmQuery.data],
  );

  // Hydrate parts list strictly from live Master Data when connected (NEVER fake CAD dimensions or Rev A!)
  const activeParts = useMemo<StagePart[]>(() => {
    if (!isLiveServerConnected) {
      return (isOfflineBkq ? BKQ_ENGINEERING_PARTS : DEMO_ENGINEERING_PARTS).map(fromDemoPart);
    }
    const items = itemsQuery.data?.items ?? [];
    const blockedSet = new Set(
      livePlmPlantStatuses.filter((s) => !s.orderAllowed).map((s) => s.matnr),
    );
    const revMap = new Map<string, string>();
    for (const s of livePlmPlantStatuses) {
      if (s.matnr && s.revlv && s.revlv !== "—") revMap.set(s.matnr, s.revlv);
    }
    return items
      .filter((it) => !it.archived)
      .map((it, idx) => {
        const d = it.data ?? {};
        const id = String(d.id ?? it.id);
        const stock = stockByPart.get(id);
        const onOrder = onOrderByPart.get(id) ?? 0;
        const fitRun = fitRunByPart.get(id);
        const rawRev = typeof d.revision === "string" ? d.revision.trim() : "";
        const rev = rawRev || revMap.get(id) || null;
        const isBlocked = blockedSet.has(id);
        return {
          id,
          name: String(d.name ?? d.sku ?? id),
          revision: rev,
          category: mapCategoryFromItemKind(d.kind),
          material: String(d.description || d.kind || "Standard Material"),
          alloyDensityGcm3: null,
          obbMm: null,
          billetMm: null,
          volumeCm3: null,
          mrrPct: null,
          holeCount: null,
          setupCount: null,
          cadSha256: String(d.cad_digest ?? ""),
          stockOnHand: stock ? Math.round(stock.onHand * 100) / 100 : 0,
          stockReserved: stock ? Math.round(stock.reserved * 100) / 100 : 0,
          stockOnOrder: Math.round(onOrder * 100) / 100,
          unitCost: String(d.standard_unit_cost_6dp ?? d.default_sell_price ?? "0.00"),
          fitStatus: isBlocked ? "interference" : (fitRun?.status ?? "unverified"),
          minGapMm: fitRun ? fitRun.minGapMm : null,
          targetGapRangeMm: null,
          heatLot: stock?.lotId ?? (typeof d.cad_file === "string" && d.cad_file ? d.cad_file : "—"),
          colorHex: LIVE_PALETTE[idx % LIVE_PALETTE.length],
        };
      });
  }, [
    fitRunByPart,
    isLiveServerConnected,
    isOfflineBkq,
    itemsQuery.data,
    livePlmPlantStatuses,
    onOrderByPart,
    stockByPart,
  ]);

  const tenantFiles = useMemo<TenantFileMeta[]>(
    () => (isLiveServerConnected ? (filesQuery.data?.files ?? []) : []),
    [filesQuery.data, isLiveServerConnected],
  );
  const cadFiles = useMemo(
    () => tenantFiles.filter((f) => isCadModelFilename(f.filename)),
    [tenantFiles],
  );

  const [selectedPartId, setSelectedPartId] = useState<string>(
    () => ctxSelectedPartId || activeParts[0]?.id || "",
  );
  const [yaw, setYaw] = useState(34);
  const [pitch, setPitch] = useState(26);
  const [xray, setXray] = useState(false);
  const [showBilletObb, setShowBilletObb] = useState(true);
  const [showStockOverlay, setShowStockOverlay] = useState(true);
  const [dragging, setDragging] = useState<{ x: number; y: number; yaw: number; pitch: number } | null>(null);
  const [syncModalOpen, setSyncModalOpen] = useState(false);
  const [syncRoot, setSyncRoot] = useState("");
  const [syncing, setSyncing] = useState(false);
  const [isDragOver, setIsDragOver] = useState(false);
  const [downloadingFileId, setDownloadingFileId] = useState<string | null>(null);

  // Real 3D WebGL viewer state: default to real 3D stage on live workspaces (never fake SVG boxes by default)
  const [viewportMode, setViewportMode] = useState<"schematic" | "webgl">(() =>
    isLiveServerConnected ? "webgl" : "schematic",
  );
  const [userChoseSchematic, setUserChoseSchematic] = useState(false);
  const [viewerPickMode, setViewerPickMode] = useState<"select" | "pick">("select");
  const [frameSignal, setFrameSignal] = useState(0);
  const [localModelBytes, setLocalModelBytes] = useState<Uint8Array | null>(null);
  const [localModelName, setLocalModelName] = useState<string>("");
  const [remoteModelFileId, setRemoteModelFileId] = useState<string | null>(null);
  const [remoteModelName, setRemoteModelName] = useState<string>("");
  const [uploadingCad, setUploadingCad] = useState(false);
  const [viewerMeta, setViewerMeta] = useState<BomcadViewerLoadDetail | null>(null);
  const [viewerError, setViewerError] = useState<string | null>(null);
  const [selectedWebglSolid, setSelectedWebglSolid] = useState<string | null>(null);

  // Plant Material Status Validator state (T9: dynamically prefilled, always editable)
  const [validatorMaterial, setValidatorMaterial] = useState<string>(
    () => (isOfflineBkq ? BKQ_PLANT_GOVERNANCE.material : ""),
  );
  const [validatorPlant, setValidatorPlant] = useState<string>(
    () => (isOfflineBkq ? "2010" : ""),
  );
  const [validatorOrderType, setValidatorOrderType] = useState<"PO" | "WO" | "SO">("PO");
  const [validatorQty, setValidatorQty] = useState<string>("10");
  const [validatorTouched, setValidatorTouched] = useState(false);
  const [orderBlockMsg, setOrderBlockMsg] = useState<string | null>(null);
  const [orderAllowedMsg, setOrderAllowedMsg] = useState<string | null>(null);
  const [validatingOrder, setValidatingOrder] = useState(false);
  const [selectedClassIdx, setSelectedClassIdx] = useState(0);
  const [whereUsedExpanded, setWhereUsedExpanded] = useState(true);
  const pdmVaultRef = useRef<HTMLDivElement | null>(null);
  const [pdmHighlighted, setPdmHighlighted] = useState(false);

  useNavHintListener(() => {
    if (consumeNavHint("bomcad.parts.focusPdm") === "1") {
      setPdmHighlighted(true);
      window.setTimeout(() => {
        const el =
          pdmVaultRef.current ??
          (document.querySelector('[data-testid="pdm-vault-card"]') as HTMLElement | null);
        el?.scrollIntoView({ behavior: "smooth", block: "start" });
      }, 60);
      window.setTimeout(() => setPdmHighlighted(false), 2600);
    }
  });

  const webglSupported = useMemo(() => supportsWebGL2(), []);

  // Reset per-tenant transient state cleanly on tenant switch
  useEffect(() => {
    setOrderBlockMsg(null);
    setOrderAllowedMsg(null);
    setValidatorTouched(false);
    setSelectedClassIdx(0);
    setLocalModelBytes(null);
    setLocalModelName("");
    setRemoteModelFileId(null);
    setRemoteModelName("");
    setViewerMeta(null);
    setViewerError(null);
    setSelectedWebglSolid(null);
    setUserChoseSchematic(false);
    setViewportMode(isLiveServerConnected ? "webgl" : "schematic");
  }, [activeTenant, isLiveServerConnected]);

  // Auto-load real uploaded 3D model when available (respecting context selectedCadFileId)
  useEffect(() => {
    if (!liveAuthenticated || cadFiles.length === 0 || localModelBytes) return;
    const preferred =
      (remoteModelFileId ? cadFiles.find((f) => f.file_id === remoteModelFileId) : undefined) ??
      (ctxSelectedCadFileId ? cadFiles.find((f) => f.file_id === ctxSelectedCadFileId) : undefined) ??
      cadFiles[0];
    if (!preferred) return;
    if (remoteModelFileId !== preferred.file_id) {
      setRemoteModelFileId(preferred.file_id);
      setRemoteModelName(preferred.filename);
      setViewerError(null);
    }
    if (ctxSelectedCadFileId !== preferred.file_id) {
      setCtxSelectedCadFileId(preferred.file_id);
    }
    if (!userChoseSchematic && viewportMode !== "webgl") {
      setViewportMode("webgl");
    }
  }, [
    cadFiles,
    ctxSelectedCadFileId,
    liveAuthenticated,
    localModelBytes,
    remoteModelFileId,
    setCtxSelectedCadFileId,
    userChoseSchematic,
    viewportMode,
  ]);

  // Keep selectedPartId synced with activeParts and AppStateContext
  useEffect(() => {
    if (activeParts.length === 0) {
      if (selectedPartId !== "") setSelectedPartId("");
      return;
    }
    if (ctxSelectedPartId && activeParts.some((p) => p.id === ctxSelectedPartId)) {
      if (selectedPartId !== ctxSelectedPartId) {
        setSelectedPartId(ctxSelectedPartId);
      }
      return;
    }
    if (!activeParts.some((p) => p.id === selectedPartId)) {
      const firstId = activeParts[0].id;
      setSelectedPartId(firstId);
      setCtxSelectedPartId(firstId);
    }
  }, [activeParts, ctxSelectedPartId, selectedPartId, setCtxSelectedPartId]);

  // Auto-prefill Plant Material Status Validator from first blocked live row (T9)
  useEffect(() => {
    if (validatorTouched) return;
    if (!isLiveServerConnected) {
      if (isOfflineBkq) {
        setValidatorMaterial(BKQ_PLANT_GOVERNANCE.material);
        setValidatorPlant("2010");
      }
      return;
    }
    const firstBlocked =
      livePlmPlantStatuses.find((s) => !s.orderAllowed) ?? livePlmPlantStatuses[0];
    if (firstBlocked) {
      setValidatorMaterial(firstBlocked.matnr);
      setValidatorPlant(firstBlocked.werks);
    } else {
      setValidatorMaterial(activeParts[0]?.id || "MAT-001");
      setValidatorPlant(hanaMeta.plants[0] || "1000");
    }
  }, [
    activeParts,
    hanaMeta.plants,
    isLiveServerConnected,
    isOfflineBkq,
    livePlmPlantStatuses,
    validatorTouched,
  ]);

  const selectedPart: StagePart | null =
    activeParts.find((p) => p.id === selectedPartId) ?? activeParts[0] ?? null;

  const whereUsedQuery = useQuery({
    queryKey: ["item-where-used", activeTenant, selectedPart?.id],
    queryFn: () => bomcadApi.getItemWhereUsed(activeTenant, selectedPart!.id, activeCompany),
    enabled: liveAuthenticated && Boolean(selectedPart?.id) && whereUsedExpanded,
    retry: false,
  });

  const inspectPart = useCallback(
    (part: StagePart) => {
      const partIdx = activeParts.findIndex((p) => p.id === part.id);
      const offsets = isOfflineBkq ? BKQ_SOLID_OFFSETS_MM : SOLID_OFFSETS_MM;
      const center = offsets[Math.max(0, partIdx) % offsets.length] ?? [0, 0, 0];
      const massKg =
        part.volumeCm3 !== null && part.alloyDensityGcm3 !== null
          ? (part.volumeCm3 * part.alloyDensityGcm3) / 1000
          : null;
      const sapLineage = isOfflineBkq ? buildOfflineBkqSapLineage(part) : undefined;
      const hanaLineageRef = showHanaPlm ? { entity: "material", id: part.id } : undefined;

      const extraSections: Array<{
        title: string;
        items: Array<{ label: string; value: string; mono?: boolean; tone?: "green" | "red" | "orange" }>;
      }> = [];

      if (isOfflineBkq) {
        if (part.id === "BK-HSG-400") {
          extraSections.push(
            {
              title: "DMS Documents (DRAW / DRAD)",
              items: [
                { label: "CAD-BK-HSG-400 v03", value: "RL · Released STEP", mono: true, tone: "green" },
                { label: "DRW-BK-HSG-400 v03", value: "RL · Released 2D PDF", mono: true, tone: "green" },
                { label: "DRW-BK-HSG-400 v04", value: "IA · Draft Blocked", mono: true, tone: "red" },
                { label: "MTR Trace", value: "MTR-HL-JP-88412 (B2026-099)", mono: true, tone: "green" },
              ],
            },
            {
              title: "Classification (CABN / AUSP)",
              items: BKQ_AUSP_CLASSIFICATION.attributes.map((a) => ({
                label: a.cabn,
                value: a.value,
                mono: true,
              })),
            },
          );
        } else if (part.id === "BK-SEAL-VITON-70") {
          extraSections.push({
            title: "Plant Status (T141) & REVLV Drift",
            items: [
              { label: "Plant 2010 Stuttgart", value: "MARC.MMSTA=04 (Blocked) · REVLV 03", mono: true, tone: "red" },
              { label: "Plant 1010 Milwaukee", value: "Unblocked · REVLV 01 (DRIFT!)", mono: true, tone: "red" },
              { label: "Plant 3010 Nagoya", value: "MMSTA=02 (Spares Only) · REVLV 02", mono: true, tone: "orange" },
              { label: "Shadow Audit Rule", value: "PLM-CROSS-PLANT-REVLV-DRIFT", mono: true, tone: "red" },
            ],
          });
        }
      } else if (isLiveServerConnected && showHanaPlm) {
        const partDocs = livePlmDms.filter((d) => d.linkedObjectKey === part.id);
        if (partDocs.length > 0) {
          extraSections.push({
            title: "Live SAP DMS Documents (DRAW / DRAD)",
            items: partDocs.map((d) => ({
              label: `${d.doknr} v${d.dokvr}`,
              value: d.supplierReleasable ? `${d.dokst} · Released` : `${d.dokst} · Blocked`,
              mono: true,
              tone: d.supplierReleasable ? "green" : "red",
            })),
          });
        }
        const partClass = livePlmClassifications.find((c) => c.objectKey === part.id);
        if (partClass && partClass.attributes.length > 0) {
          extraSections.push({
            title: `Live Classification (${partClass.className})`,
            items: partClass.attributes.map((a) => ({
              label: a.atnam,
              value: a.value,
              mono: true,
            })),
          });
        }
        const partPlants = livePlmPlantStatuses.filter((s) => s.matnr === part.id);
        if (partPlants.length > 0) {
          extraSections.push({
            title: "Live Plant Governance (MARC / T141)",
            items: partPlants.map((s) => ({
              label: `Plant ${s.werks}`,
              value: `MMSTA=${s.mmsta || "—"} · REVLV ${s.revlv} (${s.orderAllowed ? "Allowed" : "Blocked"})`,
              mono: true,
              tone: s.orderAllowed ? "green" : "red",
            })),
          });
        }
      }

      const isBlockedPart = isOfflineBkq
        ? part.id === "BK-SEAL-VITON-70"
        : livePlmPlantStatuses.some((s) => s.matnr === part.id && !s.orderAllowed);

      inspect({
        id: part.id,
        kind: `CAD ${part.category}`,
        area: "engineering",
        title: part.revision ? `${part.name} (Rev ${part.revision})` : part.name,
        status: {
          label: isBlockedPart
            ? "Plant Status Blocked"
            : part.fitStatus === "in_range"
              ? "Fit In Range"
              : part.fitStatus === "tight"
                ? "Tight Clearance"
                : part.fitStatus === "unverified"
                  ? "Unverified"
                  : "Interference",
          tone: isBlockedPart
            ? "red"
            : part.fitStatus === "in_range"
              ? "green"
              : part.fitStatus === "tight"
                ? "orange"
                : part.fitStatus === "unverified"
                  ? "neutral"
                  : "red",
        },
        deepLink: `bomcad://${activeTenant}/engineering/parts/${part.id}`,
        sapLineage,
        hanaLineageRef,
        sections: [
          ...extraSections,
          {
            title: "3D Geometry & Dual Dimensions",
            items: part.obbMm
              ? [
                  {
                    label: "Coordinates (X, Y, Z)",
                    value: `${formatDualLength(center[0], unitDisplay)}, ${formatDualLength(center[1], unitDisplay)}, ${formatDualLength(center[2], unitDisplay)}`,
                    mono: true,
                  },
                  { label: "OBB X", value: formatDualLength(part.obbMm[0], unitDisplay), mono: true },
                  { label: "OBB Y", value: formatDualLength(part.obbMm[1], unitDisplay), mono: true },
                  { label: "OBB Z", value: formatDualLength(part.obbMm[2], unitDisplay), mono: true },
                  {
                    label: "Billet Stock",
                    value: part.billetMm
                      ? `${(part.billetMm[0] / 25.4).toFixed(2)} × ${(part.billetMm[1] / 25.4).toFixed(2)} × ${(part.billetMm[2] / 25.4).toFixed(2)} in`
                      : "—",
                    mono: true,
                  },
                  {
                    label: "Volume / Mass",
                    value:
                      part.volumeCm3 !== null && massKg !== null
                        ? `${part.volumeCm3.toFixed(1)} cm³ · ${massKg.toFixed(2)} kg`
                        : "—",
                    mono: true,
                  },
                  {
                    label: "MRR / Holes",
                    value:
                      part.mrrPct !== null && part.holeCount !== null
                        ? `${part.mrrPct.toFixed(1)}% · ${part.holeCount} holes · ${part.setupCount ?? "—"} setups`
                        : "—",
                    mono: true,
                  },
                ]
              : [
                  { label: "CAD Geometry", value: "No CAD uploaded yet" },
                  { label: "OBB Dimensions", value: "—", mono: true },
                  { label: "Volume / Holes", value: "—", mono: true },
                ],
          },
          {
            title: "Inventory & Costing",
            items: [
              { label: "Revision", value: part.revision ? `Rev ${part.revision}` : "—", mono: true },
              { label: "Material Alloy", value: part.material },
              { label: "Heat / MTR Lot", value: part.heatLot, mono: true },
              { label: "On Hand / Reserved", value: `${part.stockOnHand} / ${part.stockReserved} EA`, mono: true },
              { label: "On Order (Open POs)", value: `${part.stockOnOrder} EA`, mono: true },
              { label: "Standard Cost", value: formatMoney(part.unitCost), mono: true },
              {
                label: "CAD SHA-256",
                value: part.cadSha256 ? `${part.cadSha256.slice(0, 16)}…` : "Not uploaded",
                mono: true,
              },
            ],
          },
          {
            title: "Clearance Verification",
            items:
              part.minGapMm !== null
                ? [
                    {
                      label: "Min Gap",
                      value: `${part.minGapMm.toFixed(2)} mm`,
                      mono: true,
                      tone:
                        part.minGapMm < 0
                          ? "red"
                          : part.targetGapRangeMm && part.minGapMm < part.targetGapRangeMm[0]
                            ? "orange"
                            : "green",
                    },
                    ...(part.targetGapRangeMm
                      ? [
                          {
                            label: "Target Range",
                            value: `${part.targetGapRangeMm[0].toFixed(2)} – ${part.targetGapRangeMm[1].toFixed(2)} mm`,
                            mono: true,
                          },
                        ]
                      : []),
                  ]
                : [
                    {
                      label: "Fit Check Status",
                      value: "Unverified — run a Fit Check or Clash Scan",
                    },
                  ],
          },
        ],
      });
    },
    [
      activeParts,
      activeTenant,
      inspect,
      isLiveServerConnected,
      isOfflineBkq,
      livePlmClassifications,
      livePlmDms,
      livePlmPlantStatuses,
      showHanaPlm,
      unitDisplay,
    ],
  );

  const selectPart = (part: StagePart) => {
    setSelectedPartId(part.id);
    setCtxSelectedPartId(part.id);
    inspectPart(part);
  };

  useEffect(() => {
    if (selectedPart && inspected?.id === selectedPart.id) {
      inspectPart(selectedPart);
    }
  }, [inspected?.id, inspectPart, selectedPart]);

  const handleCadSync = async () => {
    const trimmedRoot = syncRoot.trim();
    if (!trimmedRoot) {
      pushToast({
        tone: "warn",
        title: "Enter a local folder path",
        detail: "Provide the folder path containing your CAD project files to sync.",
      });
      return;
    }
    if (isLiveServerConnected && !liveAuthenticated) {
      pushToast({
        tone: "info",
        title: "Sign in required",
        detail: "Sign in to sync a local CAD folder into this workspace.",
      });
      return;
    }
    setSyncing(true);
    try {
      const report = await bomcadApi.cadSync(activeTenant, {
        project_root: trimmedRoot,
        company: activeCompany,
      });
      await Promise.all([
        queryClient.invalidateQueries({ queryKey: ["master", activeTenant, "items"] }),
        queryClient.invalidateQueries({ queryKey: ["master", activeTenant, "boms"] }),
        queryClient.invalidateQueries({ queryKey: ["ledger-stock", activeTenant] }),
      ]);
      pushToast({
        tone: "ok",
        title: "CAD folder synced",
        detail: `Items created: ${String(report.items_created ?? 0)}, updated: ${String(report.items_updated ?? 0)}.`,
      });
      setSyncModalOpen(false);
    } catch (err) {
      if (isLiveServerConnected) {
        reportApiError("CAD folder sync", err);
      } else {
        pushToast({
          tone: "warn",
          title: "Local preview mode",
          detail: "Connect to your Bomcad workspace to sync local CAD folders.",
        });
      }
    } finally {
      setSyncing(false);
    }
  };

  const handleUploadCadFile = async (file: File | null) => {
    if (!file) return;
    setViewerError(null);
    const filename = file.name;
    const isDirect = isLocalDirectCadFormat(filename);
    const needsServerConversion = requiresServerCadConversion(filename);

    const buffer = await file.arrayBuffer();

    if (isDirect) {
      const bytes = new Uint8Array(buffer);
      setLocalModelBytes(bytes);
      setLocalModelName(filename);
      setRemoteModelFileId(null);
      setRemoteModelName("");
      setUserChoseSchematic(false);
      setViewportMode("webgl");
      pushToast({
        tone: "ok",
        title: `Loaded ${filename} in 3D viewer`,
        detail: liveAuthenticated
          ? "Previewing locally while saving a verified copy to your file vault."
          : "Previewing locally in the 3D stage.",
      });
    }

    if (!isLiveServerConnected) {
      if (needsServerConversion) {
        pushToast({
          tone: "info",
          title: `${filename} requires workspace conversion`,
          detail: "Connect to your Bomcad workspace to convert STEP and 3MF models for 3D viewing.",
        });
      } else if (!isDirect) {
        pushToast({
          tone: "info",
          title: `Selected ${filename} (offline preview)`,
          detail: "Connect to your Bomcad workspace to save drawings to the file vault.",
        });
      }
      return;
    }

    if (!liveAuthenticated) {
      pushToast({
        tone: "info",
        title: "Sign in to save files",
        detail: "Sign in to upload and store CAD models or drawings in this workspace.",
      });
      return;
    }

    setUploadingCad(true);
    try {
      const b64 = arrayBufferToBase64(buffer);
      const uploaded = await bomcadApi.uploadTenantFile(activeTenant, {
        filename,
        mime_type: file.type || (filename.toLowerCase().endsWith(".pdf") ? "application/pdf" : "application/octet-stream"),
        content_base64: b64,
        linked_entity_kind: "item",
        linked_entity_id: selectedPart?.id || undefined,
      });

      await queryClient.invalidateQueries({ queryKey: ["tenant-files", activeTenant] });

      if (needsServerConversion) {
        setLocalModelBytes(null);
        setLocalModelName("");
        setRemoteModelFileId(uploaded.file_id);
        setRemoteModelName(uploaded.filename);
        setCtxSelectedCadFileId(uploaded.file_id);
        setUserChoseSchematic(false);
        setViewportMode("webgl");
        pushToast({
          tone: "ok",
          title: `Uploaded ${uploaded.filename}`,
          detail: `Verified copy saved (${uploaded.sha256.slice(0, 12)}…) — converting 3D geometry now.`,
        });
      } else if (isDirect) {
        setRemoteModelFileId(uploaded.file_id);
        setRemoteModelName(uploaded.filename);
        setCtxSelectedCadFileId(uploaded.file_id);
      } else {
        pushToast({
          tone: "ok",
          title: `Saved ${uploaded.filename} to file vault`,
          detail: `Fingerprint ${uploaded.sha256.slice(0, 16)}… (${uploaded.size_bytes.toLocaleString()} bytes).`,
        });
      }
    } catch (err) {
      reportApiError(`Upload ${filename}`, err);
    } finally {
      setUploadingCad(false);
    }
  };

  const handleLoadVaultFile = (file: TenantFileMeta) => {
    setViewerError(null);
    setLocalModelBytes(null);
    setLocalModelName("");
    setRemoteModelFileId(file.file_id);
    setRemoteModelName(file.filename);
    setCtxSelectedCadFileId(file.file_id);
    setUserChoseSchematic(false);
    setViewportMode("webgl");
    pushToast({
      tone: "info",
      title: `Opening ${file.filename}`,
      detail: "Loading 3D geometry into the interactive stage.",
    });
  };

  const handleDownloadVaultFile = async (file: TenantFileMeta) => {
    if (isLiveServerConnected && !liveAuthenticated) {
      pushToast({
        tone: "info",
        title: "Sign in required",
        detail: "Sign in to download files from this workspace.",
      });
      return;
    }
    setDownloadingFileId(file.file_id);
    try {
      const buffer = await bomcadApi.fetchBinary(bomcadApi.getTenantFileUrl(activeTenant, file.file_id));
      const blob = new Blob([buffer], { type: file.mime_type || "application/octet-stream" });
      const objectUrl = URL.createObjectURL(blob);
      const link = document.createElement("a");
      link.href = objectUrl;
      link.download = file.filename;
      document.body.appendChild(link);
      link.click();
      link.remove();
      window.setTimeout(() => URL.revokeObjectURL(objectUrl), 10_000);
    } catch (err) {
      reportApiError(`Download ${file.filename}`, err);
    } finally {
      setDownloadingFileId(null);
    }
  };

  const handleViewerLoad = useCallback(
    (detail: BomcadViewerLoadDetail) => {
      setViewerMeta(detail);
      setViewerError(null);
      const modelLabel = localModelName || remoteModelName || selectedPart?.name || "3D Model";
      const dims = boundsDimensionsMm(detail.bounds);
      const items: Array<{ label: string; value: string; mono?: boolean }> = [
        { label: "Model File", value: modelLabel, mono: true },
        ...(detail.solids
          ? [{ label: "Solids", value: `${detail.solids.length} (${detail.solids.slice(0, 4).join(", ")}${detail.solids.length > 4 ? "…" : ""})` }]
          : []),
        ...(detail.triangles !== undefined
          ? [{ label: "Triangles", value: detail.triangles.toLocaleString(), mono: true }]
          : []),
        ...(dims
          ? [
              { label: "Size X", value: formatDualLength(dims[0], unitDisplay), mono: true },
              { label: "Size Y", value: formatDualLength(dims[1], unitDisplay), mono: true },
              { label: "Size Z", value: formatDualLength(dims[2], unitDisplay), mono: true },
            ]
          : []),
        ...(detail.digest
          ? [{ label: "Model SHA-256", value: `${detail.digest.slice(0, 16)}…`, mono: true }]
          : []),
      ];
      inspect({
        id: remoteModelFileId || modelLabel,
        kind: "3D CAD Model",
        area: "engineering",
        title: modelLabel,
        status: { label: "3D Geometry Loaded", tone: "green" },
        deepLink: `bomcad://${activeTenant}/engineering/parts/${encodeURIComponent(remoteModelFileId || modelLabel)}`,
        sections: [{ title: "Measured Model Bounds", items }],
      });
    },
    [activeTenant, inspect, localModelName, remoteModelFileId, remoteModelName, selectedPart?.name, unitDisplay],
  );

  const handleViewerPick = useCallback(
    (detail: BomcadViewerPickDetail) => {
      const solidName = detail.solid || selectedPart?.id || remoteModelName || localModelName || "3D Solid";
      const pt = detail.point;
      const pick = detail.pick;
      const pickKindLabel = formatPickKindLabel(pick?.kind);

      let faceLabel: string | null = null;
      if (Array.isArray(detail.face)) {
        const validFaces = detail.face.filter((f) => typeof f === "number" && Number.isFinite(f) && f >= 0);
        if (validFaces.length === 2) {
          faceLabel = `Edge (Faces #${validFaces[0]}, #${validFaces[1]})`;
        } else if (validFaces.length === 1) {
          faceLabel = `Edge (Face #${validFaces[0]})`;
        }
      } else if (typeof detail.face === "number" && Number.isFinite(detail.face) && detail.face >= 0) {
        faceLabel = `Face #${detail.face}`;
      }

      const entityTitle = faceLabel ? `${pickKindLabel} · ${faceLabel}` : pickKindLabel;

      const diameterMm =
        typeof pick?.d === "number" && Number.isFinite(pick.d)
          ? pick.d
          : typeof pick?.diameter === "number" && Number.isFinite(pick.diameter)
            ? pick.diameter
            : typeof pick?.r === "number" && Number.isFinite(pick.r)
              ? pick.r * 2
              : typeof pick?.radius === "number" && Number.isFinite(pick.radius)
                ? pick.radius * 2
                : null;
      const radiusMm =
        typeof pick?.r === "number" && Number.isFinite(pick.r)
          ? pick.r
          : typeof pick?.radius === "number" && Number.isFinite(pick.radius)
            ? pick.radius
            : diameterMm !== null
              ? diameterMm / 2
              : null;
      const lengthMm =
        typeof pick?.length === "number" && Number.isFinite(pick.length)
          ? pick.length
          : typeof pick?.circumference === "number" && Number.isFinite(pick.circumference)
            ? pick.circumference
            : null;
      const areaMm2 = typeof pick?.area === "number" && Number.isFinite(pick.area) ? pick.area : null;
      const normalStr = formatVector3(pick?.n);
      const axisDirStr =
        pick?.kind === "cylinder"
          ? formatVector3(pick?.dir)
          : formatVector3(pick?.axis) ?? formatVector3(pick?.dir);
      const centerPt = pick?.center ?? (pick?.kind === "cylinder" ? pick?.axis : pick?.thru);

      const featureLabels = Array.isArray(detail.features)
        ? detail.features.map(formatFeatureName).filter((label) => label.length > 0)
        : [];

      const items: Array<{ label: string; value: string; mono?: boolean }> = [
        { label: "Solid", value: String(solidName), mono: true },
        { label: "Geometry", value: pickKindLabel },
        ...(faceLabel ? [{ label: "Entity", value: faceLabel, mono: true }] : []),
        ...(diameterMm !== null
          ? [{ label: "Diameter", value: formatDualLength(diameterMm, unitDisplay), mono: true }]
          : []),
        ...(radiusMm !== null
          ? [{ label: "Radius", value: formatDualLength(radiusMm, unitDisplay), mono: true }]
          : []),
        ...(lengthMm !== null
          ? [
              {
                label: pick?.circumference !== undefined ? "Circumference" : "Length",
                value: formatDualLength(lengthMm, unitDisplay),
                mono: true,
              },
            ]
          : []),
        ...(areaMm2 !== null
          ? [{ label: "Surface Area", value: `${areaMm2.toFixed(2)} mm²`, mono: true }]
          : []),
        ...(normalStr ? [{ label: "Surface Normal", value: normalStr, mono: true }] : []),
        ...(axisDirStr ? [{ label: "Axis / Direction", value: axisDirStr, mono: true }] : []),
        ...(centerPt && centerPt.length === 3
          ? [
              {
                label: pick?.center ? "Center (X, Y, Z)" : "Axis Point (X, Y, Z)",
                value: `${formatDualLength(centerPt[0], unitDisplay)}, ${formatDualLength(centerPt[1], unitDisplay)}, ${formatDualLength(centerPt[2], unitDisplay)}`,
                mono: true,
              },
            ]
          : []),
        ...(pt
          ? [
              {
                label: "Hit Point (X, Y, Z)",
                value: `${formatDualLength(pt[0], unitDisplay)}, ${formatDualLength(pt[1], unitDisplay)}, ${formatDualLength(pt[2], unitDisplay)}`,
                mono: true,
              },
            ]
          : []),
        ...(featureLabels.length > 0
          ? [{ label: "CAD Features", value: featureLabels.join(", "), mono: true }]
          : []),
        ...(detail.digest
          ? [{ label: "Model SHA-256", value: `${detail.digest.slice(0, 16)}…`, mono: true }]
          : []),
      ];

      const modelDims = boundsDimensionsMm(viewerMeta?.bounds);
      const sections: Array<{
        title: string;
        items: Array<{ label: string; value: string; mono?: boolean }>;
      }> = [{ title: "Measured 3D Pick", items }];
      if (modelDims) {
        sections.push({
          title: "Model Bounding Box",
          items: [
            { label: "Size X", value: formatDualLength(modelDims[0], unitDisplay), mono: true },
            { label: "Size Y", value: formatDualLength(modelDims[1], unitDisplay), mono: true },
            { label: "Size Z", value: formatDualLength(modelDims[2], unitDisplay), mono: true },
          ],
        });
      }

      inspect({
        id: String(solidName),
        kind: "3D Face / Edge Inspection",
        area: "engineering",
        title: `${solidName} · ${entityTitle}`,
        status: { label: pickKindLabel, tone: "teal" },
        deepLink: `bomcad://${activeTenant}/engineering/parts/${encodeURIComponent(String(solidName))}`,
        hanaLineageRef: showHanaPlm ? { entity: "material", id: String(solidName) } : undefined,
        sections,
      });
    },
    [
      activeTenant,
      inspect,
      localModelName,
      remoteModelName,
      selectedPart?.id,
      showHanaPlm,
      unitDisplay,
      viewerMeta?.bounds,
    ],
  );

  const handleValidatePlantOrder = async () => {
    const mat = validatorMaterial.trim() || (isOfflineBkq ? BKQ_PLANT_GOVERNANCE.material : "MAT-001");
    const plt = validatorPlant.trim() || (isOfflineBkq ? "2010" : hanaMeta.plants[0] || "1000");
    if (isLiveServerConnected && !liveAuthenticated) {
      pushToast({
        tone: "info",
        title: "Sign in required",
        detail: "Sign in to validate plant material status against live rules.",
      });
      return;
    }
    setValidatingOrder(true);
    setOrderBlockMsg(null);
    setOrderAllowedMsg(null);
    try {
      if (isLiveServerConnected) {
        const res = await bomcadApi.validateHanaPlantOrder(activeTenant, {
          material: mat,
          plant: plt,
          order_type: validatorOrderType as "PO" | "WO",
          qty: validatorQty || "10",
        });
        const warnings = Array.isArray(res.warnings) ? (res.warnings as string[]) : [];
        const msg =
          warnings.length > 0
            ? `Order allowed for ${mat} in Plant ${plt} with warnings: ${warnings.join("; ")}`
            : `Order allowed for ${mat} in Plant ${plt} (${validatorOrderType} qty ${validatorQty || "10"}).`;
        setOrderAllowedMsg(msg);
        pushToast({
          tone: "ok",
          title: `Plant ${plt} Validation Passed`,
          detail: msg,
        });
      } else {
        const msg = `Blocked by MARC.MMSTA = 04 (T141: Blocked for Procurement & Production, effective 2026-05-01) for ${mat} in Plant ${plt}.`;
        setOrderBlockMsg(msg);
        pushToast({
          tone: "error",
          title: "Order Creation Blocked (MARC.MMSTA=04)",
          detail: msg,
        });
      }
    } catch (err) {
      const formatted = formatApiError(err);
      const msg = formatted.message;
      setOrderBlockMsg(msg);
      reportApiError(`Validate Plant ${plt} Order (${mat})`, err);
    } finally {
      setValidatingOrder(false);
    }
  };

  const stageSolids = useMemo(() => {
    const boxScale = isOfflineBkq ? 0.36 : 0.62;
    const offsets = isOfflineBkq ? BKQ_SOLID_OFFSETS_MM : SOLID_OFFSETS_MM;
    return activeParts.slice(0, 8).map((part, idx) => {
      const dims = part.obbMm ?? [90, 60, 32];
      const billet = part.billetMm ?? [100, 70, 40];
      return {
        part,
        faces: buildBoxFaces(
          [dims[0] * boxScale, dims[1] * boxScale, dims[2] * boxScale],
          offsets[idx % offsets.length],
          yaw,
          pitch,
          1.18,
          330,
          195,
        ),
        billetFaces: buildBoxFaces(
          [billet[0] * boxScale, billet[1] * boxScale, billet[2] * boxScale],
          offsets[idx % offsets.length],
          yaw,
          pitch,
          1.18,
          330,
          195,
        ),
        labelPos: projectPoint(
          {
            x: offsets[idx % offsets.length][0],
            y: offsets[idx % offsets.length][1],
            z: offsets[idx % offsets.length][2] + dims[2] * (isOfflineBkq ? 0.28 : 0.42),
          },
          yaw,
          pitch,
          1.18,
          330,
          195,
        ),
      };
    });
  }, [activeParts, isOfflineBkq, yaw, pitch]);

  const columns = useMemo<ColumnDef<StagePart, unknown>[]>(
    () => [
      {
        accessorKey: "id",
        header: "Part ID",
        cell: ({ row }) => (
          <span className="mono" style={{ fontWeight: 650 }}>
            {row.original.id}
          </span>
        ),
      },
      {
        accessorKey: "name",
        header: "Name & Rev",
        cell: ({ row }) => (
          <span>
            {row.original.name}{" "}
            <span className="badge badge-neutral mono">
              {row.original.revision ? `Rev ${row.original.revision}` : "—"}
            </span>
          </span>
        ),
      },
      { accessorKey: "material", header: "Material" },
      {
        id: "obb",
        header: `OBB (${unitDisplay})`,
        cell: ({ row }) =>
          row.original.obbMm ? (
            <span className="mono num" style={{ fontSize: "var(--text-xs)" }}>
              {formatDualLength(row.original.obbMm[0], unitDisplay)}
            </span>
          ) : (
            <span className="badge badge-neutral" style={{ fontSize: "var(--text-xs)" }}>
              No CAD
            </span>
          ),
      },
      {
        accessorKey: "stockOnHand",
        header: "On Hand / Rsv / PO",
        meta: { align: "right" },
        cell: ({ row }) => (
          <span className="mono num">
            {row.original.stockOnHand} / {row.original.stockReserved} / {row.original.stockOnOrder}
          </span>
        ),
      },
      {
        accessorKey: "unitCost",
        header: "Std Cost",
        meta: { align: "right" },
        cell: ({ row }) => <span className="money">{formatMoney(row.original.unitCost)}</span>,
      },
      {
        accessorKey: "fitStatus",
        header: "Status",
        cell: ({ row }) => {
          const st = row.original.fitStatus;
          const isBkqSeal = isOfflineBkq && row.original.id === "BK-SEAL-VITON-70";
          const isLiveBlocked =
            isLiveServerConnected &&
            livePlmPlantStatuses.some((s) => s.matnr === row.original.id && !s.orderAllowed);
          return (
            <span
              className={`badge ${
                isBkqSeal || isLiveBlocked
                  ? "badge-red"
                  : st === "in_range"
                    ? "badge-green"
                    : st === "tight"
                      ? "badge-orange"
                      : st === "unverified"
                        ? "badge-neutral"
                        : "badge-red"
              }`}
            >
              {isBkqSeal
                ? "MMSTA 04 Blocked"
                : isLiveBlocked
                  ? "Plant Blocked"
                  : st === "in_range"
                    ? "In Range"
                    : st === "tight"
                      ? "Tight"
                      : st === "unverified"
                        ? "Unverified"
                        : "Interference"}
            </span>
          );
        },
      },
    ],
    [isLiveServerConnected, isOfflineBkq, livePlmPlantStatuses, unitDisplay],
  );

  // HANA PLM derived display datasets (live API vs offline BKQ preview — ZERO BKQ leak in live mode!)
  const displayedDmsDocs: LiveDmsDocRow[] = isLiveServerConnected
    ? livePlmDms
    : BKQ_DMS_DOCUMENTS.map((d) => ({
        dokar: d.dokar,
        doknr: d.doknr,
        dokvr: d.dokvr,
        dokst: d.dokst,
        label: d.label,
        linkedObject: d.linkedObject,
        linkedObjectKey: d.linkedObject.split("/").pop()?.trim() ?? "",
        supplierReleasable: d.supplierReleasable,
      }));

  const displayedClassifications: LiveClassificationProfile[] = isLiveServerConnected
    ? livePlmClassifications
    : [
        {
          objectKey: BKQ_AUSP_CLASSIFICATION.material,
          classType: "001",
          className: BKQ_AUSP_CLASSIFICATION.className,
          attributes: BKQ_AUSP_CLASSIFICATION.attributes.map((a) => ({
            atnam: a.cabn,
            value: a.value,
          })),
          zzExtensions: {},
        },
      ];

  const activeClassification =
    displayedClassifications[selectedClassIdx] ?? displayedClassifications[0] ?? null;

  const displayedPlantStatuses: LivePlantStatusRow[] = isLiveServerConnected
    ? livePlmPlantStatuses
    : BKQ_PLANT_GOVERNANCE.plants.map((pl) => ({
        matnr: BKQ_PLANT_GOVERNANCE.material,
        mstae: "",
        werks: `${pl.werks} · ${pl.city}`,
        mmsta: pl.mmsta,
        mmstd: pl.mmstd,
        revlv: pl.revlv,
        t141Text: pl.t141Text,
        blocksProcurement: !pl.orderAllowed,
        blocksProduction: !pl.orderAllowed,
        orderAllowed: pl.orderAllowed,
      }));

  const displayedDriftFindings: LiveRevlvDriftFinding[] = isLiveServerConnected
    ? livePlmDriftFindings
    : [
        {
          code: BKQ_PLANT_GOVERNANCE.driftAlertCode,
          objectId: BKQ_PLANT_GOVERNANCE.material,
          message: BKQ_PLANT_GOVERNANCE.driftSummary,
        },
      ];

  const hasLoaded3dModel = Boolean(localModelBytes || remoteModelFileId);
  const active3dLabel = localModelName || remoteModelName || selectedPart?.name || "3D Model";

  const schematicSvgStage = (
    <div
      className="studio-stage"
      onMouseDown={(e) => setDragging({ x: e.clientX, y: e.clientY, yaw, pitch })}
      onMouseMove={(e) => {
        if (!dragging) return;
        const dx = e.clientX - dragging.x;
        const dy = e.clientY - dragging.y;
        setYaw(dragging.yaw + dx * 0.45);
        setPitch(Math.max(-65, Math.min(75, dragging.pitch + dy * 0.35)));
      }}
      onMouseUp={() => setDragging(null)}
      onMouseLeave={() => setDragging(null)}
      style={{ cursor: dragging ? "grabbing" : "grab", userSelect: "none" }}
    >
      <div className="stage-hud">
        <div style={{ display: "flex", gap: 6, flexWrap: "wrap" }}>
          <span className="stage-pill">
            <Box size={12} style={{ color: "var(--accent)" }} />
            <strong className="mono">{selectedPart ? selectedPart.id : "Empty Stage"}</strong>
            <span>· {selectedPart ? selectedPart.name : "Upload a 3D model or create items"}</span>
          </span>
          {selectedPart && (
            <span className="stage-pill mono num">
              {selectedPart.obbMm
                ? `OBB ${formatDualLength(selectedPart.obbMm[0], unitDisplay)} × ${formatDualLength(selectedPart.obbMm[1], unitDisplay)}`
                : "No CAD geometry"}
            </span>
          )}
        </div>

        <div style={{ display: "flex", gap: 5, flexWrap: "wrap" }}>
          {(hasLoaded3dModel || isLiveServerConnected) && (
            <button
              type="button"
              className="btn btn-primary"
              onClick={() => {
                setUserChoseSchematic(false);
                setViewportMode("webgl");
              }}
            >
              <Box size={12} />
              <span>3D Stage</span>
            </button>
          )}
          <button
            type="button"
            className={`btn ${xray ? "btn-primary" : ""}`}
            onClick={() => setXray((v) => !v)}
          >
            <Eye size={12} />
            <span>X-Ray</span>
          </button>
          <button
            type="button"
            className={`btn ${showBilletObb ? "btn-primary" : ""}`}
            onClick={() => setShowBilletObb((v) => !v)}
          >
            <Layers size={12} />
            <span>Billet OBB</span>
          </button>
          <button
            type="button"
            className={`btn ${showStockOverlay ? "btn-primary" : ""}`}
            onClick={() => setShowStockOverlay((v) => !v)}
          >
            <span>Stock Overlay</span>
          </button>
          <button
            type="button"
            className="btn"
            onClick={() => {
              setYaw(34);
              setPitch(26);
            }}
            title="Reset ISO camera"
          >
            <RotateCw size={12} />
          </button>
        </div>
      </div>

      <svg
        viewBox="0 0 660 360"
        style={{ width: "100%", height: 360, display: "block" }}
        aria-label="Interactive 3D solid viewport"
      >
        {/* Studio Ground Grid */}
        <g stroke="var(--border-strong)" strokeOpacity="0.35" strokeWidth="1">
          {[-140, -70, 0, 70, 140].map((g) => {
            const a = projectPoint({ x: g, y: -140, z: -28 }, yaw, pitch, 1.18, 330, 195);
            const b = projectPoint({ x: g, y: 140, z: -28 }, yaw, pitch, 1.18, 330, 195);
            const c = projectPoint({ x: -140, y: g, z: -28 }, yaw, pitch, 1.18, 330, 195);
            const d = projectPoint({ x: 140, y: g, z: -28 }, yaw, pitch, 1.18, 330, 195);
            return (
              <React.Fragment key={g}>
                <line x1={a.sx} y1={a.sy} x2={b.sx} y2={b.sy} />
                <line x1={c.sx} y1={c.sy} x2={d.sx} y2={d.sy} />
              </React.Fragment>
            );
          })}
        </g>

        {/* Solids + Billet Envelopes */}
        {stageSolids.map(({ part, faces, billetFaces, labelPos }) => {
          const isSelected = selectedPart?.id === part.id;
          return (
            <g
              key={part.id}
              role="button"
              aria-label={`Select solid ${part.id} ${part.name}`}
              data-testid={`stage-solid-${part.id}`}
              onClick={(e) => {
                e.stopPropagation();
                selectPart(part);
              }}
              style={{ cursor: "pointer" }}
            >
              {showBilletObb &&
                isSelected &&
                billetFaces.map((f, idx) => (
                  <polygon
                    key={`billet-${idx}`}
                    points={f.points}
                    fill="none"
                    stroke="#007A76"
                    strokeDasharray="4 3"
                    strokeWidth="1.2"
                    strokeOpacity="0.7"
                  />
                ))}
              {faces.map((f, idx) => (
                <polygon
                  key={idx}
                  points={f.points}
                  fill={part.colorHex}
                  fillOpacity={xray ? 0.24 : 0.72 + f.shade * 0.2}
                  stroke={isSelected ? "#FFB224" : "var(--text-primary)"}
                  strokeWidth={isSelected ? 2.2 : 1}
                  strokeOpacity={isSelected ? 1 : 0.45}
                />
              ))}
              {showStockOverlay && (
                <g transform={`translate(${labelPos.sx.toFixed(1)}, ${labelPos.sy.toFixed(1)})`}>
                  <rect
                    x="-62"
                    y="-24"
                    width="124"
                    height="20"
                    rx="5"
                    fill="var(--bg-card)"
                    stroke={isSelected ? "#FFB224" : "var(--border-strong)"}
                    strokeWidth={isSelected ? 1.5 : 1}
                  />
                  <text
                    x="0"
                    y="-11"
                    textAnchor="middle"
                    fontSize="9.5"
                    fontFamily="var(--font-mono)"
                    fill="var(--text-primary)"
                  >
                    {part.id} · {part.stockOnHand} EA
                  </text>
                </g>
              )}
            </g>
          );
        })}
      </svg>

      <div
        style={{
          position: "absolute",
          bottom: 10,
          left: 12,
          right: 12,
          display: "flex",
          justifyContent: "space-between",
          fontSize: "var(--text-xs)",
          color: "var(--text-muted)",
          pointerEvents: "none",
        }}
      >
        <span>
          {stageSolids.length > 0
            ? "Drag stage to orbit · Click any solid to load into Properties Inspector"
            : "Upload a .mesh, .glb, .stl, .step, or .3mf file to inspect live 3D geometry"}
        </span>
        <span className="mono">
          Yaw {Math.round(yaw)}° · Pitch {Math.round(pitch)}°
        </span>
      </div>
    </div>
  );

  const loadedModelDims = useMemo(() => boundsDimensionsMm(viewerMeta?.bounds), [viewerMeta?.bounds]);

  const handleHandoff = (dest: "eng.cnc" | "eng.fit" | "eng.materials") => {
    if (selectedPart?.id) setCtxSelectedPartId(selectedPart.id);
    if (remoteModelFileId) setCtxSelectedCadFileId(remoteModelFileId);
    navigate(dest);
  };

  return (
    <>
      <div className="view-header">
        <div>
          <h1 className="view-title">Parts & 3D Studio Stage</h1>
          <p className="view-subtitle">
            Inspect interactive 3D CAD assemblies (.mesh, .glb, .stl, .step, .3mf), measure faces and edges, and check live inventory coverage.
          </p>
        </div>
        <div className="view-actions" style={{ flexWrap: "wrap" }}>
          <div className="segmented" role="group" aria-label="Engineering units">
            {(["dual", "in", "mm"] as const).map((u) => (
              <button
                key={u}
                type="button"
                className={unitDisplay === u ? "active" : ""}
                onClick={() => setUnitDisplay(u)}
              >
                <Ruler size={11} />
                <span>{u === "dual" ? "in + mm" : u}</span>
              </button>
            ))}
          </div>
          <label className="btn btn-primary" style={{ cursor: uploadingCad ? "wait" : "pointer" }}>
            <Upload size={13} />
            <span>{uploadingCad ? "Uploading…" : "Upload CAD"}</span>
            <input
              type="file"
              data-testid="cad-file-upload-input"
              accept=".mesh,.glb,.stl,.step,.stp,.3mf,.pdf"
              hidden
              disabled={uploadingCad}
              onChange={(e) => {
                const f = e.target.files?.[0] ?? null;
                void handleUploadCadFile(f);
                e.currentTarget.value = "";
              }}
            />
          </label>
          <button
            type="button"
            className="btn"
            data-testid="open-sync-folder-modal-btn"
            onClick={() => setSyncModalOpen(true)}
          >
            <FolderSync size={13} />
            <span>Sync Folder</span>
          </button>
          <button
            type="button"
            className="btn"
            onClick={() => handleHandoff("eng.cnc")}
            title="Estimate CNC machining or 3D printing cost for the active part & CAD file"
          >
            <Calculator size={13} />
            <span>Cost in CNC / 3D Print</span>
          </button>
          <button
            type="button"
            className="btn"
            onClick={() => handleHandoff("eng.fit")}
            title="Run assembly clearance and interference checks"
          >
            <Ruler size={13} />
            <span>Check Fit</span>
          </button>
          <button
            type="button"
            className="btn"
            onClick={() => handleHandoff("eng.materials")}
            title="Inspect assembly BOM and stock shortages"
          >
            <ListTree size={13} />
            <span>View BOM</span>
          </button>
        </div>
      </div>

      {/* Real 3D Stage (Loaded Model OR Clean Drag-and-Drop Empty Stage) OR Optional Schematic View */}
      {viewportMode === "webgl" && hasLoaded3dModel ? (
        <div className="card" data-testid="webgl-3d-stage-card">
          <div className="card-header">
            <div style={{ display: "flex", alignItems: "center", gap: 8, flexWrap: "wrap" }}>
              <span className="stage-pill">
                <Box size={12} style={{ color: "var(--accent)" }} />
                <strong className="mono">{active3dLabel}</strong>
                {viewerMeta?.solids && (
                  <span>· {viewerMeta.solids.length} {viewerMeta.solids.length === 1 ? "solid" : "solids"}</span>
                )}
                {viewerMeta?.triangles && (
                  <span className="mono">· {viewerMeta.triangles.toLocaleString()} tris</span>
                )}
                {loadedModelDims && (
                  <span className="mono num">
                    · {formatDualLength(loadedModelDims[0], unitDisplay)} × {formatDualLength(loadedModelDims[1], unitDisplay)} × {formatDualLength(loadedModelDims[2], unitDisplay)}
                  </span>
                )}
              </span>
              {!webglSupported && (
                <span className="badge badge-amber">Software Viewport Fallback</span>
              )}
            </div>
            <div style={{ display: "flex", gap: 6, flexWrap: "wrap" }}>
              <div className="segmented" role="group" aria-label="3D interaction mode">
                <button
                  type="button"
                  className={viewerPickMode === "select" ? "active" : ""}
                  onClick={() => setViewerPickMode("select")}
                >
                  <MousePointerClick size={12} />
                  <span>Select</span>
                </button>
                <button
                  type="button"
                  className={viewerPickMode === "pick" ? "active" : ""}
                  onClick={() => setViewerPickMode("pick")}
                >
                  <Crosshair size={12} />
                  <span>Pick Face / Edge</span>
                </button>
              </div>
              <button
                type="button"
                className={`btn ${xray ? "btn-primary" : ""}`}
                onClick={() => setXray((v) => !v)}
              >
                <Eye size={12} />
                <span>X-Ray</span>
              </button>
              <button
                type="button"
                className="btn"
                onClick={() => setFrameSignal((n) => n + 1)}
                title="Frame entire assembly (F)"
              >
                <Maximize2 size={12} />
                <span>Frame</span>
              </button>
              <button
                type="button"
                className="btn"
                onClick={() => {
                  setUserChoseSchematic(true);
                  setViewportMode("schematic");
                }}
              >
                <span>Schematic View</span>
              </button>
            </div>
          </div>

          {viewerError && (
            <div className="banner banner-error" style={{ margin: "10px 12px 0" }}>
              <AlertTriangle size={14} style={{ color: "var(--status-red)", flexShrink: 0 }} />
              <span>{viewerError}</span>
            </div>
          )}

          <div style={{ padding: 0 }}>
            <BomcadViewer3D
              src={
                !localModelBytes && remoteModelFileId
                  ? bomcadApi.getCadModelUrl(activeTenant, remoteModelFileId)
                  : undefined
              }
              bytes={localModelBytes}
              fileName={localModelName || remoteModelName || undefined}
              mode={viewerPickMode}
              theme={theme}
              selectedSolid={selectedWebglSolid}
              xray={xray}
              hideBuiltinToolbar
              frameSignal={frameSignal}
              height={390}
              fallback={schematicSvgStage}
              onLoad={handleViewerLoad}
              onSelectSolid={(detail) => {
                setSelectedWebglSolid(detail.solid);
                if (detail.solid) {
                  const matched = activeParts.find(
                    (p) => p.id === detail.solid || p.name === detail.solid,
                  );
                  const solidDims = boundsDimensionsMm(detail.bounds);
                  if (matched && !solidDims) {
                    selectPart(matched);
                  } else {
                    if (matched) {
                      setSelectedPartId(matched.id);
                      setCtxSelectedPartId(matched.id);
                    }
                    inspect({
                      id: matched ? matched.id : detail.solid,
                      kind: "3D CAD Solid",
                      area: "engineering",
                      title: matched
                        ? matched.revision
                          ? `${matched.name} (Rev ${matched.revision})`
                          : matched.name
                        : detail.solid,
                      status: { label: "Selected in 3D", tone: "teal" },
                      deepLink: `bomcad://${activeTenant}/engineering/parts/${encodeURIComponent(matched ? matched.id : detail.solid)}`,
                      hanaLineageRef: showHanaPlm
                        ? { entity: "material", id: matched ? matched.id : detail.solid }
                        : undefined,
                      sections: [
                        {
                          title: "Solid Geometry",
                          items: [
                            { label: "Solid Name", value: detail.solid, mono: true },
                            ...(detail.triangles !== undefined
                              ? [{ label: "Triangles", value: detail.triangles.toLocaleString(), mono: true }]
                              : []),
                            ...(solidDims
                              ? [
                                  { label: "Size X", value: formatDualLength(solidDims[0], unitDisplay), mono: true },
                                  { label: "Size Y", value: formatDualLength(solidDims[1], unitDisplay), mono: true },
                                  { label: "Size Z", value: formatDualLength(solidDims[2], unitDisplay), mono: true },
                                ]
                              : []),
                          ],
                        },
                        ...(matched
                          ? [
                              {
                                title: "Inventory & Costing",
                                items: [
                                  { label: "Material", value: matched.material },
                                  { label: "On Hand / Reserved", value: `${matched.stockOnHand} / ${matched.stockReserved} EA`, mono: true },
                                  { label: "Standard Cost", value: formatMoney(matched.unitCost), mono: true },
                                ],
                              },
                            ]
                          : []),
                      ],
                    });
                  }
                }
              }}
              onPickFaceEdge={handleViewerPick}
              onError={(message) => {
                setViewerError(message);
              }}
            />
          </div>
        </div>
      ) : viewportMode === "webgl" && !hasLoaded3dModel ? (
        <div
          className="card"
          data-testid="cad-stage-empty-dropzone"
          onDragOver={(e) => {
            e.preventDefault();
            if (!isDragOver) setIsDragOver(true);
          }}
          onDragLeave={(e) => {
            if (e.currentTarget === e.target) setIsDragOver(false);
          }}
          onDrop={(e) => {
            e.preventDefault();
            setIsDragOver(false);
            const dropped = e.dataTransfer.files?.[0] ?? null;
            void handleUploadCadFile(dropped);
          }}
          style={{
            borderColor: isDragOver ? "var(--accent)" : undefined,
            boxShadow: isDragOver ? "0 0 0 2px color-mix(in srgb, var(--accent) 28%, transparent)" : undefined,
          }}
        >
          <div className="card-header">
            <h2 className="card-title">
              <Box size={14} />
              <span>Interactive 3D CAD Stage</span>
            </h2>
            <button
              type="button"
              className="btn"
              onClick={() => {
                setUserChoseSchematic(true);
                setViewportMode("schematic");
              }}
            >
              <span>Schematic View</span>
            </button>
          </div>
          <div
            className="card-body"
            style={{
              minHeight: 280,
              display: "flex",
              flexDirection: "column",
              alignItems: "center",
              justifyContent: "center",
              gap: 12,
              textAlign: "center",
              padding: "36px 24px",
              background: isDragOver
                ? "color-mix(in srgb, var(--accent) 6%, var(--bg-panel))"
                : "var(--bg-panel)",
              borderRadius: "0 0 var(--radius-md) var(--radius-md)",
            }}
          >
            <div
              style={{
                width: 48,
                height: 48,
                borderRadius: "50%",
                display: "flex",
                alignItems: "center",
                justifyContent: "center",
                background: "color-mix(in srgb, var(--accent) 12%, transparent)",
                color: "var(--accent)",
              }}
            >
              <Upload size={22} />
            </div>
            <div>
              <h3 style={{ margin: 0, fontSize: "var(--text-md)", color: "var(--text-primary)" }}>
                {filesQuery.isLoading ? "Checking workspace CAD vault…" : "Drop a 3D CAD model here to inspect it"}
              </h3>
              <p
                style={{
                  margin: "6px auto 0",
                  maxWidth: 460,
                  fontSize: "var(--text-sm)",
                  color: "var(--text-secondary)",
                }}
              >
                Supports <span className="mono">.step</span>, <span className="mono">.stp</span>,{" "}
                <span className="mono">.stl</span>, <span className="mono">.glb</span>,{" "}
                <span className="mono">.3mf</span>, and <span className="mono">.mesh</span> files. Measure faces,
                diameters, bounding boxes, and linked stock right in 3D.
              </p>
            </div>
            <div style={{ display: "flex", gap: 8, flexWrap: "wrap", justifyContent: "center" }}>
              <label className="btn btn-primary" style={{ cursor: uploadingCad ? "wait" : "pointer" }}>
                <Upload size={14} />
                <span>{uploadingCad ? "Uploading…" : "Choose 3D CAD File"}</span>
                <input
                  type="file"
                  accept=".mesh,.glb,.stl,.step,.stp,.3mf"
                  hidden
                  disabled={uploadingCad}
                  onChange={(e) => {
                    const f = e.target.files?.[0] ?? null;
                    void handleUploadCadFile(f);
                    e.currentTarget.value = "";
                  }}
                />
              </label>
              <button type="button" className="btn" onClick={() => setSyncModalOpen(true)}>
                <FolderSync size={14} />
                <span>Sync Local CAD Folder</span>
              </button>
            </div>
          </div>
        </div>
      ) : (
        schematicSvgStage
      )}

      {/* SolidWorks PDM Vault & Controlled Drawings (Live Server) */}
      {isLiveServerConnected && (
        <div
          ref={pdmVaultRef}
          data-testid="cad-vault-files-card"
          style={
            pdmHighlighted
              ? {
                  borderRadius: "var(--radius-md)",
                  boxShadow: "0 0 0 2px var(--accent)",
                  transition: "box-shadow 0.2s ease",
                }
              : undefined
          }
        >
          <PdmVaultPanel
            files={tenantFiles}
            selectedPartId={selectedPart?.id ?? ""}
            active3dFileId={remoteModelFileId}
            onLoad3dFile={handleLoadVaultFile}
            onDownloadFile={(f) => void handleDownloadVaultFile(f)}
            downloadingFileId={downloadingFileId}
          />
        </div>
      )}

      {/* Parts Catalog Table */}
      <div className="card">
        <div className="card-header">
          <h2 className="card-title">Assembly Catalog & Live Stock Coverage</h2>
          <span className="badge badge-teal mono">
            {isLiveServerConnected && itemsQuery.isLoading ? "Loading…" : `${activeParts.length} parts`}
          </span>
        </div>
        {isLiveServerConnected && !itemsQuery.isLoading && activeParts.length === 0 ? (
          <div className="card-body" style={{ fontSize: "var(--text-sm)", color: "var(--text-secondary)" }}>
            No parts in this workspace yet. Upload a 3D CAD model above, sync a local CAD folder, or add parts in Master Data.
          </div>
        ) : (
          <DataTable
            data={activeParts}
            columns={columns}
            getRowId={(r) => r.id}
            selectedId={selectedPartId}
            onSelectRow={selectPart}
            searchPlaceholder="Filter parts by ID, alloy, or heat lot…"
          />
        )}
      </div>

      {/* Where Used (CS15) Expandable Panel */}
      {isLiveServerConnected && selectedPart && (
        <div className="card" data-testid="parts-where-used-card">
          <div
            className="card-header"
            style={{ cursor: "pointer" }}
            onClick={() => setWhereUsedExpanded((v) => !v)}
          >
            <h2 className="card-title">
              {whereUsedExpanded ? <ChevronDown size={14} /> : <ChevronRight size={14} />}
              <ListTree size={14} />
              <span>
                Where Used (CS15) · <span className="mono">{selectedPart.id}</span>
              </span>
            </h2>
            <span className="badge badge-teal mono">
              {whereUsedQuery.isLoading
                ? "Checking…"
                : `${whereUsedQuery.data?.total_parents ?? 0} parent assemblies`}
            </span>
          </div>
          {whereUsedExpanded && (
            whereUsedQuery.isLoading ? (
              <div className="card-body" style={{ fontSize: "var(--text-sm)", color: "var(--text-secondary)" }}>
                Tracing multi-level parent assemblies…
              </div>
            ) : !Array.isArray(whereUsedQuery.data?.parents) || whereUsedQuery.data.parents.length === 0 ? (
              <div className="card-body" style={{ fontSize: "var(--text-sm)", color: "var(--text-secondary)" }}>
                <strong className="mono">{selectedPart.id}</strong> is not used as a child component in any parent BOM (top-level assembly or standalone item).
              </div>
            ) : (
              <div className="table-wrap">
                <table className="data-table">
                  <thead>
                    <tr>
                      <th>Parent Assembly</th>
                      <th>Depth</th>
                      <th>Via Component</th>
                      <th className="align-right">Qty / Cumul.</th>
                      <th className="align-right">Open WOs</th>
                      <th className="align-right">Open SOs</th>
                    </tr>
                  </thead>
                  <tbody>
                    {(whereUsedQuery.data?.parents ?? []).map((p, idx) => (
                      <tr
                        key={`${p.parent_part_id}-${idx}`}
                        style={{ cursor: "pointer" }}
                        onClick={() => {
                          const found = activeParts.find((ap) => ap.id === p.parent_part_id);
                          if (found) selectPart(found);
                        }}
                      >
                        <td>
                          <div className="mono" style={{ fontWeight: 700 }}>
                            {p.parent_part_id}{" "}
                            <span className="badge badge-neutral">Rev {p.parent_rev || "—"}</span>
                          </div>
                          <div style={{ fontSize: "var(--text-xs)", color: "var(--text-secondary)" }}>
                            {p.parent_name}
                          </div>
                        </td>
                        <td className="mono">L{p.depth}</td>
                        <td className="mono">{p.via_child_part_id}</td>
                        <td className="align-right mono num">
                          {p.qty_per} / {p.cumulative_qty_per} {p.unit}
                        </td>
                        <td className="align-right mono num" title={p.open_work_order_ids.join(", ")}>
                          {p.open_work_orders}
                        </td>
                        <td className="align-right mono num" title={p.open_sales_order_ids.join(", ")}>
                          {p.open_sales_orders}
                        </td>
                      </tr>
                    ))}
                  </tbody>
                </table>
              </div>
            )
          )}
        </div>
      )}

      {/* SAP HANA PLM: DMS (DRAW/DRAD), Classification (CABN/AUSP), QMEL & Plant Status Governance */}
      {showHanaPlm && (
        <div data-testid="hana-plm-panel" style={{ display: "flex", flexDirection: "column", gap: "var(--gap-md)" }}>
          <div className="grid-2">
            {/* DRAW / DRAD Document Info Records */}
            <div className="card" data-testid="hana-dms-card">
              <div className="card-header">
                <h2 className="card-title">
                  <FileText size={14} />
                  <span>
                    SAP DMS Documents (DRAW / DRAD{isOfflineBkq ? " · BK-HSG-400" : ""})
                  </span>
                </h2>
                <span className="badge badge-teal mono">
                  {isLiveServerConnected && hanaPlmQuery.isLoading
                    ? "Loading…"
                    : "RL Released vs IA Blocked"}
                </span>
              </div>
              {displayedDmsDocs.length === 0 ? (
                <div className="card-body" style={{ fontSize: "var(--text-sm)", color: "var(--text-secondary)" }}>
                  No SAP DMS documents (DRAW/DRAD) imported in this snapshot.
                </div>
              ) : (
                <div className="table-wrap">
                  <table className="data-table">
                    <thead>
                      <tr>
                        <th>Document</th>
                        <th>Ver</th>
                        <th>Status</th>
                        <th>Supplier Packet</th>
                      </tr>
                    </thead>
                    <tbody>
                      {displayedDmsDocs.map((doc) => (
                        <tr
                          key={`${doc.dokar}-${doc.doknr}-${doc.dokvr}`}
                          onClick={() =>
                            inspect({
                              id: `${doc.doknr}/v${doc.dokvr}`,
                              kind: `SAP DMS · ${doc.dokar}`,
                              area: "engineering",
                              title: doc.label,
                              status: {
                                label: doc.supplierReleasable
                                  ? `${doc.dokst} Released`
                                  : `${doc.dokst} Draft Blocked`,
                                tone: doc.supplierReleasable ? "green" : "red",
                              },
                              deepLink: `bomcad://${activeTenant}/engineering/parts/dms/${doc.doknr}/${doc.dokvr}`,
                              hanaLineageRef: {
                                entity: "dms_document",
                                id: doc.doknr,
                              },
                              sapLineage: isOfflineBkq
                                ? {
                                    sourceTable: "DRAW / DRAD / DRAT",
                                    sapKey: `${doc.dokar} / ${doc.doknr} / v${doc.dokvr} (${doc.dokst})`,
                                    mandt: "100",
                                    zzExtensions: {
                                      LINKED_OBJECT: doc.linkedObject,
                                      SUPPLIER_PACKET: doc.supplierReleasable
                                        ? "ALLOWED (RL)"
                                        : "BLOCKED (IA)",
                                    },
                                  }
                                : undefined,
                              sections: [
                                {
                                  title: "Document Info Record",
                                  items: [
                                    { label: "DOKAR / DOKNR", value: `${doc.dokar} · ${doc.doknr}`, mono: true },
                                    { label: "Revision / Status", value: `v${doc.dokvr} [${doc.dokst}]`, mono: true },
                                    { label: "Object Link", value: doc.linkedObject, mono: true },
                                  ],
                                },
                              ],
                            })
                          }
                        >
                          <td>
                            <div className="mono" style={{ fontWeight: 700 }}>{doc.doknr}</div>
                            <div style={{ fontSize: "var(--text-xs)", color: "var(--text-secondary)" }}>{doc.label}</div>
                          </td>
                          <td className="mono">v{doc.dokvr}</td>
                          <td>
                            <span className={`badge ${doc.dokst === "RL" ? "badge-green" : "badge-red"} mono`}>
                              {doc.dokst}
                            </span>
                          </td>
                          <td>
                            {doc.supplierReleasable ? (
                              <span className="badge badge-green">
                                <CheckCircle2 size={11} />
                                <span>Releasable</span>
                              </span>
                            ) : (
                              <span className="badge badge-red">
                                <Ban size={11} />
                                <span>IA Draft Blocked</span>
                              </span>
                            )}
                          </td>
                        </tr>
                      ))}
                    </tbody>
                  </table>
                </div>
              )}
            </div>

            {/* CABN / CAWN / AUSP Classification Profiles */}
            <div className="card" data-testid="hana-ausp-card">
              <div className="card-header">
                <h2 className="card-title">
                  <Layers size={14} />
                  <span>
                    Classification (CABN / AUSP
                    {activeClassification ? ` · ${activeClassification.className}` : ""})
                  </span>
                </h2>
                {displayedClassifications.length > 1 ? (
                  <select
                    className="select mono"
                    style={{ width: 170, fontSize: "var(--text-xs)" }}
                    aria-label="Select classified material"
                    value={selectedClassIdx}
                    onChange={(e) => setSelectedClassIdx(Number(e.target.value))}
                  >
                    {displayedClassifications.map((c, idx) => (
                      <option key={`${c.objectKey}-${c.className}-${idx}`} value={idx}>
                        {c.objectKey} · {c.className}
                      </option>
                    ))}
                  </select>
                ) : activeClassification ? (
                  <span className="badge badge-teal mono">{activeClassification.objectKey}</span>
                ) : null}
              </div>
              <div className="card-body" style={{ display: "flex", flexDirection: "column", gap: 6 }}>
                {!activeClassification ? (
                  <span style={{ fontSize: "var(--text-sm)", color: "var(--text-secondary)" }}>
                    No CABN/AUSP classification profiles imported in this snapshot.
                  </span>
                ) : (
                  <>
                    {activeClassification.attributes.map((attr) => (
                      <div className="inspector-zz-row" key={attr.atnam}>
                        <span className="inspector-zz-key">{attr.atnam}</span>
                        <span className="inspector-zz-val">{attr.value}</span>
                      </div>
                    ))}
                    {Object.entries(activeClassification.zzExtensions).map(([k, v]) => (
                      <div className="inspector-zz-row" key={`zz-${k}`}>
                        <span className="inspector-zz-key">MARA.{k}</span>
                        <span className="inspector-zz-val">{v}</span>
                      </div>
                    ))}
                    {isOfflineBkq && (
                      <div className="banner banner-ok" style={{ marginTop: 6 }}>
                        <span>
                          Heat-Lot MTR Traceability: <strong className="mono">MCH1.ZZ_HEAT_LOT=HL-JP-88412</strong> →{" "}
                          <strong className="mono">MTR-HL-JP-88412 [RL]</strong> (Batch B2026-099)
                        </span>
                      </div>
                    )}
                  </>
                )}
              </div>
            </div>
          </div>

          {/* Plant Status Validator (T9: ALWAYS rendered on HANA PLM tab) & Cross-Plant REVLV Drift */}
          <div className="card" data-testid="hana-plant-governance-card">
            <div className="card-header">
              <div>
                <h2 className="card-title">
                  <ShieldAlert size={14} style={{ color: "var(--status-red)" }} />
                  <span>
                    Cross-Plant Status (MARC.MMSTA) & REVLV Drift Governance
                    {validatorMaterial ? ` — ${validatorMaterial}` : ""}
                  </span>
                </h2>
                <div style={{ fontSize: "var(--text-xs)", color: "var(--text-secondary)", marginTop: 2 }}>
                  {isOfflineBkq
                    ? `MARA.MSTAE: ${BKQ_PLANT_GOVERNANCE.maraMstae} · Plant-level T141 enforcement active`
                    : `${hanaMeta.sid || "HANA"} · Client ${hanaMeta.mandt || "—"} · Plant-level T141 fail-closed enforcement`}
                </div>
              </div>
              <div style={{ display: "flex", gap: 6, flexWrap: "wrap", alignItems: "center" }}>
                <input
                  className="input mono"
                  style={{ width: 155 }}
                  value={validatorMaterial}
                  onChange={(e) => {
                    setValidatorTouched(true);
                    setValidatorMaterial(e.target.value);
                  }}
                  placeholder="Material (MATNR)"
                  aria-label="Validator material"
                />
                <input
                  className="input mono"
                  style={{ width: 84 }}
                  value={validatorPlant}
                  onChange={(e) => {
                    setValidatorTouched(true);
                    setValidatorPlant(e.target.value);
                  }}
                  placeholder="Plant"
                  aria-label="Validator plant"
                />
                <select
                  className="select mono"
                  style={{ width: 72 }}
                  value={validatorOrderType}
                  onChange={(e) => setValidatorOrderType(e.target.value as "PO" | "WO" | "SO")}
                  aria-label="Validator order type"
                  data-testid="validator-order-type-select"
                >
                  <option value="PO">PO</option>
                  <option value="WO">WO</option>
                  <option value="SO">SO</option>
                </select>
                <input
                  className="input mono num"
                  style={{ width: 64 }}
                  value={validatorQty}
                  onChange={(e) => setValidatorQty(e.target.value)}
                  aria-label="Validator quantity"
                />
                <button
                  type="button"
                  className="btn btn-danger"
                  data-testid="validate-plant-2010-order-btn"
                  disabled={validatingOrder}
                  onClick={() => void handleValidatePlantOrder()}
                >
                  <Ban size={13} />
                  <span>
                    {validatingOrder
                      ? "Validating…"
                      : `Test Create ${validatorOrderType} in Plant ${validatorPlant || "—"}`}
                  </span>
                </button>
              </div>
            </div>

            <div className="card-body" style={{ display: "flex", flexDirection: "column", gap: 10 }}>
              {displayedDriftFindings.map((finding, idx) => (
                <div
                  key={`${finding.code}-${finding.objectId}-${idx}`}
                  className="banner banner-error"
                  data-testid={idx === 0 ? "plm-revlv-drift-alert" : undefined}
                >
                  <AlertTriangle size={16} style={{ color: "var(--status-red)", flexShrink: 0 }} />
                  <span>
                    <strong className="mono">{finding.code}:</strong> {finding.message}
                  </span>
                </div>
              ))}

              {orderBlockMsg && (
                <div className="banner banner-error" data-testid="mmsta-fail-closed-banner">
                  <Ban size={15} style={{ color: "var(--status-red)", flexShrink: 0 }} />
                  <span className="mono">{orderBlockMsg}</span>
                </div>
              )}

              {orderAllowedMsg && (
                <div className="banner banner-ok" data-testid="mmsta-allowed-banner">
                  <CheckCircle2 size={15} style={{ color: "var(--status-green)", flexShrink: 0 }} />
                  <span className="mono">{orderAllowedMsg}</span>
                </div>
              )}

              {displayedPlantStatuses.length === 0 ? (
                <div style={{ fontSize: "var(--text-sm)", color: "var(--text-secondary)" }}>
                  No MARC plant material status rows returned in this snapshot. Enter any Material and Plant above to test fail-closed T141 order validation.
                </div>
              ) : (
                <div className="table-wrap">
                  <table className="data-table">
                    <thead>
                      <tr>
                        {isLiveServerConnected && <th>Material (MATNR)</th>}
                        <th>Plant (WERKS)</th>
                        <th>MARC.MMSTA</th>
                        <th>T141 Rule Description</th>
                        <th>Effective (MMSTD)</th>
                        <th>MARC.REVLV</th>
                        <th>PO / WO Creation</th>
                      </tr>
                    </thead>
                    <tbody>
                      {displayedPlantStatuses.map((pl, idx) => (
                        <tr
                          key={`${pl.matnr}-${pl.werks}-${idx}`}
                          onClick={() => {
                            const rawPlant = pl.werks.split("·")[0].trim();
                            setValidatorTouched(true);
                            setValidatorMaterial(pl.matnr);
                            setValidatorPlant(rawPlant);
                            const matchedPart = activeParts.find((p) => p.id === pl.matnr);
                            if (matchedPart) {
                              selectPart(matchedPart);
                            } else {
                              inspect({
                                id: pl.matnr,
                                kind: "SAP Plant Material Status",
                                area: "engineering",
                                title: `${pl.matnr} @ Plant ${pl.werks}`,
                                status: {
                                  label: pl.orderAllowed ? "Unblocked" : `MMSTA ${pl.mmsta} Blocked`,
                                  tone: pl.orderAllowed ? "orange" : "red",
                                },
                                deepLink: `bomcad://${activeTenant}/engineering/parts/${pl.matnr}`,
                                hanaLineageRef: { entity: "material", id: pl.matnr },
                                sections: [
                                  {
                                    title: "MARC / T141 Status",
                                    items: [
                                      { label: "Material", value: pl.matnr, mono: true },
                                      { label: "Plant", value: pl.werks, mono: true },
                                      { label: "MMSTA", value: pl.mmsta || "—", mono: true },
                                      { label: "REVLV", value: pl.revlv, mono: true },
                                      { label: "Rule", value: pl.t141Text },
                                    ],
                                  },
                                ],
                              });
                            }
                          }}
                        >
                          {isLiveServerConnected && (
                            <td className="mono" style={{ fontWeight: 700 }}>{pl.matnr}</td>
                          )}
                          <td className="mono" style={{ fontWeight: 700 }}>{pl.werks}</td>
                          <td className="mono" style={{ fontWeight: 700 }}>{pl.mmsta || "—"}</td>
                          <td>{pl.t141Text}</td>
                          <td className="mono">{pl.mmstd}</td>
                          <td>
                            <span
                              className={`badge ${
                                pl.werks.startsWith("1010") && isOfflineBkq
                                  ? "badge-red"
                                  : "badge-teal"
                              } mono`}
                            >
                              Rev {pl.revlv}
                            </span>
                          </td>
                          <td>
                            {pl.orderAllowed ? (
                              <span className="badge badge-orange">
                                {isOfflineBkq ? "Unblocked (Drift Risk)" : "Allowed"}
                              </span>
                            ) : (
                              <span className="badge badge-red">Blocked</span>
                            )}
                          </td>
                        </tr>
                      ))}
                    </tbody>
                  </table>
                </div>
              )}
            </div>
          </div>

          {/* Live SAP Quality Notifications (QMEL) when present */}
          {isLiveServerConnected && livePlmQmel.length > 0 && (
            <div className="card" data-testid="hana-qmel-card">
              <div className="card-header">
                <h2 className="card-title">
                  <AlertTriangle size={14} style={{ color: "var(--status-orange)" }} />
                  <span>SAP Quality Notifications (QMEL / QMFE)</span>
                </h2>
                <span className="badge badge-orange mono">{livePlmQmel.length} notifications</span>
              </div>
              <div className="table-wrap">
                <table className="data-table">
                  <thead>
                    <tr>
                      <th>Notification (QMNUM)</th>
                      <th>Type</th>
                      <th>Material</th>
                      <th>Plant</th>
                      <th>Description</th>
                      <th>Priority / Status</th>
                    </tr>
                  </thead>
                  <tbody>
                    {livePlmQmel.map((q) => (
                      <tr
                        key={q.qmnum}
                        onClick={() =>
                          inspect({
                            id: q.qmnum,
                            kind: `SAP QMEL · ${q.qmart}`,
                            area: "engineering",
                            title: q.description,
                            status: { label: q.status, tone: "orange" },
                            deepLink: `bomcad://${activeTenant}/engineering/parts/qmel/${q.qmnum}`,
                            hanaLineageRef: q.matnr !== "—" ? { entity: "material", id: q.matnr } : undefined,
                            sections: [
                              {
                                title: "Quality Notification",
                                items: [
                                  { label: "QMNUM", value: q.qmnum, mono: true },
                                  { label: "Material", value: q.matnr, mono: true },
                                  { label: "Plant", value: q.werks, mono: true },
                                  { label: "Created", value: q.createdDate, mono: true },
                                  { label: "Priority", value: q.priority, mono: true },
                                ],
                              },
                            ],
                          })
                        }
                      >
                        <td className="mono" style={{ fontWeight: 700 }}>{q.qmnum}</td>
                        <td className="mono">{q.qmart}</td>
                        <td className="mono">{q.matnr}</td>
                        <td className="mono">{q.werks}</td>
                        <td>{q.description}</td>
                        <td>
                          <span className="badge badge-orange mono">
                            {q.priority !== "—" ? `P${q.priority} · ` : ""}
                            {q.status}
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
      <DrawerModal
        open={syncModalOpen}
        onClose={() => setSyncModalOpen(false)}
        title="Sync Local CAD Folder"
        subtitle="Scan a local project directory to import parts, assemblies, and BOM structure into this workspace."
        variant="modal"
        width="sm"
        testId="sync-cad-folder-modal"
        footer={
          <div style={{ display: "flex", justifyContent: "flex-end", gap: 8 }}>
            <button type="button" className="btn" onClick={() => setSyncModalOpen(false)}>
              Cancel
            </button>
            <button
              type="button"
              className="btn btn-primary"
              disabled={syncing || !syncRoot.trim()}
              onClick={() => void handleCadSync()}
            >
              <FolderSync size={13} />
              <span>{syncing ? "Syncing…" : "Sync Folder"}</span>
            </button>
          </div>
        }
      >
        <div style={{ display: "flex", flexDirection: "column", gap: 12 }}>
          <label className="form-field">
            <span>Local CAD Folder Path</span>
            <input
              className="input mono"
              value={syncRoot}
              onChange={(e) => setSyncRoot(e.target.value)}
              placeholder="/path/to/cad-project"
              aria-label="CAD project root path"
            />
          </label>
          <p style={{ margin: 0, fontSize: "var(--text-xs)", color: "var(--text-secondary)" }}>
            Reads supported CAD assemblies in the folder and updates part revisions, BOM relationships, and material metadata for <strong className="mono">{activeCompany}</strong>.
          </p>
        </div>
      </DrawerModal>
    </>
  );
}
