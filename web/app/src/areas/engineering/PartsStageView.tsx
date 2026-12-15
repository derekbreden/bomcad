import { boundsDimensionsMm, formatStudioDims } from "./dimensions";
import { ModelPreview, previewFormats } from "./ModelPreview";
import { inBrowserSample } from "../../lib/browserSample";
import React, { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import {
  AlertTriangle,
  ArrowUpRight,
  Ban,
  Box,
  CheckCircle2,
  ChevronDown,
  ChevronRight,
  Crosshair,
  Eye,
  FileText,
  FolderSync,
  GitBranch,
  Layers,
  ListTree,
  Maximize2,
  MousePointerClick,
  Plus,
  RotateCw,
  ShieldAlert,
  Upload,
  X,
} from "lucide-react";
import {
  BomcadViewer3D,
  CAD_AND_DRAWING_FILE_ACCEPT,
  CAD_MODEL_FILE_ACCEPT,
  isLocalDirectCadFormat,
  requiresServerCadConversion,
  type BomcadViewerBounds,
  type BomcadViewerFeatureRef,
  type BomcadViewerLoadDetail,
  type BomcadViewerPickDetail,
} from "../../components/BomcadViewer3D";
import { DrawerModal } from "../../components/DrawerModal";
import { RecordLink } from "../../components/RecordLink";
import { RowActionMenu } from "../../components/RowActionMenu";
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
import { formatEnumLabel, formatPdmState } from "../../lib/enumLabels";
import {
  arrayBufferToBase64,
  countOf,
  formatDualLength,
  formatMoney,
  parseDecimal,
  todayIsoDate,
} from "../../lib/format";
import { consumeNavHint, useNavHintListener } from "../../lib/navHints";
import { useShowSapCodes } from "../../lib/preferences";
import { useAppState, useCapabilities } from "../../state/AppStateContext";
import type {
  BomRecord,
  ItemKind,
  ItemRecord,
  SapSourceLineage,
  TenantFileMeta,
} from "../../types/domain";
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
  cadFileName?: string;
  stockOnHand: number;
  stockReserved: number;
  stockOnOrder: number;
  /** On hand at each plant that holds the part; empty in the offline preview. */
  stockByPlant?: Array<{ plant: string; onHand: number }>;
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

/** Phones get the part list as a sheet over the viewer instead of a rail beside it. */
function isPhoneWidth(): boolean {
  if (typeof window === "undefined") return false;
  if (typeof window.matchMedia === "function") return window.matchMedia("(max-width: 780px)").matches;
  return window.innerWidth <= 780;
}

/** On hand in total, and at each plant when more than one holds it. */
function formatOnHand(part: StagePart): string {
  const plants = part.stockByPlant ?? [];
  const total = `${part.stockOnHand} EA`;
  if (plants.length < 2) return plants.length === 1 ? `${total} at ${plants[0].plant}` : total;
  return `${total} · ${plants.map((p) => `${p.plant} ${p.onHand}`).join(" · ")}`;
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

const LIVE_PALETTE = ["#3589AF", "#0D9488", "#D97706", "#526275", "#6E56CF", "#EA7B34"];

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

const NON_ENGINEERING_ENTITY_KINDS = new Set([
  "configurator_quote",
  "escalation",
  "receipt",
  "bank_statement",
  "invoice",
  "sales_order",
  "purchase_order",
  "customer",
  "vendor",
  "remnant",
  "check",
  "visit_proof",
]);

function isEngineeringVaultFile(file: TenantFileMeta): boolean {
  const kind = (file.linked_entity_kind ?? "").trim().toLowerCase();
  return !NON_ENGINEERING_ENTITY_KINDS.has(kind);
}

function cadFilenameStem(filename: string): string {
  const base = filename.trim().split("/").pop()?.split("\\").pop() ?? "";
  const dotIdx = base.lastIndexOf(".");
  return dotIdx > 0 ? base.slice(0, dotIdx) : base;
}

function matchesExplicitCadRef(file: TenantFileMeta, cadFileLower: string): boolean {
  if (!cadFileLower) return false;
  const fid = file.file_id.trim().toLowerCase();
  const fname = file.filename.trim().toLowerCase();
  const url = (file.url ?? "").trim().toLowerCase();
  return fid === cadFileLower || fname === cadFileLower || (url !== "" && url === cadFileLower);
}

function isOwnedByDifferentPart(file: TenantFileMeta, partIdLower: string): boolean {
  const linked = (file.linked_entity_id ?? "").trim().toLowerCase();
  if (!linked || linked === partIdLower) return false;
  const kind = (file.linked_entity_kind ?? "").trim().toLowerCase();
  const ecoLower = (file.eco_id ?? "").trim().toLowerCase();
  if (kind === "eco" || (ecoLower !== "" && linked === ecoLower)) return false;
  return true;
}

function fileMatchesPartStrictly(
  file: TenantFileMeta,
  partIdLower: string,
  cadFileLower = "",
): boolean {
  const linked = (file.linked_entity_id ?? "").trim().toLowerCase();
  if (linked) {
    if (linked === partIdLower) return true;
    if (!isOwnedByDifferentPart(file, partIdLower) && matchesExplicitCadRef(file, cadFileLower)) {
      return true;
    }
    return false;
  }
  const cadPartId = (
    (file as TenantFileMeta & { cad_part_id?: string | null }).cad_part_id ?? ""
  )
    .trim()
    .toLowerCase();
  if (cadPartId) {
    return cadPartId === partIdLower;
  }
  if (matchesExplicitCadRef(file, cadFileLower)) {
    return true;
  }
  return cadFilenameStem(file.filename).toLowerCase() === partIdLower;
}

function formatRevDisplay(rev?: string | null): string {
  const cleaned = (rev ?? "").trim();
  return cleaned ? `Rev ${cleaned}` : "—";
}

/**
 * Extracts a concise engineering alloy / material label from live Master Data without
 * dumping multi-sentence part descriptions into the Material field.
 */
function extractAlloyLabel(raw: Record<string, unknown>): string {
  const explicit =
    (typeof raw.material === "string" && raw.material.trim()) ||
    (typeof raw.alloy === "string" && raw.alloy.trim()) ||
    "";
  if (explicit) return explicit;

  if (Array.isArray(raw.uom_conversions)) {
    for (const conv of raw.uom_conversions as Array<Record<string, unknown>>) {
      if (typeof conv?.alloy === "string" && conv.alloy.trim()) {
        return conv.alloy.trim();
      }
    }
  }

  const desc = typeof raw.description === "string" ? raw.description.trim() : "";
  if (desc) {
    const alloyMatch =
      /\b(6061(?:-T6)?(?:\s+Aluminum)?|7075(?:-T6)?(?:\s+Aluminum)?|5052(?:\s+Sheet\s+Metal|\s+Aluminum)?|304\s*(?:SS|Stainless(?:\s+Steel)?)|316L?(?:-VAR)?\s*(?:SS|Stainless(?:\s+Steel)?)|17-4\s*PH(?:\s+SS)?|Duplex\s+2205(?:\s+Stainless)?|4140(?:\s+Alloy)?\s+Steel|8620(?:\s+Steel)?|1018(?:\s+Steel)?|A2-70(?:\s+Stainless)?|Ductile\s+Iron|Cast\s+Iron|Titanium(?:\s+6Al-4V)?|Delrin|Acetal|PTFE|Viton|Brass|Copper|ASA|PETG|PA12-CF)\b/i.exec(
        desc,
      );
    if (alloyMatch) return alloyMatch[1].trim();
    if (desc.length <= 30 && !/[.;]/.test(desc)) return desc;
  }

  const kind = typeof raw.kind === "string" ? raw.kind.trim() : "";
  if (kind) return formatEnumLabel(kind);
  return "—";
}

/**
 * Resolves the CAD file strictly owned by `part`.
 */
function findCadFileForPart(
  part: StagePart | null,
  cadFiles: TenantFileMeta[],
): TenantFileMeta | null {
  if (!part || cadFiles.length === 0) return null;
  const partLower = part.id.trim().toLowerCase();
  if (!partLower) return null;

  const activeCadFiles = cadFiles.filter(
    (f) => (f.pdm_state ?? "").trim().toLowerCase() !== "obsolete",
  );
  if (activeCadFiles.length === 0) return null;

  const partRevLower = (part.revision ?? "").trim().toLowerCase();
  const preferBest = (list: TenantFileMeta[]): TenantFileMeta => {
    const isReleased = (f: TenantFileMeta) =>
      (f.pdm_state ?? "").trim().toLowerCase() === "released";
    const matchesRev = (f: TenantFileMeta) =>
      partRevLower !== "" && (f.revision ?? "").trim().toLowerCase() === partRevLower;
    return (
      list.find((f) => matchesRev(f) && isReleased(f)) ??
      list.find(isReleased) ??
      list.find(matchesRev) ??
      list[0]
    );
  };

  // 1. Exact match on item cad_file (file_id, filename, or url) when not owned by another part
  const cadFileLower = (part.cadFileName ?? "").trim().toLowerCase();
  if (cadFileLower) {
    const explicitMatches = activeCadFiles.filter(
      (f) =>
        matchesExplicitCadRef(f, cadFileLower) && !isOwnedByDifferentPart(f, partLower),
    );
    if (explicitMatches.length > 0) return preferBest(explicitMatches);
  }

  // 2. Direct linked_entity_id match (non-obsolete, preferring current revision and released state)
  const linkedMatches = activeCadFiles.filter(
    (f) => (f.linked_entity_id ?? "").trim().toLowerCase() === partLower,
  );
  if (linkedMatches.length > 0) return preferBest(linkedMatches);

  // 3. Direct cad_part_id match on file metadata when not owned by another part
  const cadPartMatches = activeCadFiles.filter((f) => {
    if (isOwnedByDifferentPart(f, partLower)) return false;
    const cadPartId = (
      (f as TenantFileMeta & { cad_part_id?: string | null }).cad_part_id ?? ""
    )
      .trim()
      .toLowerCase();
    return cadPartId === partLower;
  });
  if (cadPartMatches.length > 0) return preferBest(cadPartMatches);

  // 4. Exact filename stem match when linked_entity_id is absent
  const stemMatches = activeCadFiles.filter(
    (f) =>
      !(f.linked_entity_id ?? "").trim() &&
      cadFilenameStem(f.filename).toLowerCase() === partLower,
  );
  if (stemMatches.length > 0) return preferBest(stemMatches);

  return null;
}

function formatStudioMass(
  volumeCm3: number | null,
  densityGcm3: number | null,
  unit: "in" | "mm",
): string {
  if (volumeCm3 === null || densityGcm3 === null) return "—";
  const grams = volumeCm3 * densityGcm3;
  if (!Number.isFinite(grams) || grams <= 0) return "—";
  if (unit === "in") {
    const lb = grams / 453.59237;
    return `${lb.toFixed(2)} lb`;
  }
  return grams >= 1000 ? `${(grams / 1000).toFixed(2)} kg` : `${Math.round(grams)} g`;
}

function formatStudioGap(gapMm: number | null, unit: "in" | "mm"): string {
  if (gapMm === null || !Number.isFinite(gapMm)) return "—";
  if (unit === "in") return `${(gapMm / 25.4).toFixed(4)} in`;
  return `${gapMm.toFixed(2)} mm`;
}

function formatFeatureName(feature: string | BomcadViewerFeatureRef): string {
  if (typeof feature === "string") return feature.trim();
  if (feature && typeof feature === "object") {
    return feature.label?.trim() || feature.id?.trim() || feature.key?.trim() || "";
  }
  return "";
}

function cleanSolidDisplayName(raw: string, activePartId?: string): string {
  let cleaned = raw.trim();
  if (!cleaned) return raw;
  if (activePartId) {
    const escaped = activePartId.trim().replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
    if (escaped) {
      const stripped = cleaned.replace(new RegExp(`^${escaped}[_\\s-]+`, "i"), "");
      if (stripped.trim().length > 0) {
        cleaned = stripped;
      }
    }
  }
  const prefixStripped = cleaned.replace(/^[A-Z][A-Z0-9]*(?:-[A-Z0-9]+)+_/, "");
  if (prefixStripped.trim().length > 0) {
    cleaned = prefixStripped;
  }
  const spaced = cleaned.replace(/_+/g, " ").replace(/\s+/g, " ").trim();
  return spaced || raw;
}

function formatSolidsForTree(
  solids: string[],
  activePartId?: string,
): Array<{ raw: string; label: string }> {
  const baseLabels = solids.map((raw) => cleanSolidDisplayName(raw, activePartId));
  const totals = new Map<string, number>();
  for (const label of baseLabels) {
    totals.set(label, (totals.get(label) ?? 0) + 1);
  }
  const seen = new Map<string, number>();
  return solids.map((raw, idx) => {
    const base = baseLabels[idx];
    const total = totals.get(base) ?? 1;
    if (total <= 1) return { raw, label: base };
    const next = (seen.get(base) ?? 0) + 1;
    seen.set(base, next);
    return { raw, label: `${base} (${next})` };
  });
}

function formatPickKindLabel(kind?: string): string {
  switch ((kind ?? "").toLowerCase()) {
    case "plane":
      return "Planar face";
    case "cylinder":
      return "Cylindrical face";
    case "curved":
      return "Curved surface";
    case "circle":
      return "Circular edge";
    case "arc":
      return "Arc edge";
    case "straight":
      return "Straight edge";
    case "curve":
      return "Curved edge";
    case "click":
      return "Surface point";
    default:
      return kind ? formatEnumLabel(kind) : "Surface pick";
  }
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
    { idx: [4, 5, 6, 7], shade: 1.05 },
    { idx: [0, 1, 5, 4], shade: 0.88 },
    { idx: [1, 2, 6, 5], shade: 0.74 },
    { idx: [2, 3, 7, 6], shade: 0.82 },
    { idx: [3, 0, 4, 7], shade: 0.68 },
    { idx: [0, 1, 2, 3], shade: 0.55 },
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

/**
 * Right-handed axis triad (X × Y = Z): Z up, X down-right, Y up-right.
 */
function RightHandedAxisTriad({ theme }: { theme: "light" | "dark" }) {
  const zColor = theme === "dark" ? "#60A5FA" : "#3B82F6";
  const xColor = theme === "dark" ? "#F87171" : "#EF4444";
  const yColor = theme === "dark" ? "#4ADE80" : "#16A34A";

  return (
    <svg
      className="axis-triad"
      viewBox="0 0 52 52"
      width={52}
      height={52}
      fill="none"
      aria-label="Right-handed XYZ orientation triad"
      data-testid="studio-axis-triad"
      style={{ width: 52, height: 52, opacity: 0.94 }}
    >
      <path d="M16 36 L16 13" stroke={zColor} strokeWidth="1.8" strokeLinecap="round" />
      <path d="M16 36 L37 43" stroke={xColor} strokeWidth="1.8" strokeLinecap="round" />
      <path d="M16 36 L33 25.5" stroke={yColor} strokeWidth="1.8" strokeLinecap="round" />
      <circle cx="16" cy="36" r="1.8" fill="var(--ink-muted)" />
      <text x="12.5" y="10" fill={zColor} fontSize="10" fontWeight="650" fontFamily="-apple-system,sans-serif">
        Z
      </text>
      <text x="40" y="46.5" fill={xColor} fontSize="10" fontWeight="650" fontFamily="-apple-system,sans-serif">
        X
      </text>
      <text x="35.5" y="25.5" fill={yColor} fontSize="10" fontWeight="650" fontFamily="-apple-system,sans-serif">
        Y
      </text>
    </svg>
  );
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
      scalingNote: "Plant 2010 has Rev 03; plant 1010 still has Rev 01",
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
    const isRel = typeof d.is_released === "boolean" ? d.is_released : dokst === "RL";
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
    objectId: String(f.object_id ?? f.part_id ?? idx + 1),
    plant: f.plant ? String(f.plant) : undefined,
    message: String(f.message ?? f.summary ?? "Plants hold different revisions of this part."),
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
  const caps = useCapabilities();
  const canEditEng = !inBrowserSample && caps.can_edit_engineering_master;

  const activeCompany = activeTenantObj?.companies?.[0] ?? "US01";
  const isOfflineBkq = !isLiveServerConnected && isHanaSandboxTenant(activeTenant);
  const showHanaPlm = isLiveServerConnected ? hanaMeta.active : isOfflineBkq;
  const studioUnit: "in" | "mm" = unitDisplay === "mm" ? "mm" : "in";

  // Studio navigation & rail state
  const [studioSubView, setStudioSubView] = useState<"3d" | "bom" | "vault" | "fit">("3d");
  const [railOpen, setRailOpen] = useState<boolean | null>(null);
  const railShown = railOpen ?? !isPhoneWidth();
  const [partSearch, setPartSearch] = useState("");

  // Live Master Data queries
  const itemsQuery = useQuery({
    queryKey: ["master", activeTenant, "items"],
    queryFn: () => bomcadApi.listMaster(activeTenant, "items", { include_archived: false }),
    enabled: liveAuthenticated,
    retry: false,
  });
  useQueryErrorToast("parts", itemsQuery.error, liveAuthenticated);

  const bomsQuery = useQuery({
    queryKey: ["master", activeTenant, "boms"],
    queryFn: () => bomcadApi.listMaster<BomRecord>(activeTenant, "boms", { include_archived: false }),
    enabled: liveAuthenticated,
    retry: false,
  });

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

  const multiPlantQuery = useQuery({
    queryKey: ["ops-multi-plant-stock", activeTenant, activeCompany],
    queryFn: () => bomcadApi.getMultiPlantStock(activeTenant, { company: activeCompany }),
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
  useQueryErrorToast("SAP product records", hanaPlmQuery.error, liveAuthenticated && showHanaPlm);

  // The lot on the shelf, read from the stock ledger
  const lotByPart = useMemo(() => {
    const map = new Map<string, string>();
    const raw = stockQuery.data;
    if (!raw || !Array.isArray(raw.positions)) return map;
    for (const pos of raw.positions as Array<Record<string, unknown>>) {
      const partId = String(pos.part_id ?? "").trim();
      if (partId && pos.lot_id && !map.has(partId)) map.set(partId, String(pos.lot_id));
    }
    return map;
  }, [stockQuery.data]);

  // On hand, reserved and on order per part, summed from the per-plant figures the
  // Inventory and BOM screens read
  const stockByPart = useMemo(() => {
    const map = new Map<
      string,
      { onHand: number; reserved: number; onOrder: number; byPlant: Array<{ plant: string; onHand: number }> }
    >();
    const parts = Array.isArray(multiPlantQuery.data?.parts)
      ? (multiPlantQuery.data.parts as Array<Record<string, unknown>>)
      : [];
    for (const part of parts) {
      const partId = String(part.part_id ?? "").trim();
      if (!partId) continue;
      const entry = { onHand: 0, reserved: 0, onOrder: 0, byPlant: [] as Array<{ plant: string; onHand: number }> };
      const rows = Array.isArray(part.by_plant) ? (part.by_plant as Array<Record<string, unknown>>) : [];
      for (const row of rows) {
        const onHand =
          parseDecimal(String(row.unrestricted ?? "0")) + parseDecimal(String(row.quarantined ?? "0"));
        entry.onHand += onHand;
        entry.reserved += parseDecimal(String(row.reserved ?? "0"));
        entry.onOrder +=
          parseDecimal(String(row.open_po_qty ?? "0")) +
          parseDecimal(String(row.open_wo_qty ?? "0")) +
          parseDecimal(String(row.in_transit_in ?? "0"));
        if (onHand > 0) entry.byPlant.push({ plant: String(row.plant_id ?? ""), onHand: Math.round(onHand * 100) / 100 });
      }
      map.set(partId, entry);
    }
    return map;
  }, [multiPlantQuery.data]);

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

  // Live measured OBB cache keyed by `${activeTenant}:${partId}` for loaded 3D bounds.
  const [measuredObbByPart, setMeasuredObbByPart] = useState<
    Record<string, [number, number, number]>
  >({});

  // Engineering vault files scoped to authenticated tenant session.
  const engineeringFiles = useMemo<TenantFileMeta[]>(
    () =>
      inBrowserSample || (isLiveServerConnected && liveAuthenticated)
        ? (filesQuery.data?.files ?? []).filter(isEngineeringVaultFile)
        : [],
    [filesQuery.data, isLiveServerConnected, liveAuthenticated],
  );
  const cadFiles = useMemo(
    () => engineeringFiles.filter((f) => isCadModelFilename(f.filename)),
    [engineeringFiles],
  );

  const liveBoms = useMemo<BomRecord[]>(
    () => (bomsQuery.data?.items ?? []).filter((b) => !b.archived).map((b) => b.data),
    [bomsQuery.data],
  );

  // Hydrate parts cleanly from live Master Data with alloy extraction & live measured OBB
  const activeParts = useMemo<StagePart[]>(() => {
    if (!isLiveServerConnected && !inBrowserSample) {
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
    const bomParentIds = new Set(liveBoms.map((b) => b.parent_item_id));
    return items
      .filter((it) => !it.archived)
      .map((it, idx) => {
        const d = (it.data ?? {}) as Record<string, unknown>;
        const id = String(d.id ?? it.id);
        const stock = stockByPart.get(id);
        const fitRun = fitRunByPart.get(id);
        const rawRev = typeof d.revision === "string" ? d.revision.trim() : "";
        const rev = rawRev || revMap.get(id) || null;
        const isBlocked = blockedSet.has(id);
        const obbCached = measuredObbByPart[`${activeTenant}:${id}`] ?? null;
        const category = bomParentIds.has(id) ? "Assembly" : mapCategoryFromItemKind(d.kind);
        return {
          id,
          name: String(d.name ?? d.sku ?? id),
          revision: rev,
          category,
          material: extractAlloyLabel(d),
          alloyDensityGcm3: null,
          obbMm: obbCached,
          billetMm: null,
          volumeCm3: null,
          mrrPct: null,
          holeCount: null,
          setupCount: null,
          cadSha256: String(d.cad_digest ?? ""),
          cadFileName: typeof d.cad_file === "string" && d.cad_file.trim() ? d.cad_file.trim() : undefined,
          stockOnHand: stock ? Math.round(stock.onHand * 100) / 100 : 0,
          stockReserved: stock ? Math.round(stock.reserved * 100) / 100 : 0,
          stockOnOrder: stock ? Math.round(stock.onOrder * 100) / 100 : 0,
          stockByPlant: stock?.byPlant ?? [],
          unitCost: String(d.standard_unit_cost_6dp ?? d.default_sell_price ?? "0.00"),
          fitStatus: isBlocked ? "interference" : (fitRun?.status ?? "unverified"),
          minGapMm: fitRun ? fitRun.minGapMm : null,
          targetGapRangeMm: null,
          heatLot: lotByPart.get(id) ?? "—",
          colorHex: LIVE_PALETTE[idx % LIVE_PALETTE.length],
          itemStatus: String(d.material_status ?? d.status ?? "").trim().toLowerCase(),
        };
      });
  }, [
    activeTenant,
    fitRunByPart,
    isLiveServerConnected,
    isOfflineBkq,
    itemsQuery.data,
    liveBoms,
    livePlmPlantStatuses,
    lotByPart,
    measuredObbByPart,
    stockByPart,
  ]);

  const filteredRailParts = useMemo(() => {
    const q = partSearch.trim().toLowerCase();
    if (!q) return activeParts;
    return activeParts.filter(
      (p) =>
        p.id.toLowerCase().includes(q) ||
        p.name.toLowerCase().includes(q) ||
        p.material.toLowerCase().includes(q),
    );
  }, [activeParts, partSearch]);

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
  const [checkingOutLinked, setCheckingOutLinked] = useState(false);

  // New Part Modal state
  const [newPartOpen, setNewPartOpen] = useState(false);
  const [newPartId, setNewPartId] = useState("");
  const [newPartName, setNewPartName] = useState("");
  const [newPartKind, setNewPartKind] = useState<ItemKind>("manufactured");
  const [newPartAlloy, setNewPartAlloy] = useState("6061-T6 Aluminum");
  const [newPartCost, setNewPartCost] = useState("0.00");
  const [newPartVaultFileId, setNewPartVaultFileId] = useState("");
  const [creatingPart, setCreatingPart] = useState(false);

  const openNewPartFromVaultFile = (file?: TenantFileMeta | null) => {
    const candidate = file ?? cadFiles[0] ?? engineeringFiles[0] ?? null;
    if (candidate) {
      const stem = cadFilenameStem(candidate.filename).trim();
      const suggestedSku =
        (candidate.linked_entity_id ?? "").trim() ||
        stem.toUpperCase().replace(/[^A-Z0-9_-]+/g, "-").replace(/^-+|-+$/g, "") ||
        "PRT-001";
      const suggestedName = stem.replace(/[_-]+/g, " ").trim() || candidate.filename;
      setNewPartId(suggestedSku);
      setNewPartName(suggestedName);
      setNewPartVaultFileId(candidate.file_id);
    } else {
      setNewPartVaultFileId("");
    }
    setNewPartOpen(true);
  };

  // Scoped 3D viewport state
  const [viewportMode, setViewportMode] = useState<"schematic" | "webgl">(() =>
    isLiveServerConnected || inBrowserSample ? "webgl" : "schematic",
  );
  const [viewerPickMode, setViewerPickMode] = useState<"select" | "pick">("select");
  const [frameSignal, setFrameSignal] = useState(0);
  const [preview, setPreview] = useState<File | null>(null);
  const openFile = useRef<HTMLInputElement>(null);
  const [localModelBytes, setLocalModelBytes] = useState<Uint8Array | null>(null);
  const [localModelName, setLocalModelName] = useState<string>("");
  const [remoteModelFileId, setRemoteModelFileId] = useState<string | null>(null);
  const [remoteModelName, setRemoteModelName] = useState<string>("");
  const [manualOverrideFile, setManualOverrideFile] = useState<{
    scopeKey: string;
    fileId: string;
    filename: string;
  } | null>(null);
  const [uploadingCad, setUploadingCad] = useState(false);
  const [viewerMeta, setViewerMeta] = useState<BomcadViewerLoadDetail | null>(null);
  const [viewerError, setViewerError] = useState<string | null>(null);
  const [selectedWebglSolid, setSelectedWebglSolid] = useState<string | null>(null);
  const [selectedSolidBounds, setSelectedSolidBounds] = useState<BomcadViewerBounds | null>(null);
  const [lastPick, setLastPick] = useState<BomcadViewerPickDetail | null>(null);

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
  const [showSapCodes] = useShowSapCodes();
  const plantCols = showSapCodes
    ? { material: "Material (MATNR)", plant: "Plant (WERKS)", status: "MARC.MMSTA", rule: "T141 rule", since: "Since (MMSTD)", rev: "MARC.REVLV", orders: "Orders" }
    : { material: "Material", plant: "Plant", status: "Status", rule: "What it allows", since: "Since", rev: "Revision", orders: "Orders" };
  const [validatingOrder, setValidatingOrder] = useState(false);
  const [selectedClassIdx, setSelectedClassIdx] = useState(0);

  const pdmVaultRef = useRef<HTMLDivElement | null>(null);

  const [pendingFocusId, setPendingFocusId] = useState<string | null>(null);

  useNavHintListener(() => {
    if (consumeNavHint("bomcad.parts.focusPdm") === "1") {
      setStudioSubView("vault");
    }
    const focusId =
      consumeNavHint("bomcad.parts.focusPartId")?.trim() ||
      consumeNavHint("bomcad.parts.focusFileId")?.trim();
    if (focusId) setPendingFocusId(focusId);
  });

  // A record opened from elsewhere: a part selects itself; a drawing or model file selects
  // the part it belongs to and opens the vault.
  useEffect(() => {
    if (!pendingFocusId) return;
    const wanted = pendingFocusId.toLowerCase();
    const part = activeParts.find((p) => p.id.toLowerCase() === wanted);
    if (part) {
      setPendingFocusId(null);
      setSelectedPartId(part.id);
      setCtxSelectedPartId(part.id);
      return;
    }
    const file = engineeringFiles.find((f) =>
      [f.file_id, f.doc_number, f.filename].some((v) => (v ?? "").trim().toLowerCase() === wanted),
    );
    const ownerId = (file?.linked_entity_id ?? "").trim().toLowerCase();
    const owner = ownerId ? activeParts.find((p) => p.id.toLowerCase() === ownerId) : undefined;
    if (owner) {
      setPendingFocusId(null);
      setSelectedPartId(owner.id);
      setCtxSelectedPartId(owner.id);
      setStudioSubView("vault");
      return;
    }
    if (!itemsQuery.isLoading && !filesQuery.isLoading) setPendingFocusId(null);
  }, [
    activeParts,
    engineeringFiles,
    filesQuery.isLoading,
    itemsQuery.isLoading,
    pendingFocusId,
    setCtxSelectedPartId,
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

  const selectedPart: StagePart | null =
    activeParts.find((p) => p.id === selectedPartId) ?? activeParts[0] ?? null;

  // Reset 3D viewer state whenever activeTenant or selectedPart changes.
  const partScopeKey = `${activeTenant}::${selectedPart?.id ?? ""}`;
  useEffect(() => {
    setLocalModelBytes(null);
    setLocalModelName("");
    setRemoteModelFileId(null);
    setRemoteModelName("");
    setManualOverrideFile(null);
    setViewerMeta(null);
    setViewerError(null);
    setSelectedWebglSolid(null);
    setSelectedSolidBounds(null);
    setLastPick(null);
    setXray(false);
  }, [partScopeKey]);

  // Reset tenant-wide transient state on tenant / live mode switch
  useEffect(() => {
    setOrderBlockMsg(null);
    setOrderAllowedMsg(null);
    setValidatorTouched(false);
    setSelectedClassIdx(0);
    setViewportMode(isLiveServerConnected || inBrowserSample ? "webgl" : "schematic");
  }, [activeTenant, isLiveServerConnected]);

  // Scope `remoteModelFileId` to `(activeTenant, selectedPart.id)`.
  const partLinkedCadFile = useMemo(
    () => findCadFileForPart(selectedPart, cadFiles),
    [cadFiles, selectedPart],
  );

  useEffect(() => {
    if ((!liveAuthenticated && !inBrowserSample) || localModelBytes) return;
    if (manualOverrideFile && manualOverrideFile.scopeKey === partScopeKey) {
      if (remoteModelFileId !== manualOverrideFile.fileId) {
        setRemoteModelFileId(manualOverrideFile.fileId);
        setRemoteModelName(manualOverrideFile.filename);
        setViewerError(null);
      }
      return;
    }
    const nextFileId = partLinkedCadFile?.file_id ?? null;
    const nextFileName = partLinkedCadFile?.filename ?? "";
    if (remoteModelFileId !== nextFileId) {
      setRemoteModelFileId(nextFileId);
      setRemoteModelName(nextFileName);
      setViewerMeta(null);
      setViewerError(null);
      setSelectedWebglSolid(null);
      setSelectedSolidBounds(null);
      setLastPick(null);
      setCtxSelectedCadFileId(nextFileId);
    }
  }, [
    liveAuthenticated,
    localModelBytes,
    manualOverrideFile,
    partLinkedCadFile,
    partScopeKey,
    remoteModelFileId,
    setCtxSelectedCadFileId,
  ]);

  // Escape key closes floating selection inspector & clears isolation
  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape" && (selectedWebglSolid || lastPick)) {
        setSelectedWebglSolid(null);
        setSelectedSolidBounds(null);
        setLastPick(null);
        setXray(false);
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [lastPick, selectedWebglSolid]);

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

  const whereUsedQuery = useQuery({
    queryKey: ["item-where-used", activeTenant, selectedPart?.id],
    queryFn: () => bomcadApi.getItemWhereUsed(activeTenant, selectedPart!.id, activeCompany),
    enabled: liveAuthenticated && Boolean(selectedPart?.id) && studioSubView === "bom",
    retry: false,
  });

  const selectedPartBom = useMemo(() => {
    if (!selectedPart) return null;
    const candidates = liveBoms.filter((b) => b.parent_item_id === selectedPart.id);
    if (candidates.length === 0) return null;
    const today = todayIsoDate();
    const partRev = (selectedPart.revision ?? "").trim().toLowerCase();
    const rankBom = (b: BomRecord): number => {
      const bomRev = (b.revision ?? "").trim().toLowerCase();
      const revMatches = Boolean(partRev) && bomRev === partRev;
      const validTo = (b.valid_to ?? "").trim();
      const openNoEnd = !validTo;
      if (revMatches && openNoEnd) return 4;
      if (revMatches) return 3;
      if (openNoEnd) return 2.5;
      return validTo >= today ? 2 : 1;
    };
    let best = candidates[0];
    let bestRank = rankBom(best);
    for (let i = 1; i < candidates.length; i += 1) {
      const candidate = candidates[i];
      const candidateRank = rankBom(candidate);
      if (
        candidateRank > bestRank ||
        (candidateRank === bestRank &&
          (candidate.revision ?? "")
            .trim()
            .localeCompare((best.revision ?? "").trim(), undefined, {
              numeric: true,
              sensitivity: "base",
            }) >= 0)
      ) {
        best = candidate;
        bestRank = candidateRank;
      }
    }
    return best;
  }, [liveBoms, selectedPart]);

  const selectedPartActiveBomLines = useMemo(() => {
    if (!selectedPartBom) return [];
    const today = todayIsoDate();
    const bomFrom = (selectedPartBom.valid_from ?? "").trim();
    const refDate = bomFrom && bomFrom > today ? bomFrom : today;
    return selectedPartBom.lines.filter((line) => {
      const ext = line as BomRecord["lines"][number] & {
        effective_from?: string | null;
        effective_to?: string | null;
      };
      const to = String(ext.effective_to ?? line.valid_to ?? "").trim();
      if (to && to < refDate) return false;
      const from = String(ext.effective_from ?? line.valid_from ?? "").trim();
      if (from && from > refDate) return false;
      return true;
    });
  }, [selectedPartBom]);

  const selectedPartFiles = useMemo(() => {
    if (!selectedPart) return [];
    const lower = selectedPart.id.trim().toLowerCase();
    const cadFileLower = (selectedPart.cadFileName ?? "").trim().toLowerCase();
    return engineeringFiles.filter((f) => fileMatchesPartStrictly(f, lower, cadFileLower));
  }, [engineeringFiles, selectedPart]);

  const vaultTabCount = selectedPart ? selectedPartFiles.length : engineeringFiles.length;

  const selectedPartFitRuns = useMemo(() => {
    if (!selectedPart) return [];
    const lower = selectedPart.id.toLowerCase();
    return (fitRunsQuery.data?.runs ?? []).filter(
      (r) => (r.part_id ?? "").trim().toLowerCase() === lower,
    );
  }, [fitRunsQuery.data, selectedPart]);

  const inspectPart = useCallback(
    (part: StagePart) => {
      const partIdx = activeParts.findIndex((p) => p.id === part.id);
      const offsets = isOfflineBkq ? BKQ_SOLID_OFFSETS_MM : SOLID_OFFSETS_MM;
      const center = offsets[Math.max(0, partIdx) % offsets.length] ?? [0, 0, 0];
      const massText = formatStudioMass(part.volumeCm3, part.alloyDensityGcm3, studioUnit);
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
              { label: "Plant 1010 Milwaukee", value: "Unblocked · REVLV 01 (Drift)", mono: true, tone: "red" },
              { label: "Plant 3010 Nagoya", value: "MMSTA=02 (Spares Only) · REVLV 02", mono: true, tone: "orange" },
              { label: "Revisions", value: "Plants hold different revisions", tone: "red" },
            ],
          });
        }
      } else if (isLiveServerConnected && showHanaPlm) {
        const partDocs = livePlmDms.filter((d) => d.linkedObjectKey === part.id);
        if (partDocs.length > 0) {
          extraSections.push({
            title: "SAP DMS Documents (DRAW / DRAD)",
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
            title: `Classification (${partClass.className})`,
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
            title: "Plant Governance (MARC / T141)",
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
            ? "Blocked in a plant"
            : part.fitStatus === "in_range"
              ? "Fits"
              : part.fitStatus === "tight"
                ? "Tight fit"
                : part.fitStatus === "unverified"
                  ? "Fit not checked"
                  : "Overlaps",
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
            title: "3D Geometry & Dimensions",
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
                  { label: "Estimated Mass", value: massText, mono: true },
                ]
              : [{ label: "CAD Geometry", value: "No CAD uploaded yet" }],
          },
          {
            title: "Inventory & Costing",
            items: [
              { label: "Revision", value: formatRevDisplay(part.revision), mono: true },
              { label: "Material Alloy", value: part.material },
              { label: "Heat / MTR Lot", value: part.heatLot, mono: true },
              { label: "On Hand", value: formatOnHand(part), mono: true },
              { label: "Reserved", value: `${part.stockReserved} EA`, mono: true },
              { label: "On Order", value: `${part.stockOnOrder} EA`, mono: true },
              { label: "Standard Cost", value: formatMoney(part.unitCost), mono: true },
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
      studioUnit,
      unitDisplay,
    ],
  );

  const selectPart = (part: StagePart, openSlideInspector = false) => {
    setSelectedPartId(part.id);
    setCtxSelectedPartId(part.id);
    if (isPhoneWidth()) setRailOpen(false);
    setSelectedWebglSolid(null);
    setSelectedSolidBounds(null);
    setLastPick(null);
    if (openSlideInspector) {
      inspectPart(part);
    }
  };

  useEffect(() => {
    if (selectedPart && inspected?.id === selectedPart.id) {
      inspectPart(selectedPart);
    }
  }, [inspected?.id, inspectPart, selectedPart]);

  const handleCadSync = async () => {
    if (!canEditEng) return;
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
          title: "Workspace connection required",
          detail: "Connect to your workspace to sync local CAD folders.",
        });
      }
    } finally {
      setSyncing(false);
    }
  };

  const handleCreateNewPart = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!canEditEng) return;
    const sku = newPartId.trim();
    const name = newPartName.trim();
    if (!sku || !name) {
      pushToast({ tone: "warn", title: "Part number and name are required" });
      return;
    }
    if (!isLiveServerConnected) {
      pushToast({
        tone: "info",
        title: `Preview mode: ${sku}`,
        detail: "Connect to your workspace to save new parts.",
      });
      setNewPartOpen(false);
      return;
    }
    setCreatingPart(true);
    try {
      const linkedVaultFile = newPartVaultFileId
        ? engineeringFiles.find((f) => f.file_id === newPartVaultFileId) ?? null
        : null;
      const payload: ItemRecord = {
        id: sku,
        company: activeCompany,
        sku,
        name,
        description: newPartAlloy.trim() || undefined,
        kind: newPartKind,
        base_unit: "ea",
        standard_unit_cost_6dp: (Number(newPartCost) || 0).toFixed(6),
        default_sell_price: "0.00",
        ...(linkedVaultFile
          ? {
              cad_file: linkedVaultFile.file_id,
              ...(linkedVaultFile.sha256 ? { cad_digest: linkedVaultFile.sha256 } : {}),
            }
          : {}),
        ...(newPartAlloy.trim()
          ? {
              uom_conversions: [
                {
                  from_unit: "ea",
                  to_unit: "ea",
                  factor: "1",
                  alloy: newPartAlloy.trim(),
                },
              ],
            }
          : {}),
      };
      await bomcadApi.createMaster(
        activeTenant,
        "items",
        payload as unknown as Record<string, unknown>,
      );
      await Promise.all([
        queryClient.invalidateQueries({ queryKey: ["master", activeTenant, "items"] }),
        queryClient.invalidateQueries({ queryKey: ["tenant-files", activeTenant] }),
      ]);
      setSelectedPartId(sku);
      setCtxSelectedPartId(sku);
      setNewPartOpen(false);
      setNewPartId("");
      setNewPartName("");
      setNewPartVaultFileId("");
      pushToast({
        tone: "ok",
        title: `Created part ${sku}`,
        detail: linkedVaultFile ? `${name} · linked to ${linkedVaultFile.filename}` : name,
      });
    } catch (err) {
      reportApiError(`Create part ${sku}`, err);
    } finally {
      setCreatingPart(false);
    }
  };

  const handleUploadCadFile = async (file: File | null) => {
    if (!file) return;
    if (inBrowserSample) {
      setPreview(file);
      return;
    }
    if (isLiveServerConnected && !canEditEng) return;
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
      setViewportMode("webgl");
      setStudioSubView("3d");
      pushToast({
        tone: "ok",
        title: `Loaded ${filename} in 3D viewer`,
        detail: liveAuthenticated
          ? "Previewing locally while saving a verified copy to your file vault."
          : "Previewing locally in the 3D viewport.",
      });
    }

    if (!isLiveServerConnected) {
      if (needsServerConversion) {
        pushToast({
          tone: "info",
          title: `${filename} requires workspace conversion`,
          detail: "Connect to your workspace to convert STEP, 3MF, glTF, and OBJ models for 3D viewing.",
        });
      } else if (!isDirect) {
        pushToast({
          tone: "info",
          title: `Selected ${filename} (offline preview)`,
          detail: "Connect to your workspace to save drawings to the vault.",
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
        mime_type:
          file.type || (filename.toLowerCase().endsWith(".pdf") ? "application/pdf" : "application/octet-stream"),
        content_base64: b64,
        linked_entity_kind: filename.toLowerCase().endsWith(".pdf") ? "drawing" : "item",
        linked_entity_id: selectedPart?.id || undefined,
        pdm_state: "in_work",
      });

      await queryClient.invalidateQueries({ queryKey: ["tenant-files", activeTenant] });

      if (needsServerConversion) {
        setLocalModelBytes(null);
        setLocalModelName("");
        setRemoteModelFileId(uploaded.file_id);
        setRemoteModelName(uploaded.filename);
        setManualOverrideFile({
          scopeKey: partScopeKey,
          fileId: uploaded.file_id,
          filename: uploaded.filename,
        });
        setCtxSelectedCadFileId(uploaded.file_id);
        setViewportMode("webgl");
        setStudioSubView("3d");
        pushToast({
          tone: "ok",
          title: `Uploaded ${uploaded.filename}`,
          detail: "Preparing 3D CAD geometry for interactive viewing…",
        });
      } else if (isDirect) {
        setRemoteModelFileId(uploaded.file_id);
        setRemoteModelName(uploaded.filename);
        setManualOverrideFile({
          scopeKey: partScopeKey,
          fileId: uploaded.file_id,
          filename: uploaded.filename,
        });
        setCtxSelectedCadFileId(uploaded.file_id);
      } else {
        pushToast({
          tone: "ok",
          title: `Saved ${uploaded.filename} to PDM Vault`,
          detail: `${(uploaded.size_bytes / 1024).toFixed(1)} KB · In work.`,
        });
      }
    } catch (err) {
      const formatted = formatApiError(err);
      setViewerError(formatted.message);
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
    setManualOverrideFile({
      scopeKey: partScopeKey,
      fileId: file.file_id,
      filename: file.filename,
    });
    setCtxSelectedCadFileId(file.file_id);
    setViewportMode("webgl");
    setStudioSubView("3d");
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
      const dims = boundsDimensionsMm(detail.bounds);
      if (dims && selectedPart?.id) {
        const key = `${activeTenant}:${selectedPart.id}`;
        setMeasuredObbByPart((prev) => {
          const cur = prev[key];
          if (cur && Math.abs(cur[0] - dims[0]) < 0.01 && Math.abs(cur[1] - dims[1]) < 0.01 && Math.abs(cur[2] - dims[2]) < 0.01) {
            return prev;
          }
          return { ...prev, [key]: dims };
        });
      }
    },
    [activeTenant, selectedPart?.id],
  );

  const handleViewerPick = useCallback((detail: BomcadViewerPickDetail) => {
    setLastPick(detail);
    if (detail.solid) {
      setSelectedWebglSolid(detail.solid);
    }
  }, []);

  const handleValidatePlantOrder = async () => {
    const mat = validatorMaterial.trim() || (isOfflineBkq ? BKQ_PLANT_GOVERNANCE.material : "MAT-001");
    const plt = validatorPlant.trim() || (isOfflineBkq ? "2010" : hanaMeta.plants[0] || "1000");
    if (isLiveServerConnected && !liveAuthenticated) {
      pushToast({
        tone: "info",
        title: "Sign in required",
        detail: "Sign in to validate plant material release status.",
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
        setOrderAllowedMsg(
          warnings.length > 0
            ? `${mat} can be ordered in plant ${plt}, with warnings: ${warnings.join("; ")}`
            : `${mat} can be ordered in plant ${plt}.`,
        );
      } else {
        setOrderBlockMsg(
          `${mat} is blocked for purchasing and production in plant ${plt} since 2026-05-01${showSapCodes ? " (MARC.MMSTA 04, T141)" : ""}.`,
        );
      }
    } catch (err) {
      const formatted = formatApiError(err);
      setOrderBlockMsg(formatted.message);
      reportApiError(`Check an order for ${mat} in plant ${plt}`, err);
    } finally {
      setValidatingOrder(false);
    }
  };

  const handleCheckoutActiveCad = async () => {
    const targetFile =
      (remoteModelFileId ? engineeringFiles.find((f) => f.file_id === remoteModelFileId) : undefined) ??
      partLinkedCadFile ??
      selectedPartFiles[0];
    if (!targetFile) {
      setStudioSubView("vault");
      return;
    }
    if (!canEditEng) {
      pushToast({ tone: "warn", title: "Engineering edit permission required to check out revisions" });
      return;
    }
    if (targetFile.checked_out_by || (targetFile.pdm_state ?? "").toLowerCase() === "released") {
      setStudioSubView("vault");
      return;
    }
    setCheckingOutLinked(true);
    try {
      await bomcadApi.checkoutFile(activeTenant, targetFile.file_id, { company: activeCompany });
      await queryClient.invalidateQueries({ queryKey: ["tenant-files", activeTenant] });
      pushToast({
        tone: "ok",
        title: `Checked out ${targetFile.filename}`,
        detail: `${formatRevDisplay(targetFile.revision)} locked for editing.`,
      });
    } catch (err) {
      reportApiError(`Check out ${targetFile.filename}`, err);
    } finally {
      setCheckingOutLinked(false);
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

  // HANA PLM derived display datasets.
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
  const hasActive3dScene = viewportMode === "webgl" ? hasLoaded3dModel : activeParts.length > 0;
  const loadedModelDims = useMemo(() => boundsDimensionsMm(viewerMeta?.bounds), [viewerMeta?.bounds]);
  const selectedSolidDims = useMemo(
    () => boundsDimensionsMm(selectedSolidBounds ?? undefined),
    [selectedSolidBounds],
  );
  const activeDimsMm = selectedSolidDims ?? loadedModelDims ?? selectedPart?.obbMm ?? null;
  const loadedSolids = viewerMeta?.solids ?? [];
  const treeSolids = useMemo(
    () => formatSolidsForTree(loadedSolids, selectedPart?.id),
    [loadedSolids, selectedPart?.id],
  );
  const selectedSolidDisplayName = useMemo(() => {
    if (!selectedWebglSolid) return null;
    return (
      treeSolids.find((s) => s.raw === selectedWebglSolid)?.label ??
      cleanSolidDisplayName(selectedWebglSolid, selectedPart?.id)
    );
  }, [selectedPart?.id, selectedWebglSolid, treeSolids]);
  const floatingInspectorOpen = Boolean(selectedWebglSolid || lastPick);

  const activeLinkedFile = useMemo(
    () =>
      (remoteModelFileId
        ? engineeringFiles.find((f) => f.file_id === remoteModelFileId)
        : undefined) ?? partLinkedCadFile,
    [engineeringFiles, partLinkedCadFile, remoteModelFileId],
  );

  const selectedPartSignal = useMemo(() => {
    if (!selectedPart) return { cls: "neutral", label: "No part" };
    const partItemStatus = (
      (selectedPart as { itemStatus?: string }).itemStatus ?? ""
    ).toLowerCase();
    const isPartUnreleased =
      partItemStatus.includes("draft") ||
      partItemStatus.includes("in_work") ||
      partItemStatus.includes("block");
    if (selectedPart.fitStatus === "interference") return { cls: "err", label: "Interference" };
    if (activeLinkedFile?.pdm_state) {
      const k = activeLinkedFile.pdm_state.toLowerCase();
      if (k === "released") return { cls: "ok", label: "Released" };
      if (k === "obsolete") return { cls: "err", label: "Obsolete" };
      if (k.includes("pending") || k.includes("review")) {
        return { cls: "run", label: formatPdmState(activeLinkedFile.pdm_state) };
      }
      if (!isPartUnreleased && selectedPart.revision) {
        return { cls: "ok", label: "Released" };
      }
      return { cls: "warn", label: formatPdmState(activeLinkedFile.pdm_state) };
    }
    if (selectedPart.fitStatus === "tight") return { cls: "warn", label: "Tight clearance" };
    if (selectedPart.fitStatus === "in_range") return { cls: "ok", label: "Fits its assembly" };
    if (!isPartUnreleased && selectedPart.revision) return { cls: "ok", label: "Released" };
    return { cls: "neutral", label: "In work" };
  }, [activeLinkedFile?.pdm_state, selectedPart]);

  const handleHandoff = (dest: "eng.cnc" | "eng.fit" | "eng.materials" | "eng.eco") => {
    if (selectedPart?.id) setCtxSelectedPartId(selectedPart.id);
    if (remoteModelFileId) setCtxSelectedCadFileId(remoteModelFileId);
    navigate(dest);
  };

  // Pick measurements for Floating Inspector
  const pickMeasurements = useMemo(() => {
    if (!lastPick) return null;
    const pick = lastPick.pick;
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
    const lengthMm =
      typeof pick?.length === "number" && Number.isFinite(pick.length)
        ? pick.length
        : typeof pick?.circumference === "number" && Number.isFinite(pick.circumference)
          ? pick.circumference
          : null;
    const areaMm2 = typeof pick?.area === "number" && Number.isFinite(pick.area) ? pick.area : null;
    const features = Array.isArray(lastPick.features)
      ? lastPick.features.map(formatFeatureName).filter(Boolean)
      : [];
    return {
      kindLabel: formatPickKindLabel(pick?.kind),
      diameterMm,
      lengthMm,
      areaMm2,
      features,
    };
  }, [lastPick]);

  const schematicSvgStage = (
    <div
      style={{
        flex: 1,
        width: "100%",
        height: "100%",
        minHeight: 360,
        display: "flex",
        alignItems: "center",
        justifyContent: "center",
        cursor: dragging ? "grabbing" : "grab",
        userSelect: "none",
      }}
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
    >
      <svg
        viewBox="0 0 660 380"
        style={{ width: "100%", height: "100%", maxHeight: 460, display: "block" }}
        aria-label="Interactive 3D solid viewport"
      >
        <g stroke="var(--line-control)" strokeOpacity="0.4" strokeWidth="1">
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
                selectPart(part, true);
                setSelectedWebglSolid(part.id);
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
                    stroke="var(--accent)"
                    strokeDasharray="4 3"
                    strokeWidth="1.2"
                    strokeOpacity="0.65"
                  />
                ))}
              {faces.map((f, idx) => (
                <polygon
                  key={idx}
                  points={f.points}
                  fill={part.colorHex}
                  fillOpacity={xray ? 0.24 : 0.72 + f.shade * 0.2}
                  stroke={isSelected ? "var(--select-ink)" : "var(--ink-primary)"}
                  strokeWidth={isSelected ? 2.1 : 1}
                  strokeOpacity={isSelected ? 1 : 0.4}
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
                    fill="var(--bg-elevated)"
                    stroke={isSelected ? "var(--select-ink)" : "var(--line-control)"}
                    strokeWidth={isSelected ? 1.5 : 1}
                  />
                  <text
                    x="0"
                    y="-11"
                    textAnchor="middle"
                    fontSize="9.5"
                    fontFamily="var(--font-mono)"
                    fill="var(--ink-primary)"
                  >
                    {part.id} · {part.stockOnHand} EA
                  </text>
                </g>
              )}
            </g>
          );
        })}
      </svg>
    </div>
  );

  const hanaPlmSection = showHanaPlm ? (
    <div
      data-testid="hana-plm-panel"
      style={{
        display: "flex",
        flexDirection: "column",
        gap: "var(--gap-md)",
        padding: "16px 20px 24px",
        borderTop: "1px solid var(--line-default)",
        background: "var(--bg-ground)",
      }}
    >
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
              {isLiveServerConnected && hanaPlmQuery.isLoading ? "Loading…" : "RL Released vs IA Blocked"}
            </span>
          </div>
          {displayedDmsDocs.length === 0 ? (
            <div className="card-body" style={{ fontSize: "var(--fs-sm)", color: "var(--ink-secondary)" }}>
              No SAP DMS documents (DRAW/DRAD) imported in this snapshot.
            </div>
          ) : (
            <div className="table-wrap">
              <table className="data-table stack-on-phone">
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
                            label: doc.supplierReleasable ? `${doc.dokst} Released` : `${doc.dokst} Draft Blocked`,
                            tone: doc.supplierReleasable ? "green" : "red",
                          },
                          deepLink: `bomcad://${activeTenant}/engineering/parts/dms/${doc.doknr}/${doc.dokvr}`,
                          hanaLineageRef: { entity: "dms_document", id: doc.doknr },
                          sapLineage: isOfflineBkq
                            ? {
                                sourceTable: "DRAW / DRAD / DRAT",
                                sapKey: `${doc.dokar} / ${doc.doknr} / v${doc.dokvr} (${doc.dokst})`,
                                mandt: "100",
                                zzExtensions: {
                                  LINKED_OBJECT: doc.linkedObject,
                                  SUPPLIER_PACKET: doc.supplierReleasable ? "ALLOWED (RL)" : "BLOCKED (IA)",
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
                        <div className="mono cell-focal">{doc.doknr}</div>
                        <div className="cell-muted" style={{ fontSize: "var(--fs-xs)" }}>{doc.label}</div>
                      </td>
                      <td data-label="Ver" className="mono">v{doc.dokvr}</td>
                      <td data-label="Status">
                        <span className={`badge ${doc.dokst === "RL" ? "badge-green" : "badge-red"} mono`}>
                          {doc.dokst}
                        </span>
                      </td>
                      <td data-label="Supplier Packet">
                        {doc.supplierReleasable ? (
                          <span className="status-signal ok">
                            <span className="dot" />
                            <span>Releasable</span>
                          </span>
                        ) : (
                          <span className="status-signal err">
                            <span className="dot" />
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
                style={{ width: 170, fontSize: "var(--fs-xs)" }}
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
              <span style={{ fontSize: "var(--fs-sm)", color: "var(--ink-secondary)" }}>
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

      {/* Plant Status Validator (mounted when HANA active) & Cross-Plant REVLV Drift */}
      <div className="card" data-testid="hana-plant-governance-card">
        <div className="card-header">
          <div>
            <h2 className="card-title">
              <ShieldAlert size={14} style={{ color: "var(--err-ink)" }} />
              <span>
                {showSapCodes ? "Plant status (MARC.MMSTA) and revisions (REVLV)" : "Plant status and revisions"}
                {validatorMaterial ? ` · ${validatorMaterial}` : ""}
              </span>
            </h2>
            {showSapCodes && (
              <div style={{ fontSize: "var(--fs-xs)", color: "var(--ink-muted)", marginTop: 2 }}>
                {isOfflineBkq
                  ? `MARA.MSTAE ${BKQ_PLANT_GOVERNANCE.maraMstae}`
                  : `${hanaMeta.sid || "HANA"} · client ${hanaMeta.mandt || "—"}`}
              </div>
            )}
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
                  : `Check a ${validatorOrderType === "PO" ? "purchase order" : validatorOrderType === "WO" ? "work order" : "sales order"} in plant ${validatorPlant || "—"}`}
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
              <AlertTriangle size={16} style={{ color: "var(--err-ink)", flexShrink: 0 }} />
              <span>
                {showSapCodes && <strong className="mono">{finding.code}: </strong>}
                {finding.message}
              </span>
            </div>
          ))}

          {orderBlockMsg && (
            <div className="banner banner-error" data-testid="mmsta-fail-closed-banner">
              <Ban size={15} style={{ color: "var(--err-ink)", flexShrink: 0 }} />
              <span className="mono">{orderBlockMsg}</span>
            </div>
          )}

          {orderAllowedMsg && (
            <div className="banner banner-ok" data-testid="mmsta-allowed-banner">
              <CheckCircle2 size={15} style={{ color: "var(--ok-ink)", flexShrink: 0 }} />
              <span className="mono">{orderAllowedMsg}</span>
            </div>
          )}

          {displayedPlantStatuses.length === 0 ? (
            <div style={{ fontSize: "var(--fs-sm)", color: "var(--ink-secondary)" }}>
              No plant holds a status for this part. Enter a material and plant above to check an order.
            </div>
          ) : (
            <div className="table-wrap">
              <table className="data-table stack-on-phone">
                <thead>
                  <tr>
                    {isLiveServerConnected && <th>{plantCols.material}</th>}
                    <th>{plantCols.plant}</th>
                    <th>{plantCols.status}</th>
                    <th>{plantCols.rule}</th>
                    <th>{plantCols.since}</th>
                    <th>{plantCols.rev}</th>
                    <th>{plantCols.orders}</th>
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
                          selectPart(matchedPart, true);
                        }
                      }}
                    >
                      {isLiveServerConnected && (
                        <td className="mono cell-focal">{pl.matnr}</td>
                      )}
                      <td data-label={plantCols.plant} className="mono cell-focal">{pl.werks}</td>
                      <td data-label={plantCols.status} className="mono">{pl.mmsta || "—"}</td>
                      <td data-label={plantCols.rule}>{pl.t141Text}</td>
                      <td data-label={plantCols.since} className="mono">{pl.mmstd}</td>
                      <td data-label={plantCols.rev} className="mono">{formatRevDisplay(pl.revlv === "—" ? null : pl.revlv)}</td>
                      <td data-label={plantCols.orders}>
                        {pl.orderAllowed ? (
                          <span className="status-signal warn">
                            <span className="dot" />
                            <span>{isOfflineBkq ? "Allowed, on an older revision" : "Allowed"}</span>
                          </span>
                        ) : (
                          <span className="status-signal err">
                            <span className="dot" />
                            <span>Blocked</span>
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
      </div>

      {isLiveServerConnected && livePlmQmel.length > 0 && (
        <div className="card" data-testid="hana-qmel-card">
          <div className="card-header">
            <h2 className="card-title">
              <AlertTriangle size={14} style={{ color: "var(--warn-ink)" }} />
              <span>SAP Quality Notifications (QMEL / QMFE)</span>
            </h2>
            <span className="badge badge-orange mono">{countOf(livePlmQmel.length, "notification")}</span>
          </div>
          <div className="table-wrap">
            <table className="data-table stack-on-phone">
              <thead>
                <tr>
                  <th>Notification</th>
                  <th>Type</th>
                  <th>Material</th>
                  <th>Plant</th>
                  <th>Description</th>
                  <th>Priority / Status</th>
                </tr>
              </thead>
              <tbody>
                {livePlmQmel.map((q) => (
                  <tr key={q.qmnum}>
                    <td className="mono cell-focal">{q.qmnum}</td>
                    <td data-label="Type" className="mono">{q.qmart}</td>
                    <td data-label="Material" className="mono">{q.matnr}</td>
                    <td data-label="Plant" className="mono">{q.werks}</td>
                    <td data-label="Description">{q.description}</td>
                    <td data-label="Priority / Status" className="mono">
                      {q.priority !== "—" ? `P${q.priority} · ` : ""}
                      {q.status}
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        </div>
      )}
    </div>
  ) : null;

  return (
    <div className="studio-workspace" data-testid="parts-3d-studio">
      {/* Part identity and actions on top, view tabs below */}
      <header className="studio-bar">
        <div className="studio-bar-row">
          <div className="studio-bar-left">
            <button
              type="button"
              className="icon-btn"
              title={railShown ? "Hide part list" : "Show part list"}
              aria-label={railShown ? "Hide part list" : "Show part list"}
              aria-expanded={railShown}
              data-testid="studio-toggle-rail-btn"
              onClick={() => setRailOpen(!railShown)}
            >
              <ListTree size={15} />
            </button>

            <div className="studio-identity">
              <h1 className="studio-part-title" title={selectedPart ? selectedPart.id : "Parts & 3D"}>
                {selectedPart ? selectedPart.id : "Parts & 3D"}
              </h1>
              {selectedPart && (
                <>
                  <span className={`status-signal studio-part-status ${selectedPartSignal.cls}`}>
                    <span className="dot" />
                    <span>{selectedPartSignal.label}</span>
                  </span>
                  <span className="studio-part-caption" title={selectedPart.name}>
                    {selectedPart.name}
                    {selectedPart.revision ? ` · Rev ${selectedPart.revision}` : ""}
                  </span>
                </>
              )}
            </div>
          </div>

          <div className="studio-bar-right">
            {inBrowserSample && <>
              <button type="button" className="btn btn-primary" onClick={() => openFile.current?.click()}>
                Open model
              </button>
              <input type="file" ref={openFile} accept={previewFormats} aria-label="Open a model on this device" hidden
                onChange={event => {
                  setPreview(event.target.files?.[0] ?? null);
                  event.currentTarget.value = "";
                }} />
              {preview && <ModelPreview file={preview} theme={theme} onClose={() => setPreview(null)} />}
            </>}
            {!inBrowserSample && (!isLiveServerConnected || canEditEng) && (
              <label
                className="btn studio-action"
                style={{ cursor: uploadingCad ? "wait" : "pointer" }}
                title="Upload 3D file (STEP, 3MF, glTF/GLB, STL, or OBJ) or 2D PDF"
                aria-label="Upload 3D file"
              >
                <Upload size={13} />
                <span className="studio-action-label">{uploadingCad ? "Uploading…" : "Upload 3D File"}</span>
                <input
                  type="file"
                  data-testid="cad-file-upload-input"
                  accept={CAD_AND_DRAWING_FILE_ACCEPT}
                  hidden
                  disabled={uploadingCad}
                  onChange={(e) => {
                    const f = e.target.files?.[0] ?? null;
                    void handleUploadCadFile(f);
                    e.currentTarget.value = "";
                  }}
                />
              </label>
            )}
            {canEditEng && (
              <button
                type="button"
                className="btn studio-action"
                data-testid="studio-new-part-btn"
                title="New part"
                aria-label="New part"
                onClick={() => {
                  setNewPartVaultFileId("");
                  setNewPartOpen(true);
                }}
              >
                <Plus size={13} />
                <span className="studio-action-label">New Part</span>
              </button>
            )}
            {!inBrowserSample && (
            <RowActionMenu
              menuLabel="More studio actions"
              overflow={[
                ...(canEditEng
                  ? [
                      {
                        label: "Sync local CAD folder",
                        onClick: () => setSyncModalOpen(true),
                        testId: "open-sync-folder-modal-btn",
                      },
                    ]
                  : []),
                {
                  label: "Cost in CNC & 3D Print",
                  onClick: () => handleHandoff("eng.cnc"),
                },
                {
                  label: "Open Materials & BOM",
                  onClick: () => handleHandoff("eng.materials"),
                },
                {
                  label: "Open Fit & Checks",
                  onClick: () => handleHandoff("eng.fit"),
                },
                {
                  label: "Start ECO for part",
                  onClick: () => handleHandoff("eng.eco"),
                },
                {
                  label: viewportMode === "schematic" ? "Show 3D view" : "Show schematic view",
                  dividerBefore: true,
                  onClick: () => setViewportMode((m) => (m === "webgl" ? "schematic" : "webgl")),
                },
                {
                  label: showBilletObb ? "Hide billet envelope" : "Show billet envelope",
                  onClick: () => setShowBilletObb((v) => !v),
                },
                {
                  label: showStockOverlay ? "Hide stock callouts" : "Show stock callouts",
                  onClick: () => setShowStockOverlay((v) => !v),
                },
              ]}
            />
            )}
          </div>
        </div>

        <div className="studio-tabs-row">
          <div className="studio-tabs-inline" role="tablist" aria-label="Parts & 3D views">
            <button
              type="button"
              role="tab"
              aria-selected={studioSubView === "3d"}
              className={`studio-tab${studioSubView === "3d" ? " active" : ""}`}
              data-testid="studio-tab-3d"
              onClick={() => setStudioSubView("3d")}
            >
              3D Model
            </button>
            <button
              type="button"
              role="tab"
              aria-selected={studioSubView === "bom"}
              className={`studio-tab${studioSubView === "bom" ? " active" : ""}`}
              data-testid="studio-tab-bom"
              onClick={() => setStudioSubView("bom")}
            >
              <span>BOM</span>
              {selectedPartBom && (
                <span className="tab-count">{selectedPartActiveBomLines.length}</span>
              )}
            </button>
            {!inBrowserSample && (<>
            <button
              type="button"
              role="tab"
              aria-selected={studioSubView === "vault"}
              className={`studio-tab${studioSubView === "vault" ? " active" : ""}`}
              data-testid="studio-tab-vault"
              onClick={() => setStudioSubView("vault")}
            >
              <span>Drawings &amp; Vault</span>
              {vaultTabCount > 0 && (
                <span className="tab-count">{vaultTabCount}</span>
              )}
            </button>
            <button
              type="button"
              role="tab"
              aria-selected={studioSubView === "fit"}
              className={`studio-tab${studioSubView === "fit" ? " active" : ""}`}
              data-testid="studio-tab-fit"
              onClick={() => setStudioSubView("fit")}
            >
              <span>Fit Checks</span>
              {selectedPartFitRuns.length > 0 && (
                <span className="tab-count">{selectedPartFitRuns.length}</span>
              )}
            </button>
            </>)}
          </div>
        </div>
      </header>

      {/* Main Split: Collapsible Left Part Rail + Edge-to-Edge Studio Viewport */}
      <div className="studio-split">
        {railShown && (
          <button
            type="button"
            className="part-rail-scrim"
            aria-label="Close part list"
            onClick={() => setRailOpen(false)}
          />
        )}
        <aside
          className={`part-rail${railShown ? "" : " collapsed"}`}
          aria-label="Parts and solids tree"
          data-testid="studio-part-rail"
        >
          <div className="part-rail-head">
            <input
              className="part-rail-search"
              type="text"
              placeholder="Filter parts"
              aria-label="Filter parts"
              value={partSearch}
              onChange={(e) => setPartSearch(e.target.value)}
            />
          </div>
          <div className="part-rail-list">
            {isLiveServerConnected && itemsQuery.isLoading ? (
              <div style={{ padding: "10px 8px", fontSize: "var(--fs-xs)", color: "var(--ink-muted)" }}>
                Loading parts…
              </div>
            ) : filteredRailParts.length === 0 ? (
              <div
                style={{
                  padding: "10px 8px",
                  fontSize: "var(--fs-xs)",
                  color: "var(--ink-muted)",
                  display: "flex",
                  flexDirection: "column",
                  gap: 8,
                }}
              >
                <span>{activeParts.length === 0 ? "No parts yet." : "No matching parts."}</span>
                {isLiveServerConnected &&
                  activeParts.length === 0 &&
                  engineeringFiles.length > 0 &&
                  canEditEng && (
                    <button
                      type="button"
                      className="btn btn-primary"
                      style={{ fontSize: "var(--fs-xs)", padding: "5px 8px", justifyContent: "center" }}
                      data-testid="rail-create-part-from-vault-btn"
                      onClick={() => openNewPartFromVaultFile(cadFiles[0] ?? engineeringFiles[0])}
                    >
                      <Plus size={12} />
                      <span>Create Part from Vault Model</span>
                    </button>
                  )}
              </div>
            ) : (
              filteredRailParts.map((part) => {
                const isActive = selectedPart?.id === part.id;
                const isAssemblyFocused = isActive && !selectedWebglSolid;
                const showSolids = isActive && treeSolids.length > 0;
                return (
                  <React.Fragment key={part.id}>
                    <button
                      type="button"
                      className={`rail-part${isAssemblyFocused ? " active-only" : ""}`}
                      style={{ alignItems: "flex-start" }}
                      data-testid={`rail-part-${part.id}`}
                      onClick={() => selectPart(part)}
                    >
                      <span
                        style={{
                          width: 12,
                          marginTop: 3,
                          display: "inline-flex",
                          alignItems: "center",
                          justifyContent: "center",
                          color: "var(--ink-muted)",
                          flexShrink: 0,
                        }}
                      >
                        {showSolids ? <ChevronDown size={11} /> : isActive ? <ChevronRight size={11} /> : null}
                      </span>
                      {part.category === "Assembly" ? (
                        <Layers
                          size={14}
                          aria-hidden="true"
                          style={{
                            flexShrink: 0,
                            marginTop: 2,
                            color: isActive ? "var(--accent-ink)" : "var(--ink-muted)",
                          }}
                        />
                      ) : (
                        <Box
                          size={14}
                          aria-hidden="true"
                          style={{
                            flexShrink: 0,
                            marginTop: 2,
                            color: isActive ? "var(--accent-ink)" : "var(--ink-muted)",
                          }}
                        />
                      )}
                      <span className="rail-part-meta">
                        <div className="rail-part-top">
                          <span className="rail-part-code mono">{part.id}</span>
                          <span className="rail-part-rev mono">{formatRevDisplay(part.revision)}</span>
                        </div>
                        <div
                          className="rail-part-sub"
                          title={part.name}
                          style={{
                            whiteSpace: "normal",
                            display: "-webkit-box",
                            WebkitLineClamp: 2,
                            WebkitBoxOrient: "vertical",
                            overflow: "hidden",
                            lineHeight: 1.35,
                            marginTop: 1,
                          }}
                        >
                          {part.name}
                        </div>
                      </span>
                    </button>

                    {showSolids && (
                      <div className="solids-tree" data-testid="studio-solids-tree">
                        {treeSolids.map((solid, sIdx) => {
                          const isSolidSelected = selectedWebglSolid === solid.raw;
                          return (
                            <button
                              key={`${solid.raw}-${sIdx}`}
                              type="button"
                              className={`solid-row${isSolidSelected ? " selected" : ""}`}
                              title={solid.raw}
                              data-testid={`studio-solid-row-${solid.raw}`}
                              onClick={() => {
                                setSelectedWebglSolid(isSolidSelected ? null : solid.raw);
                                if (isSolidSelected) {
                                  setSelectedSolidBounds(null);
                                  setLastPick(null);
                                }
                              }}
                            >
                              <Box
                                size={12}
                                aria-hidden="true"
                                style={{
                                  flexShrink: 0,
                                  color: isSolidSelected ? "var(--select-ink)" : "var(--ink-muted)",
                                }}
                              />
                              <span
                                style={{
                                  overflow: "hidden",
                                  textOverflow: "ellipsis",
                                  whiteSpace: "nowrap",
                                }}
                              >
                                {solid.label}
                              </span>
                            </button>
                          );
                        })}
                      </div>
                    )}
                  </React.Fragment>
                );
              })
            )}
          </div>
        </aside>

        {/* Right Primary Studio Surface */}
        {studioSubView === "3d" ? (
          <div
            style={{
              flex: 1,
              minWidth: 0,
              minHeight: 0,
              display: "flex",
              flexDirection: "column",
              overflowY: showHanaPlm ? "auto" : "hidden",
            }}
          >
            <section
              className="viewport-stage"
              data-testid="studio-viewport-stage"
              style={showHanaPlm ? { minHeight: 420, flexShrink: 0 } : undefined}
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
            >
              {/* Top-Right Unit & Bounds Floating Pill (hidden when no 3D scene is loaded) */}
              {hasActive3dScene && (
                <div className={`canvas-top-right${floatingInspectorOpen ? " shifted" : ""}`}>
                  <div className="canvas-pill" data-testid="studio-bounds-pill">
                    {!floatingInspectorOpen && activeDimsMm && (
                      <>
                        <span className="num mono">
                          {formatStudioDims(activeDimsMm, studioUnit)}
                        </span>
                        <span className="pill-sep" />
                      </>
                    )}
                    <button
                      type="button"
                      className={`pill-mini-btn${studioUnit === "in" ? " active" : ""}`}
                      data-testid="studio-unit-in-btn"
                      style={
                        studioUnit === "in"
                          ? {
                              background: "var(--bg-elevated)",
                              color: "var(--ink-primary)",
                              border: "1px solid var(--line-control)",
                              boxShadow: "var(--shadow-btn)",
                            }
                          : { border: "1px solid transparent" }
                      }
                      onClick={() => setUnitDisplay("in")}
                    >
                      in
                    </button>
                    <button
                      type="button"
                      className={`pill-mini-btn${studioUnit === "mm" ? " active" : ""}`}
                      data-testid="studio-unit-mm-btn"
                      style={
                        studioUnit === "mm"
                          ? {
                              background: "var(--bg-elevated)",
                              color: "var(--ink-primary)",
                              border: "1px solid var(--line-control)",
                              boxShadow: "var(--shadow-btn)",
                            }
                          : { border: "1px solid transparent" }
                      }
                      onClick={() => setUnitDisplay("mm")}
                    >
                      mm
                    </button>
                  </div>
                </div>
              )}

              {viewerError && (
                <div className={`banner banner-error stage-banner${floatingInspectorOpen ? " shifted" : ""}`}>
                  <AlertTriangle size={14} style={{ color: "var(--err-ink)", flexShrink: 0 }} />
                  <span>{viewerError}</span>
                </div>
              )}

              {/* Blank-slate prompt when 3D model is rendered before any Part exists */}
              {isLiveServerConnected &&
                activeParts.length === 0 &&
                engineeringFiles.length > 0 &&
                hasLoaded3dModel &&
                canEditEng && (
                  <div
                    className="banner banner-info stage-banner"
                    data-testid="create-part-from-vault-banner"
                    style={{ maxWidth: 460, display: "flex", alignItems: "center", gap: 10 }}
                  >
                    <span style={{ fontSize: "var(--fs-xs)" }}>
                      Vault model <strong className="mono">{(cadFiles[0] ?? engineeringFiles[0]).filename}</strong> uploaded with no parts yet.
                    </span>
                    <button
                      type="button"
                      className="btn btn-primary"
                      style={{ flexShrink: 0, padding: "4px 10px", fontSize: "var(--fs-xs)" }}
                      data-testid="create-part-from-vault-btn"
                      onClick={() => openNewPartFromVaultFile(cadFiles[0] ?? engineeringFiles[0])}
                    >
                      <Plus size={12} />
                      <span>Create Part from Vault Model</span>
                    </button>
                  </div>
                )}

              {/* Edge-to-Edge 3D WebGL Canvas OR Clean Dropzone OR Schematic Fallback */}
              {viewportMode === "webgl" && hasLoaded3dModel ? (
                <div
                  style={{ flex: 1, minHeight: 0, width: "100%", height: "100%" }}
                  data-testid="webgl-3d-stage-card"
                >
                  <BomcadViewer3D
                    key={`${partScopeKey}:${remoteModelFileId ?? localModelName ?? "empty"}`}
                    src={
                      !localModelBytes && remoteModelFileId
                        ? inBrowserSample ? "../viewer/pump-mount.mesh" : bomcadApi.getCadModelUrl(activeTenant, remoteModelFileId)
                        : undefined
                    }
                    bytes={localModelBytes}
                    fileName={localModelName || remoteModelName || undefined}
                    mode={viewerPickMode}
                    theme={theme}
                    selectedSolid={selectedWebglSolid}
                    xray={xray}
                    hideBuiltinToolbar
                    transparent
                    frameSignal={frameSignal}
                    height="100%"
                    fallback={schematicSvgStage}
                    onLoad={handleViewerLoad}
                    onSelectSolid={(detail) => {
                      setSelectedWebglSolid(detail.solid);
                      setSelectedSolidBounds(detail.bounds ?? null);
                      if (!detail.solid) {
                        setLastPick(null);
                      }
                    }}
                    onPickFaceEdge={handleViewerPick}
                    onError={(message) => setViewerError(message)}
                  />
                </div>
              ) : viewportMode === "webgl" && !hasLoaded3dModel ? (
                <div
                  data-testid="cad-stage-empty-dropzone"
                  style={{
                    flex: 1,
                    display: "flex",
                    flexDirection: "column",
                    alignItems: "center",
                    justifyContent: "center",
                    gap: 12,
                    textAlign: "center",
                    padding: "32px 24px",
                    outline: isDragOver ? "2px dashed var(--accent)" : undefined,
                    outlineOffset: -12,
                  }}
                >
                  <div
                    style={{
                      width: 44,
                      height: 44,
                      borderRadius: "50%",
                      display: "grid",
                      placeItems: "center",
                      background: "var(--bg-subtle)",
                      border: "1px solid var(--line-default)",
                      color: "var(--ink-secondary)",
                    }}
                  >
                    <Box size={20} />
                  </div>
                  <div>
                    <div style={{ fontSize: "var(--fs-base)", fontWeight: 600, color: "var(--ink-primary)" }}>
                      {filesQuery.isLoading
                        ? "Checking CAD vault…"
                        : selectedPart
                          ? "No 3D model attached to this part yet"
                          : isLiveServerConnected && engineeringFiles.length > 0
                            ? `${engineeringFiles.length} vault model${engineeringFiles.length === 1 ? "" : "s"} uploaded — create a part to get started`
                            : "Drop a 3D CAD file to get started"}
                    </div>
                    <div style={{ fontSize: "var(--fs-xs)", color: "var(--ink-muted)", marginTop: 6, maxWidth: 440, lineHeight: 1.5 }}>
                      {selectedPart ? (
                        <>
                          Drag a STEP, 3MF, glTF/GLB, STL, or OBJ file anywhere here to attach 3D geometry to{" "}
                          <span className="mono">{selectedPart.id}</span>.
                        </>
                      ) : isLiveServerConnected && engineeringFiles.length > 0 ? (
                        <>
                          Turn <span className="mono">{(cadFiles[0] ?? engineeringFiles[0]).filename}</span> into an engineering part to inspect 3D geometry, build a BOM, and run ECOs.
                        </>
                      ) : (
                        <>
                          Upload STEP, 3MF, glTF/GLB, STL, or OBJ to inspect 3D geometry, check clearances, build a BOM, and track revisions.
                        </>
                      )}
                    </div>
                  </div>
                  {canEditEng && (
                    <div style={{ display: "flex", gap: 8, flexWrap: "wrap", justifyContent: "center" }}>
                      {isLiveServerConnected && !selectedPart && engineeringFiles.length > 0 && (
                        <button
                          type="button"
                          className="btn btn-primary"
                          data-testid="create-part-from-vault-btn"
                          onClick={() => openNewPartFromVaultFile(cadFiles[0] ?? engineeringFiles[0])}
                        >
                          <Plus size={13} />
                          <span>Create Part from Vault Model</span>
                        </button>
                      )}
                      <label
                        className={
                          isLiveServerConnected && !selectedPart && engineeringFiles.length > 0
                            ? "btn"
                            : "btn btn-primary"
                        }
                        style={{ cursor: uploadingCad ? "wait" : "pointer" }}
                      >
                        <Upload size={13} />
                        <span>{uploadingCad ? "Uploading…" : "Upload 3D File"}</span>
                        <input
                          type="file"
                          data-testid="cad-empty-upload-input"
                          accept={CAD_MODEL_FILE_ACCEPT}
                          hidden
                          disabled={uploadingCad}
                          onChange={(e) => {
                            const f = e.target.files?.[0] ?? null;
                            void handleUploadCadFile(f);
                            e.currentTarget.value = "";
                          }}
                        />
                      </label>
                      {!selectedPart && activeParts.length === 0 && (
                        <button
                          type="button"
                          className="btn"
                          onClick={() => {
                            setNewPartVaultFileId("");
                            setNewPartOpen(true);
                          }}
                        >
                          <Plus size={13} />
                          <span>New Part</span>
                        </button>
                      )}
                    </div>
                  )}
                </div>
              ) : (
                schematicSvgStage
              )}

              {/* Bottom-left right-handed axis triad & floating 3D tool dock (only when a 3D scene is active) */}
              {hasActive3dScene && <RightHandedAxisTriad theme={theme} />}

              {hasActive3dScene && (
                <div
                  className={`canvas-floating-dock${floatingInspectorOpen ? " shifted" : ""}`}
                  role="toolbar"
                  aria-label="3D Viewport Tools"
                  data-testid="studio-floating-dock"
                >
                  <button
                    type="button"
                    className={`canvas-tool-btn${viewerPickMode === "select" ? " active" : ""}`}
                    title="Select (V)"
                    onClick={() => setViewerPickMode("select")}
                  >
                    <MousePointerClick size={14} />
                    <span className="canvas-tool-label">Select</span>
                  </button>
                  <button
                    type="button"
                    className={`canvas-tool-btn${viewerPickMode === "pick" ? " active" : ""}`}
                    title="Pick Face / Edge (M)"
                    onClick={() => setViewerPickMode("pick")}
                  >
                    <Crosshair size={14} />
                    <span className="canvas-tool-label">Pick Face</span>
                  </button>
                  <span className="canvas-tool-sep" />
                  <button
                    type="button"
                    className={`canvas-tool-btn${xray ? " active" : ""}`}
                    title={selectedWebglSolid ? "Isolate selected solid (X)" : "X-Ray mode (X)"}
                    onClick={() => setXray((v) => !v)}
                  >
                    <Eye size={14} />
                    <span className="canvas-tool-label">
                      {selectedWebglSolid ? (xray ? "Isolated" : "Isolate") : "X-Ray"}
                    </span>
                  </button>
                  <button
                    type="button"
                    className="canvas-tool-btn"
                    title="Fit view (F)"
                    onClick={() => {
                      if (viewportMode === "webgl") {
                        setFrameSignal((n) => n + 1);
                      } else {
                        setYaw(34);
                        setPitch(26);
                      }
                    }}
                  >
                    {viewportMode === "webgl" ? <Maximize2 size={14} /> : <RotateCw size={14} />}
                    <span className="canvas-tool-label">Fit</span>
                  </button>
                  {floatingInspectorOpen && (
                    <>
                      <span className="canvas-tool-sep" />
                      <button
                        type="button"
                        className="canvas-tool-btn"
                        title="Show all (Esc)"
                        onClick={() => {
                          setSelectedWebglSolid(null);
                          setSelectedSolidBounds(null);
                          setLastPick(null);
                          setXray(false);
                        }}
                      >
                        <span>Show all</span>
                      </button>
                    </>
                  )}
                </div>
              )}

              {/* Floating selection inspector */}
              {floatingInspectorOpen && (
                <aside
                  className="floating-inspector"
                  role="complementary"
                  aria-label="Selected Solid Inspector"
                  data-testid="studio-floating-inspector"
                >
                  <div className="drawer-head">
                    <div style={{ minWidth: 0 }}>
                      <h2
                        className="drawer-title"
                        style={{ fontSize: 15 }}
                        title={selectedWebglSolid ?? undefined}
                      >
                        {selectedSolidDisplayName || pickMeasurements?.kindLabel || selectedPart?.name || "Selection"}
                      </h2>
                      <div className="drawer-kicker" style={{ marginTop: 2, marginBottom: 0 }}>
                        <span className="mono">{selectedPart?.id || "—"}</span>
                        {selectedPart?.revision && <span className="mono">· {formatRevDisplay(selectedPart.revision)}</span>}
                      </div>
                    </div>
                    <button
                      type="button"
                      className="icon-btn"
                      title="Close (Esc)"
                      aria-label="Close floating inspector"
                      onClick={() => {
                        setSelectedWebglSolid(null);
                        setSelectedSolidBounds(null);
                        setLastPick(null);
                        setXray(false);
                      }}
                    >
                      <X size={14} />
                    </button>
                  </div>

                  <div className="drawer-body">
                    <div style={{ display: "flex", flexDirection: "column", gap: 8 }}>
                      {!inBrowserSample && (<button
                        type="button"
                        className="btn"
                        style={{ width: "100%" }}
                        disabled={checkingOutLinked || (!canEditEng && isLiveServerConnected)}
                        onClick={() => void handleCheckoutActiveCad()}
                        data-testid="studio-inspector-checkout-btn"
                      >
                        {checkingOutLinked
                          ? "Checking out…"
                          : `Check out ${formatRevDisplay(selectedPart?.revision)}`}
                      </button>)}
                      <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 8 }}>
                        <button
                          type="button"
                          className="btn-link"
                          onClick={() => setStudioSubView("bom")}
                        >
                          Open BOM →
                        </button>
                        {!inBrowserSample && (<button
                          type="button"
                          className="btn-link"
                          onClick={() => handleHandoff("eng.eco")}
                        >
                          Start ECO
                        </button>)}
                      </div>
                    </div>

                    <hr className="drawer-divider" />

                    <div>
                      <h3 className="drawer-section-title">Geometry &amp; material</h3>
                      <div className="kv-list">
                        <span className="kv-k">Material</span>
                        <span className="kv-v" data-testid="studio-inspector-material">
                          {selectedPart?.material || "—"}
                        </span>
                        <span className="kv-k">Measured OBB</span>
                        <span className="kv-v num mono" data-testid="studio-inspector-obb">
                          {activeDimsMm ? `${formatStudioDims(activeDimsMm, studioUnit)} ${studioUnit}` : "—"}
                        </span>
                        <span className="kv-k">Estimated mass</span>
                        <span className="kv-v num mono">
                          {formatStudioMass(
                            selectedPart?.volumeCm3 ?? null,
                            selectedPart?.alloyDensityGcm3 ?? null,
                            studioUnit,
                          )}
                        </span>
                        {selectedPart?.minGapMm !== null && selectedPart?.minGapMm !== undefined && (
                          <>
                            <span className="kv-k">Min clearance</span>
                            <span className="kv-v num mono">
                              {formatStudioGap(selectedPart.minGapMm, studioUnit)}
                            </span>
                          </>
                        )}
                        {pickMeasurements && (
                          <>
                            <span className="kv-k">Picked entity</span>
                            <span className="kv-v">{pickMeasurements.kindLabel}</span>
                            {pickMeasurements.diameterMm !== null && (
                              <>
                                <span className="kv-k">Diameter</span>
                                <span className="kv-v num mono">
                                  {formatStudioGap(pickMeasurements.diameterMm, studioUnit)}
                                </span>
                              </>
                            )}
                            {pickMeasurements.lengthMm !== null && (
                              <>
                                <span className="kv-k">Length</span>
                                <span className="kv-v num mono">
                                  {formatStudioGap(pickMeasurements.lengthMm, studioUnit)}
                                </span>
                              </>
                            )}
                            {pickMeasurements.areaMm2 !== null && (
                              <>
                                <span className="kv-k">Area</span>
                                <span className="kv-v num mono">
                                  {pickMeasurements.areaMm2.toFixed(2)} mm²
                                </span>
                              </>
                            )}
                          </>
                        )}
                      </div>
                    </div>

                    <hr className="drawer-divider" />

                    <div>
                      <h3 className="drawer-section-title">Inventory &amp; vault</h3>
                      <div className="kv-list">
                        <span className="kv-k">On hand</span>
                        <span className="kv-v num mono">{selectedPart ? formatOnHand(selectedPart) : "—"}</span>
                        <span className="kv-k">Reserved</span>
                        <span className="kv-v num mono">{selectedPart ? `${selectedPart.stockReserved} EA` : "—"}</span>
                        <span className="kv-k">On order</span>
                        <span className="kv-v num mono">
                          {selectedPart ? `${selectedPart.stockOnOrder} EA` : "—"}
                        </span>
                        <span className="kv-k">Standard cost</span>
                        <span className="kv-v num mono">
                          {selectedPart ? formatMoney(selectedPart.unitCost) : "—"}
                        </span>
                        <span className="kv-k">PDM state</span>
                        <span className="kv-v">
                          {activeLinkedFile ? formatPdmState(activeLinkedFile.pdm_state) : "No file"}
                        </span>
                        <span className="kv-k">PDM lock</span>
                        <span className="kv-v">
                          {activeLinkedFile?.checked_out_by || "Available"}
                        </span>
                      </div>
                    </div>
                  </div>
                </aside>
              )}
            </section>

            {/* HANA PLM Panel (mounted directly when HANA active so BKQ & Nordhavn tests pass cleanly) */}
            {hanaPlmSection}
          </div>
        ) : studioSubView === "bom" ? (
          <div style={{ flex: 1, minWidth: 0, overflowY: "auto", padding: "18px 24px", display: "flex", flexDirection: "column", gap: 16 }}>
            <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 12, flexWrap: "wrap" }}>
              <div>
                <h2 style={{ margin: 0, fontSize: 16, fontWeight: 600 }}>
                  BOM &amp; Where-Used · <span className="mono">{selectedPart?.id || "—"}</span>
                </h2>
              </div>
              <button
                type="button"
                className="btn"
                onClick={() => handleHandoff("eng.materials")}
              >
                <ListTree size={13} />
                <span>Open full Materials &amp; BOM</span>
                <ArrowUpRight size={12} />
              </button>
            </div>

            <div className="card">
              <div className="card-header">
                <h3 className="card-title">
                  <ListTree size={14} />
                  <span>Assembly Components</span>
                </h3>
                <span className="badge badge-neutral mono">
                  {selectedPartBom
                    ? `${countOf(selectedPartActiveBomLines.length, "line")} · ${formatRevDisplay(selectedPartBom.revision)}`
                    : "No BOM"}
                </span>
              </div>
              {!selectedPartBom || selectedPartActiveBomLines.length === 0 ? (
                <div className="card-body" style={{ fontSize: "var(--fs-sm)", color: "var(--ink-secondary)" }}>
                  No child BOM lines attached to <strong className="mono">{selectedPart?.id || "this part"}</strong>.
                </div>
              ) : (
                <div className="table-wrap">
                  <table className="data-table stack-on-phone">
                    <thead>
                      <tr>
                        <th>Component</th>
                        <th className="align-right">Qty / Asm</th>
                        <th>Unit</th>
                        <th>Op Seq</th>
                        <th className="align-right">Actions</th>
                      </tr>
                    </thead>
                    <tbody>
                      {selectedPartActiveBomLines.map((line, idx) => (
                        <tr key={`${line.component_item_id}-${idx}`}>
                          <td>
                            <RecordLink kind="part" id={line.component_item_id} />
                          </td>
                          <td data-label="Qty / Asm" className="align-right mono num">{line.qty_per}</td>
                          <td data-label="Unit" className="mono">{line.unit}</td>
                          <td data-label="Op Seq" className="mono">{line.operation_seq ?? "—"}</td>
                          <td className="align-right">
                            <RowActionMenu
                              primary={{
                                label: "Inspect",
                                onClick: () => {
                                  const found = activeParts.find((p) => p.id === line.component_item_id);
                                  if (found) {
                                    selectPart(found);
                                    setStudioSubView("3d");
                                  }
                                },
                              }}
                            />
                          </td>
                        </tr>
                      ))}
                    </tbody>
                  </table>
                </div>
              )}
            </div>

            {isLiveServerConnected && selectedPart && (
              <div className="card" data-testid="parts-where-used-card">
                <div className="card-header">
                  <h3 className="card-title">
                    <GitBranch size={14} />
                    <span>{showHanaPlm ? "Where Used (CS15)" : "Where Used"} · <span className="mono">{selectedPart.id}</span></span>
                  </h3>
                  <span className="badge badge-neutral mono">
                    {whereUsedQuery.isLoading ? "Checking…" : countOf(whereUsedQuery.data?.total_parents ?? 0, "parent")}
                  </span>
                </div>
                {whereUsedQuery.isLoading ? (
                  <div className="card-body" style={{ fontSize: "var(--fs-sm)", color: "var(--ink-secondary)" }}>
                    Finding the assemblies that use it…
                  </div>
                ) : !Array.isArray(whereUsedQuery.data?.parents) || whereUsedQuery.data.parents.length === 0 ? (
                  <div className="card-body" style={{ fontSize: "var(--fs-sm)", color: "var(--ink-secondary)" }}>
                    <strong className="mono">{selectedPart.id}</strong> is not referenced as a child component in any parent assembly.
                  </div>
                ) : (
                  <div className="table-wrap">
                    <table className="data-table stack-on-phone">
                      <thead>
                        <tr>
                          <th>Parent Assembly</th>
                          <th>Depth</th>
                          <th className="align-right">Qty / Cumul.</th>
                          <th className="align-right">Open WOs</th>
                          <th className="align-right">Open SOs</th>
                        </tr>
                      </thead>
                      <tbody>
                        {whereUsedQuery.data.parents.map((p, idx) => (
                          <tr
                            key={`${p.parent_part_id}-${idx}`}
                            onClick={() => {
                              const found = activeParts.find((ap) => ap.id === p.parent_part_id);
                              if (found) selectPart(found);
                            }}
                          >
                            <td>
                              <div className="mono">
                                <RecordLink kind="part" id={p.parent_part_id} /> · {formatRevDisplay(p.parent_rev)}
                              </div>
                              <div className="cell-muted" style={{ fontSize: "var(--fs-xs)" }}>
                                {p.parent_name}
                              </div>
                            </td>
                            <td data-label="Depth" className="mono">L{p.depth}</td>
                            <td data-label="Qty / Cumul." className="align-right mono num">
                              {p.qty_per} / {p.cumulative_qty_per} {p.unit}
                            </td>
                            <td data-label="Open WOs" className="align-right mono num">{p.open_work_orders}</td>
                            <td data-label="Open SOs" className="align-right mono num">{p.open_sales_orders}</td>
                          </tr>
                        ))}
                      </tbody>
                    </table>
                  </div>
                )}
              </div>
            )}

            {hanaPlmSection}
          </div>
        ) : studioSubView === "vault" ? (
          <div
            ref={pdmVaultRef}
            data-testid="cad-vault-files-card"
            style={{ flex: 1, minWidth: 0, overflowY: "auto", padding: "18px 24px", display: "flex", flexDirection: "column", gap: 16 }}
          >
            <PdmVaultPanel
              files={engineeringFiles}
              selectedPartId={selectedPart?.id ?? ""}
              partFiles={selectedPartFiles}
              active3dFileId={remoteModelFileId}
              onLoad3dFile={handleLoadVaultFile}
              onDownloadFile={(f) => void handleDownloadVaultFile(f)}
              downloadingFileId={downloadingFileId}
            />
            {hanaPlmSection}
          </div>
        ) : (
          <div style={{ flex: 1, minWidth: 0, overflowY: "auto", padding: "18px 24px", display: "flex", flexDirection: "column", gap: 16 }}>
            <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 12, flexWrap: "wrap" }}>
              <h2 style={{ margin: 0, fontSize: 16, fontWeight: 600 }}>
                Clearance &amp; Fit History · <span className="mono">{selectedPart?.id || "—"}</span>
              </h2>
              <button type="button" className="btn btn-primary" onClick={() => handleHandoff("eng.fit")}>
                <span>Run Fit &amp; Clash Scan</span>
                <ArrowUpRight size={13} />
              </button>
            </div>

            <div className="card">
              <div className="card-header">
                <h3 className="card-title">Recorded Fit &amp; Clash Runs</h3>
                <span className="badge badge-neutral mono">{countOf(selectedPartFitRuns.length, "run")}</span>
              </div>
              {selectedPartFitRuns.length === 0 ? (
                <div className="card-body" style={{ fontSize: "var(--fs-sm)", color: "var(--ink-secondary)" }}>
                  No fit or clash checks recorded for <strong className="mono">{selectedPart?.id || "this part"}</strong> yet.
                </div>
              ) : (
                <div className="table-wrap">
                  <table className="data-table stack-on-phone">
                    <thead>
                      <tr>
                        <th>Run ID</th>
                        <th>Verdict</th>
                        <th>Recorded By</th>
                        <th>Date</th>
                      </tr>
                    </thead>
                    <tbody>
                      {selectedPartFitRuns.map((run) => {
                        const v = (run.verdict || "").toLowerCase();
                        const cls = v === "pass" ? "ok" : v === "warn" ? "warn" : "err";
                        return (
                          <tr key={run.run_id}>
                            <td className="mono cell-focal">{run.run_id}</td>
                            <td data-label="Verdict">
                              <span className={`status-signal ${cls}`}>
                                <span className="dot" />
                                <span>{formatEnumLabel(run.verdict)}</span>
                              </span>
                            </td>
                            <td data-label="Recorded By">{run.actor_id || "—"}</td>
                            <td data-label="Date" className="mono cell-muted">
                              {run.created_at.slice(0, 16).replace("T", " ")}
                            </td>
                          </tr>
                        );
                      })}
                    </tbody>
                  </table>
                </div>
              )}
            </div>

            {hanaPlmSection}
          </div>
        )}
      </div>

      {/* New Part Modal */}
      <DrawerModal
        open={newPartOpen}
        onClose={() => setNewPartOpen(false)}
        title="New Engineering Part"
        subtitle="Create a part record in the engineering catalog."
        variant="modal"
        width="sm"
        testId="studio-new-part-modal"
        footer={
          <div style={{ display: "flex", justifyContent: "flex-end", gap: 8 }}>
            <button type="button" className="btn" onClick={() => setNewPartOpen(false)}>
              Cancel
            </button>
            <button
              type="submit"
              form="studio-new-part-form"
              className="btn btn-primary"
              disabled={creatingPart || !canEditEng}
              data-testid="studio-new-part-submit-btn"
            >
              <Plus size={13} />
              <span>{creatingPart ? "Creating…" : "Create Part"}</span>
            </button>
          </div>
        }
      >
        <form
          id="studio-new-part-form"
          onSubmit={(e) => void handleCreateNewPart(e)}
          style={{ display: "flex", flexDirection: "column", gap: 10 }}
        >
          <label className="field">
            <span>Part Number (SKU)</span>
            <input
              className="input mono"
              required
              placeholder="MHC-BRKT-210"
              value={newPartId}
              onChange={(e) => setNewPartId(e.target.value)}
            />
          </label>
          <label className="field">
            <span>Part Name</span>
            <input
              className="input"
              required
              placeholder="Mounting Bracket"
              value={newPartName}
              onChange={(e) => setNewPartName(e.target.value)}
            />
          </label>
          <div style={{ display: "grid", gridTemplateColumns: "1fr 1fr", gap: 8 }}>
            <label className="field">
              <span>Kind</span>
              <select
                className="select"
                value={newPartKind}
                onChange={(e) => setNewPartKind(e.target.value as ItemKind)}
              >
                <option value="manufactured">Manufactured</option>
                <option value="purchased">Purchased</option>
                <option value="raw_bar_stock">Raw Bar Stock</option>
                <option value="phantom">Assembly / Phantom</option>
              </select>
            </label>
            <label className="field">
              <span>Standard Cost ($)</span>
              <input
                type="number"
                step="0.01"
                min="0"
                className="input mono num"
                value={newPartCost}
                onChange={(e) => setNewPartCost(e.target.value)}
              />
            </label>
          </div>
          <label className="field">
            <span>Material Alloy</span>
            <input
              className="input"
              placeholder="6061-T6 Aluminum"
              value={newPartAlloy}
              onChange={(e) => setNewPartAlloy(e.target.value)}
            />
          </label>
          {isLiveServerConnected && engineeringFiles.length > 0 && (
            <label className="field">
              <span>Link Vault Model (optional)</span>
              <select
                className="select mono"
                value={newPartVaultFileId}
                onChange={(e) => setNewPartVaultFileId(e.target.value)}
                data-testid="studio-new-part-vault-select"
              >
                <option value="">None</option>
                {(cadFiles.length > 0 ? cadFiles : engineeringFiles).map((f) => (
                  <option key={f.file_id} value={f.file_id}>
                    {f.filename}
                    {f.revision ? ` · Rev ${f.revision}` : ""}
                  </option>
                ))}
              </select>
            </label>
          )}
        </form>
      </DrawerModal>

      {/* Sync Local CAD Folder Modal */}
      <DrawerModal
        open={syncModalOpen}
        onClose={() => setSyncModalOpen(false)}
        title="Sync Local CAD Folder"
        subtitle="Scan a local project directory to import parts, assemblies, and BOM structure."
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
              disabled={syncing || !syncRoot.trim() || !canEditEng}
              onClick={() => void handleCadSync()}
            >
              <FolderSync size={13} />
              <span>{syncing ? "Syncing…" : "Sync Folder"}</span>
            </button>
          </div>
        }
      >
        <div style={{ display: "flex", flexDirection: "column", gap: 12 }}>
          <label className="field">
            <span>Local CAD Folder Path</span>
            <input
              className="input mono"
              value={syncRoot}
              onChange={(e) => setSyncRoot(e.target.value)}
              placeholder="/path/to/cad-project"
              aria-label="CAD project root path"
            />
          </label>
          <p style={{ margin: 0, fontSize: "var(--fs-xs)", color: "var(--ink-secondary)" }}>
            Reads supported CAD assemblies in the folder and updates part revisions, BOM relationships, and material metadata for <strong className="mono">{activeCompany}</strong>.
          </p>
        </div>
      </DrawerModal>
    </div>
  );
}
