import { useEffect, useMemo, useRef, useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import {
  AlertTriangle,
  Box,
  CheckCircle2,
  CheckSquare,
  Clock,
  Columns2,
  Copy,
  Download,
  Edit3,
  ExternalLink,
  Eye,
  FileText,
  GitBranch,
  GitCompare,
  History,
  Layers,
  Link2,
  ListTree,
  MessageSquare,
  Play,
  Plus,
  RefreshCw,
  Send,
  ShieldAlert,
  ShieldCheck,
  ShoppingCart,
  Trash2,
  Upload,
  Wrench,
  XCircle,
} from "lucide-react";
import { BomcadApiError, bomcadApi, formatApiError } from "../../api/client";
import {
  BomcadViewer3D,
  isLocalDirectCadFormat,
  requiresServerCadConversion,
} from "../../components/BomcadViewer3D";
import { DrawerModal } from "../../components/DrawerModal";
import { formatEnumLabel, formatPdmState, formatStatusLabel } from "../../lib/enumLabels";
import {
  arrayBufferToBase64,
  formatMoney,
  formatSignedMoney,
  parseDecimal,
  todayIsoDate,
  triggerBlobDownload,
} from "../../lib/format";
import { emitNavHints } from "../../lib/navHints";
import { useShowSapCodes } from "../../lib/preferences";
import { useAppState, useCapabilities } from "../../state/AppStateContext";
import type {
  CapabilityMap,
  EcoAuditEvent,
  EcoBomChangeDto,
  EcoRecordDto,
  EcoRoutingChangeDto,
  EcoWorkflowDto,
  EcoWorkflowStageDto,
  ExportEcoToJiraResponse,
  ItemRecord,
  SalesOrderRecord,
  TenantFileMeta,
  TenantMemberDto,
} from "../../types/domain";
import { DrawingViewerModal } from "./DrawingViewerModal";

const ECO_ARTIFACT_FILE_ACCEPT = ".step,.stp,.3mf,.glb,.gltf,.stl,.obj,.pdf";

interface EcoShortComponentDto {
  part_id: string;
  required_qty?: string;
  available_unrestricted?: string;
  shortage_qty?: string;
  lead_time_days?: number;
}

interface EcoImpactedSalesOrderDto {
  sales_order_id: string;
  customer_id?: string;
  customer_name?: string;
  customer_po_number?: string | null;
  status?: string;
  link_source?: string;
  is_special_order?: boolean;
  impacted_qty?: string;
  order_total?: string;
  material_cost_delta_extended?: string;
  labor_cost_delta_extended?: string;
  setup_cost_delta?: string;
  total_cost_delta?: string;
  margin_delta?: string;
  original_promised_date?: string | null;
  delivery_slip_days?: number;
  revised_projected_ship_date?: string | null;
  customer_notified?: boolean;
  linked_work_order_ids?: string[];
  linked_reason?: string | null;
  linked_by_name?: string | null;
  slip_breakdown?: {
    material_lead_time_delta_days?: number;
    routing_schedule_delta_days?: number;
    slip_rule?: string;
    short_components?: EcoShortComponentDto[];
  };
}

interface EcoSpecialOrderImpactDto {
  material_cost_delta_per_unit?: string;
  labor_cost_delta_per_unit?: string;
  setup_cost_delta_per_batch?: string;
  setup_minutes_delta?: string;
  run_minutes_delta_per_unit?: string;
  material_lead_time_delta_days?: number;
  routing_schedule_delta_days?: number;
  estimated_slip_days?: number;
  total_impacted_sales_orders?: number;
  total_special_orders?: number;
  total_cost_delta_across_orders?: string;
  total_margin_delta_across_orders?: string;
  max_delivery_slip_days?: number;
  impacted_sales_orders?: EcoImpactedSalesOrderDto[];
}

function formatLinkSourceLabel(raw?: string): string {
  const k = (raw ?? "").trim().toLowerCase();
  if (k === "explicit") return "Linked";
  if (k === "auto_bom_match") return "BOM Match";
  return formatEnumLabel(raw);
}

function isDirectBuildWorkOrder(
  woItemId: string | undefined | null,
  ecoPartId: string | undefined | null,
): boolean {
  const woPart = (woItemId ?? "").trim().toLowerCase();
  const targetPart = (ecoPartId ?? "").trim().toLowerCase();
  return Boolean(woPart && targetPart && woPart === targetPart);
}

const BOM_ACTIONS = ["add", "remove", "change_qty", "replace_part"] as const;
const BOM_UNITS = ["ea", "in", "ft", "mm", "lb", "kg", "set", "pack"] as const;
const ROUTING_ACTIONS = ["add", "update", "remove"] as const;

interface ParsedBomDiffLine {
  componentPartId: string;
  qty: number;
  qtyText: string;
  unit: string;
  unitCost: number;
}

function parseRevisionBomLine(raw: Record<string, unknown>): ParsedBomDiffLine | null {
  const partId = String(raw.component_part_id ?? raw.component_item_id ?? raw.part_id ?? "").trim();
  if (!partId) return null;
  let qtyVal = 0;
  let qtyText = "0";
  let unit = "ea";
  if (raw.qty && typeof raw.qty === "object") {
    const q = raw.qty as Record<string, unknown>;
    qtyText = String(q.value ?? q.amount ?? "0");
    qtyVal = parseDecimal(qtyText);
    unit = String(q.unit ?? raw.unit ?? "ea");
  } else {
    qtyText = String(raw.qty_per ?? raw.qty ?? "0");
    qtyVal = parseDecimal(qtyText);
    unit = String(raw.unit ?? "ea");
  }
  const unitCost = parseDecimal(String(raw.unit_cost ?? "0"));
  return { componentPartId: partId, qty: qtyVal, qtyText, unit, unitCost };
}

function formatArtifactLabel(code: string): string {
  switch (code.trim().toLowerCase()) {
    case "cad_model":
      return "3D CAD Model";
    case "drawing_pdf":
      return "2D Drawing PDF";
    case "capa_record":
      return "Linked CAPA Record";
    case "ncr_record":
      return "Linked NCR Record";
    case "inspection_plan":
      return "Inspection Plan";
    case "fit_check":
      return "3D Clearance Fit Check";
    default:
      return code.replace(/_/g, " ").replace(/\b\w/g, (c) => c.toUpperCase());
  }
}

const UUID_LIKE_PATTERN =
  /^(?:usr[-_])?[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;

function formatEcoActor(
  displayName?: string | null,
  rawId?: string | null,
  memberLookup?: Map<string, string>,
): string {
  const cleanName = typeof displayName === "string" ? displayName.trim() : "";
  if (cleanName && !UUID_LIKE_PATTERN.test(cleanName)) {
    return cleanName;
  }
  const candidate = (typeof rawId === "string" ? rawId.trim() : "") || cleanName;
  if (!candidate) return "";
  const resolved = memberLookup?.get(candidate.toLowerCase());
  if (resolved) return resolved;
  if (UUID_LIKE_PATTERN.test(candidate)) return "Team member";
  return candidate;
}

function formatAuditEventLabel(eventType: string): string {
  const k = eventType.trim().toLowerCase();
  if (k.includes("created")) return "Created";
  if (k.includes("submitted")) return "Submitted for Review";
  if (k.includes("signoff") || k.includes("signed_off")) return "Stage Signed Off";
  if (k.includes("changes_requested")) return "Changes Requested";
  if (k.includes("rejected")) return "Rejected";
  if (k.includes("approved")) return "Approved";
  if (k.includes("implemented")) return "Implemented";
  if (k.includes("work_order") || k.includes("pushed")) return "Work Orders Pushed";
  if (k.includes("jira")) return "JIRA Exported";
  if (k.includes("checklist")) return "Checklist Updated";
  if (k.includes("updated") || k.includes("patched")) return "Draft Updated";
  return k.replace(/[._-]+/g, " ").replace(/\b\w/g, (c) => c.toUpperCase());
}

function summarizeAuditEvent(ev: EcoAuditEvent): string {
  if (ev.summary && ev.summary.trim()) return ev.summary.trim();
  const p = ev.payload ?? {};
  const parts: string[] = [];
  if (typeof p.stage_name === "string" && p.stage_name.trim()) parts.push(p.stage_name.trim());
  if (typeof p.decision === "string" && p.decision.trim()) {
    parts.push(`decision: ${p.decision.replace(/_/g, " ")}`);
  }
  if (typeof p.note === "string" && p.note.trim()) parts.push(p.note.trim());
  if (typeof p.reason === "string" && p.reason.trim()) parts.push(p.reason.trim());
  if (typeof p.external_issue_key === "string" && p.external_issue_key.trim()) {
    parts.push(`key ${p.external_issue_key.trim()}`);
  }
  if (Array.isArray(p.updated_work_order_ids) && p.updated_work_order_ids.length > 0) {
    parts.push(`WOs: ${(p.updated_work_order_ids as unknown[]).map(String).join(", ")}`);
  } else if (typeof p.updated_count === "number") {
    parts.push(`${p.updated_count} work order(s) updated`);
  }
  if (typeof p.title === "string" && p.title.trim() && parts.length === 0) {
    parts.push(p.title.trim());
  }
  return parts.join(" · ");
}

function csvCell(val: unknown): string {
  const s = val === null || val === undefined ? "" : String(val);
  return /[",\r\n]/.test(s) ? `"${s.replace(/"/g, '""')}"` : s;
}

function formatEcoStatus(raw?: string): string {
  const k = (raw ?? "draft").trim().toLowerCase();
  if (k === "in_review") return "In Review";
  if (k === "changes_requested") return "Changes Requested";
  return formatStatusLabel(k);
}

function formatRevDisplay(rev?: string | null): string {
  const cleaned = (rev ?? "").trim();
  if (!cleaned || cleaned === "—" || cleaned === "-") return "—";
  return `Rev ${cleaned}`;
}

function formatVaultFileOption(file: TenantFileMeta): string {
  const rev = (file.revision ?? "").trim();
  const revPart = rev ? `Rev ${rev}` : "Unrevised";
  const stateRaw = (file.pdm_state ?? "").trim();
  const statePart = stateRaw ? ` · ${formatStatusLabel(stateRaw)}` : "";
  return `${file.filename} · ${revPart}${statePart}`;
}

function formatWipWarningText(w: Record<string, unknown>): string {
  if (typeof w.message === "string" && w.message.trim()) return w.message.trim();
  if (typeof w.reason === "string" && w.reason.trim()) {
    const wo = w.work_order_id ? `${String(w.work_order_id)}: ` : "";
    return `${wo}${w.reason.trim()}`;
  }
  const parts: string[] = [];
  if (w.work_order_id) parts.push(`WO ${String(w.work_order_id)}`);
  if (w.status) parts.push(formatStatusLabel(String(w.status)));
  if (w.warning || w.code) parts.push(String(w.warning ?? w.code));
  return parts.join(" · ") || "Active WIP cutover review required";
}

function statusBadgeClass(raw?: string): string {
  const k = (raw ?? "draft").trim().toLowerCase();
  if (k === "implemented") return "badge-green";
  if (k === "approved") return "badge-teal";
  if (k === "in_review") return "badge-blue";
  if (k === "changes_requested") return "badge-orange";
  if (k === "rejected") return "badge-red";
  return "badge-amber";
}

function formatLaneLabel(raw?: string | null): string {
  const k = (raw ?? "").trim().toLowerCase();
  if (k.includes("fast")) return "Special-Order Fast-Track";
  if (k.includes("capa") || k.includes("quality")) return "Quality / CAPA";
  return "Standard CCB";
}

function formatBomBadge(ch: EcoBomChangeDto): { label: string; cls: string } {
  const act = String(ch.action ?? "add").toLowerCase();
  const qty = ch.qty_per !== undefined && ch.qty_per !== null ? ` (${ch.qty_per} ${ch.unit ?? "ea"})` : "";
  if (act === "remove") return { label: `Remove ${ch.part_id}`, cls: "badge-red" };
  if (act === "change_qty" || act === "update_qty") {
    return { label: `Qty ${ch.part_id} → ${ch.qty_per ?? "1"} ${ch.unit ?? "ea"}`, cls: "badge-amber" };
  }
  if (act === "replace_part" || act === "replace") {
    return { label: `Replace ${ch.part_id} → ${ch.replacement_part_id ?? "?"}${qty}`, cls: "badge-blue" };
  }
  return { label: `+ Add ${ch.part_id}${qty}`, cls: "badge-green" };
}

function formatRoutingBadge(rc: EcoRoutingChangeDto): { label: string; cls: string } {
  const act = String(rc.action ?? "update").toLowerCase();
  const base = `Op ${rc.seq}${rc.op_name ? ` · ${rc.op_name}` : ""}${rc.work_center ? ` @ ${rc.work_center}` : ""}`;
  if (act === "remove") return { label: `Remove ${base}`, cls: "badge-red" };
  if (act === "add") return { label: `+ Add ${base}`, cls: "badge-green" };
  return { label: `Update ${base}`, cls: "badge-blue" };
}

function isSelfApprovalError(err: unknown): boolean {
  if (!(err instanceof BomcadApiError)) return false;
  if (err.status === 403) {
    const msg = `${err.code} ${err.message}`.toLowerCase();
    return msg.includes("separation") || msg.includes("self-approve") || msg.includes("self_approve") || msg.includes("author");
  }
  return false;
}

type ExtendedStageDto = EcoWorkflowStageDto & {
  required_role?: string | null;
  role?: string | null;
  approver_roles?: string[] | null;
};

interface EcoDrawingRedlineItem {
  redline_id: string;
  file_id: string;
  filename?: string;
  kind?: string;
  page?: number;
  label?: string | null;
  text: string;
  eco_id?: string | null;
  status?: string;
  author_name?: string;
}

function normalizeRoleSnake(raw: string): string {
  return raw
    .trim()
    .replace(/([a-z0-9])([A-Z])/g, "$1_$2")
    .replace(/[\s-]+/g, "_")
    .toLowerCase();
}

function normalizeCcbRoleKey(raw: string): string {
  const snake = normalizeRoleSnake(raw);
  switch (snake) {
    case "admin":
    case "administrator":
    case "owner":
      return "admin";
    case "engineer":
    case "engineering":
      return "engineer";
    case "quality":
    case "quality_inspector":
    case "qa":
      return "quality_inspector";
    case "planner":
    case "manufacturing":
    case "mfg":
      return "planner";
    case "operator":
    case "shop_floor_operator":
    case "shop_floor":
      return "shop_floor_operator";
    case "buyer":
    case "purchasing":
    case "procurement":
      return "buyer";
    case "accountant":
    case "finance":
      return "accountant";
    case "sales":
    case "sales_rep":
      return "sales_rep";
    case "auditor":
    case "viewer":
    case "read_only":
      return "auditor";
    default:
      return snake;
  }
}

function stageRoleDisplayKey(raw: string): string {
  const snake = normalizeRoleSnake(raw);
  if (snake === "manufacturing" || snake === "mfg") return "manufacturing";
  if (snake === "planner") return "planner";
  return normalizeCcbRoleKey(raw);
}

function extractStageRoles(stage: ExtendedStageDto): string[] {
  const raw: string[] = [];
  if (Array.isArray(stage.roles)) raw.push(...stage.roles);
  if (Array.isArray(stage.approver_roles)) raw.push(...stage.approver_roles);
  if (typeof stage.required_role === "string" && stage.required_role.trim()) {
    raw.push(stage.required_role.trim());
  }
  if (typeof stage.role === "string" && stage.role.trim()) {
    raw.push(stage.role.trim());
  }
  const seen = new Set<string>();
  const out: string[] = [];
  for (const r of raw) {
    const trimmed = String(r ?? "").trim();
    const key = stageRoleDisplayKey(trimmed);
    if (key && !seen.has(key)) {
      seen.add(key);
      out.push(trimmed);
    }
  }
  return out;
}

function userMatchesCcbStage(
  activeRoles: string[],
  caps: CapabilityMap,
  stageRoles: string[],
): { allowed: boolean; matchedRole?: string } {
  if (caps.is_agent) return { allowed: false };
  const userRoles = activeRoles.map(normalizeCcbRoleKey).filter(Boolean);
  const isAuditorOnly =
    userRoles.length > 0 && userRoles.every((r) => r === "auditor") && !caps.is_admin;
  if (isAuditorOnly) return { allowed: false };

  if (caps.is_admin || userRoles.includes("admin")) {
    return { allowed: true, matchedRole: stageRoles[0] || "admin" };
  }

  if (stageRoles.length === 0) {
    if (caps.can_approve_eco || caps.can_review_eco) {
      return { allowed: true, matchedRole: userRoles[0] };
    }
    return { allowed: false };
  }

  const hasExplicitRoles = userRoles.length > 0;
  for (const rawStageRole of stageRoles) {
    const canon = normalizeCcbRoleKey(rawStageRole);
    let matches = false;
    if (canon === "admin") {
      matches = userRoles.includes("admin") || caps.is_admin;
    } else if (canon === "engineer") {
      matches =
        userRoles.includes("engineer") ||
        (!hasExplicitRoles && (caps.can_approve_eco || caps.can_edit_engineering_master));
    } else if (canon === "quality_inspector") {
      matches =
        userRoles.includes("quality_inspector") ||
        (!hasExplicitRoles && caps.can_manage_quality);
    } else if (canon === "planner") {
      matches =
        userRoles.includes("planner") ||
        userRoles.includes("shop_floor_operator") ||
        (!hasExplicitRoles && (caps.can_edit_planning_params || caps.can_release_production));
    } else if (canon === "shop_floor_operator") {
      matches = userRoles.includes("shop_floor_operator");
    } else if (canon === "buyer") {
      matches =
        userRoles.includes("buyer") ||
        (!hasExplicitRoles && (caps.can_manage_procurement || caps.can_approve_po));
    } else if (canon === "accountant") {
      matches =
        userRoles.includes("accountant") ||
        (!hasExplicitRoles && (caps.can_manage_finance_master || caps.can_post_journal));
    } else if (canon === "sales_rep") {
      matches =
        userRoles.includes("sales_rep") || (!hasExplicitRoles && caps.can_write_sales);
    } else if (canon && userRoles.includes(canon)) {
      matches = true;
    }
    if (matches) {
      return { allowed: true, matchedRole: rawStageRole };
    }
  }
  return { allowed: false };
}

function isCadModelFile(f: TenantFileMeta): boolean {
  return isLocalDirectCadFormat(f.filename) || requiresServerCadConversion(f.filename);
}

function isPdfDrawingFile(f: TenantFileMeta): boolean {
  const name = (f.filename ?? "").toLowerCase();
  const mime = (f.mime_type ?? "").toLowerCase();
  return name.endsWith(".pdf") || mime.includes("pdf");
}

function isReleasedOrObsoleteFromRev(f: TenantFileMeta, fromRev?: string | null): boolean {
  const state = (f.pdm_state ?? "").trim().toLowerCase();
  if (state === "obsolete") return true;
  if (state !== "released") return false;
  const fromNorm = (fromRev ?? "").trim().toLowerCase();
  const fileRev = (f.revision ?? "").trim().toLowerCase();
  return Boolean(fromNorm) && fileRev === fromNorm;
}

function isEligibleAfterFile(
  f: TenantFileMeta,
  beforeFileId: string,
  fromRev?: string | null,
): boolean {
  if (beforeFileId && f.file_id === beforeFileId) return false;
  if (isPdfDrawingFile(f)) return false;
  if (isReleasedOrObsoleteFromRev(f, fromRev)) return false;
  return true;
}

interface EcoVolumetricDiffSummary {
  addedMm3: number;
  removedMm3: number;
  netDeltaMm3: number;
  movedMm: number;
  sizeBefore: [number, number, number] | null;
  sizeAfter: [number, number, number] | null;
  summaryText: string;
  compareMs: number;
}

function parseBoundingTriplet(val: unknown): [number, number, number] | null {
  if (!Array.isArray(val) || val.length < 3) return null;
  const nums = val.slice(0, 3).map((v) => Number(v));
  if (nums.some((n) => !Number.isFinite(n))) return null;
  return [nums[0], nums[1], nums[2]];
}

function formatBoundingTriplet(dims: [number, number, number]): string {
  return `${dims[0].toFixed(1)} × ${dims[1].toFixed(1)} × ${dims[2].toFixed(1)} mm`;
}

function parseVolumetricDiff(res: Record<string, unknown>): EcoVolumetricDiffSummary {
  const summary = (
    res.compare_summary && typeof res.compare_summary === "object" ? res.compare_summary : {}
  ) as Record<string, unknown>;
  const br = (
    res.blast_radius && typeof res.blast_radius === "object" ? res.blast_radius : {}
  ) as Record<string, unknown>;
  const geom = (
    br.geometry && typeof br.geometry === "object" ? br.geometry : {}
  ) as Record<string, unknown>;

  const addedRaw = Number(geom.added_mm3 ?? summary.added_mm3 ?? 0);
  const removedRaw = Number(geom.removed_mm3 ?? summary.removed_mm3 ?? 0);
  const movedRaw = Number(geom.moved_mm ?? summary.moved_mm ?? 0);
  const addedMm3 = Number.isFinite(addedRaw) ? addedRaw : 0;
  const removedMm3 = Number.isFinite(removedRaw) ? removedRaw : 0;
  const movedMm = Number.isFinite(movedRaw) ? movedRaw : 0;
  const compareMsRaw = Number(res.compare_ms ?? geom.compare_ms ?? 0);

  return {
    addedMm3,
    removedMm3,
    netDeltaMm3: addedMm3 - removedMm3,
    movedMm,
    sizeBefore: parseBoundingTriplet(summary.size_before ?? geom.size_before),
    sizeAfter: parseBoundingTriplet(summary.size_after ?? geom.size_after),
    summaryText: String(summary.words ?? geom.summary_text ?? "").trim(),
    compareMs: Number.isFinite(compareMsRaw) ? compareMsRaw : 0,
  };
}

export interface EcoDetailDrawerProps {
  ecoId: string | null;
  onClose: () => void;
  onOpenImplement: (eco: EcoRecordDto) => void;
  workflows: EcoWorkflowDto[];
  members: TenantMemberDto[];
  liveItems: ItemRecord[];
}

export function EcoDetailDrawer({
  ecoId,
  onClose,
  onOpenImplement,
  workflows,
  members,
  liveItems,
}: EcoDetailDrawerProps) {
  const queryClient = useQueryClient();
  const caps = useCapabilities();
  const {
    activeRoles,
    activeTenant,
    activeTenantObj,
    liveAuthenticated,
    theme,
    navigate,
    pushToast,
    reportApiError,
  } = useAppState();
  const [showSapCodes] = useShowSapCodes();
  const activeCompany = activeTenantObj?.companies?.[0] ?? "US01";
  const canEditEng = caps.can_edit_engineering_master;
  const canReviewEco = caps.can_review_eco || caps.can_approve_eco;
  const canApproveEco = caps.can_approve_eco;
  const canPushWoCap = caps.can_approve_eco || caps.can_release_production;
  const canLinkSalesOrder =
    caps.can_edit_engineering_master ||
    caps.can_manage_quality ||
    caps.can_write_sales ||
    caps.is_admin;

  const detailQuery = useQuery({
    queryKey: ["ecm-eco-detail", activeTenant, ecoId],
    queryFn: () => bomcadApi.getEcoDetail(activeTenant, ecoId!, activeCompany),
    enabled: Boolean(ecoId) && liveAuthenticated,
    retry: false,
  });

  const detail = detailQuery.data ?? null;
  const eco = detail?.eco ?? null;
  const detailRecord = detail as (typeof detail & Record<string, unknown>) | null;
  const openWorkOrders = useMemo(
    () => (Array.isArray(detail?.open_work_orders) ? detail.open_work_orders : []),
    [detail?.open_work_orders],
  );
  const { directBuildWorkOrders, parentAssemblyWorkOrders } = useMemo(() => {
    const ecoPart = detail?.eco?.part_id ?? "";
    const direct: typeof openWorkOrders = [];
    const parentAssemblies: typeof openWorkOrders = [];
    for (const wo of openWorkOrders) {
      if (isDirectBuildWorkOrder(wo.item_id, ecoPart)) {
        direct.push(wo);
      } else {
        parentAssemblies.push(wo);
      }
    }
    return { directBuildWorkOrders: direct, parentAssemblyWorkOrders: parentAssemblies };
  }, [detail?.eco?.part_id, openWorkOrders]);

  const embeddedSpecialOrderImpact = useMemo<EcoSpecialOrderImpactDto | null>(() => {
    const raw = detailRecord?.special_order_impact;
    return raw && typeof raw === "object" ? (raw as EcoSpecialOrderImpactDto) : null;
  }, [detailRecord]);

  const specialOrderImpactQuery = useQuery({
    queryKey: ["ecm-eco-special-order-impact", activeTenant, ecoId],
    queryFn: () => bomcadApi.getEcoSpecialOrderImpact(activeTenant, ecoId!),
    enabled: Boolean(ecoId) && liveAuthenticated && Boolean(detail) && !embeddedSpecialOrderImpact,
    retry: false,
  });

  const specialOrderImpact: EcoSpecialOrderImpactDto | null = useMemo(() => {
    if (embeddedSpecialOrderImpact) return embeddedSpecialOrderImpact;
    const raw = specialOrderImpactQuery.data;
    if (raw && typeof raw === "object" && Object.keys(raw).length > 0) {
      return raw as EcoSpecialOrderImpactDto;
    }
    return null;
  }, [embeddedSpecialOrderImpact, specialOrderImpactQuery.data]);

  const [showLinkSoForm, setShowLinkSoForm] = useState(false);
  const [linkSoId, setLinkSoId] = useState("");
  const [linkSoReason, setLinkSoReason] = useState("");
  const [linkSoNotified, setLinkSoNotified] = useState(false);

  const salesOrdersQuery = useQuery({
    queryKey: ["master", activeTenant, "sales-orders"],
    queryFn: () =>
      bomcadApi.listMaster<SalesOrderRecord>(activeTenant, "sales-orders", { include_archived: false }),
    enabled: Boolean(ecoId) && liveAuthenticated && showLinkSoForm,
    retry: false,
  });

  const availableSalesOrders = useMemo(
    () => (salesOrdersQuery.data?.items ?? []).filter((e) => !e.archived).map((e) => e.data),
    [salesOrdersQuery.data],
  );

  const whereUsedQuery = useQuery({
    queryKey: ["item-where-used", activeTenant, eco?.part_id],
    queryFn: () => bomcadApi.getItemWhereUsed(activeTenant, eco!.part_id, activeCompany),
    enabled: Boolean(eco?.part_id) && liveAuthenticated,
    retry: false,
  });

  const commentsQuery = useQuery({
    queryKey: ["ecm-eco-comments", activeTenant, ecoId],
    queryFn: () => bomcadApi.listEcoComments(activeTenant, ecoId!, activeCompany),
    enabled: Boolean(ecoId) && liveAuthenticated,
    retry: false,
  });

  const tenantFilesQuery = useQuery({
    queryKey: ["tenant-files", activeTenant],
    queryFn: () => bomcadApi.listTenantFiles(activeTenant),
    enabled: Boolean(ecoId) && liveAuthenticated,
    retry: false,
  });

  const [cadBeforeFileId, setCadBeforeFileId] = useState("");
  const [cadAfterFileId, setCadAfterFileId] = useState("");
  const [drawingModalState, setDrawingModalState] = useState<{
    file: TenantFileMeta;
    initialTab?: "balloons" | "redlines" | "compare";
    initialCompareBeforeId?: string;
    initialCompareAfterId?: string;
    initialCompareLayout?: "overlay" | "side_by_side";
  } | null>(null);

  // Inline revised 3D CAD / 2D PDF artifact uploader inside the ECO drawer
  const inlineUploadPanelRef = useRef<HTMLFormElement | null>(null);
  const inlineUploadInputRef = useRef<HTMLInputElement | null>(null);
  const [showInlineUpload, setShowInlineUpload] = useState(false);
  const [inlineUploadFile, setInlineUploadFile] = useState<File | null>(null);
  const [inlineUploadRev, setInlineUploadRev] = useState("");
  const [inlineUploadDocNumber, setInlineUploadDocNumber] = useState("");
  const [inlineUploadDocTouched, setInlineUploadDocTouched] = useState(false);
  const [inlineUploadSetAfterFile, setInlineUploadSetAfterFile] = useState(true);
  const [showSubmitMissingConfirm, setShowSubmitMissingConfirm] = useState(false);

  // Action states
  const [busyAction, setBusyAction] = useState<string | null>(null);
  const [sodOverrideContext, setSodOverrideContext] = useState<
    | { kind: "approve" }
    | { kind: "signoff"; stageId: string; stageName: string; role?: string; comment?: string }
    | null
  >(null);

  // Request changes / Reject inline forms
  const [showRequestChanges, setShowRequestChanges] = useState(false);
  const [requestChangesNote, setRequestChangesNote] = useState("");
  const [showRejectForm, setShowRejectForm] = useState(false);
  const [rejectReason, setRejectReason] = useState("");

  // Stage signoff comment per stage
  const [stageComments, setStageComments] = useState<Record<string, string>>({});

  // Edit draft state (`patchEco`)
  const [editingDraft, setEditingDraft] = useState(false);
  const [editTitle, setEditTitle] = useState("");
  const [editReason, setEditReason] = useState("");
  const [editFromRev, setEditFromRev] = useState("");
  const [editToRev, setEditToRev] = useState("");
  const [editLane, setEditLane] = useState("");
  const [editWorkflowId, setEditWorkflowId] = useState("");
  const [editPriority, setEditPriority] = useState("normal");
  const [editAssignee, setEditAssignee] = useState("");
  const [editDueDate, setEditDueDate] = useState("");
  const [editEffectiveDate, setEditEffectiveDate] = useState("");
  const [editBeforeFileId, setEditBeforeFileId] = useState("");
  const [editAfterFileId, setEditAfterFileId] = useState("");
  const [editBomChanges, setEditBomChanges] = useState<EcoBomChangeDto[]>([]);
  const [editRoutingChanges, setEditRoutingChanges] = useState<EcoRoutingChangeDto[]>([]);

  // Push to Open Work Orders checklist
  const [selectedWoIds, setSelectedWoIds] = useState<string[]>([]);
  const [pushWoSummary, setPushWoSummary] = useState<string | null>(null);
  const [pushWoWarnings, setPushWoWarnings] = useState<Array<Record<string, unknown>>>([]);

  // External Jira link and webhook panel
  const [showJiraPanel, setShowJiraPanel] = useState(false);
  const [jiraExternalIssueKey, setJiraExternalIssueKey] = useState("");
  const [jiraProjectKey, setJiraProjectKey] = useState("ENG");
  const [jiraIssueType, setJiraIssueType] = useState("Task");
  const [jiraWebhookUrl, setJiraWebhookUrl] = useState("");
  const [jiraResult, setJiraResult] = useState<
    (ExportEcoToJiraResponse & { mode?: string | null }) | null
  >(null);

  // Threaded comment input
  const [commentBody, setCommentBody] = useState("");
  const [postingComment, setPostingComment] = useState(false);

  // Reset transient panel state when switching ECOs
  useEffect(() => {
    setSodOverrideContext(null);
    setShowRequestChanges(false);
    setRequestChangesNote("");
    setShowRejectForm(false);
    setRejectReason("");
    setEditingDraft(false);
    setShowJiraPanel(false);
    setJiraExternalIssueKey("");
    setJiraWebhookUrl("");
    setJiraResult(null);
    setPushWoSummary(null);
    setPushWoWarnings([]);
    setCommentBody("");
    setShowLinkSoForm(false);
    setLinkSoId("");
    setLinkSoReason("");
    setLinkSoNotified(false);
    setCadBeforeFileId("");
    setCadAfterFileId("");
    setDrawingModalState(null);
    setShowInlineUpload(false);
    setInlineUploadFile(null);
    setInlineUploadRev("");
    setInlineUploadDocNumber("");
    setInlineUploadDocTouched(false);
    setInlineUploadSetAfterFile(true);
    setShowSubmitMissingConfirm(false);
  }, [ecoId]);

  // Pre-select direct-build open work orders when detail loads
  useEffect(() => {
    if (detail?.open_work_orders) {
      setSelectedWoIds(directBuildWorkOrders.map((w) => w.id));
    }
  }, [detail?.open_work_orders, directBuildWorkOrders]);

  const refreshEco = async () => {
    await Promise.all([
      queryClient.invalidateQueries({ queryKey: ["ecm-ecos", activeTenant] }),
      queryClient.invalidateQueries({ queryKey: ["ecm-eco-detail", activeTenant, ecoId] }),
      queryClient.invalidateQueries({ queryKey: ["ecm-eco-special-order-impact", activeTenant, ecoId] }),
      queryClient.invalidateQueries({ queryKey: ["ecm-eco-comments", activeTenant, ecoId] }),
    ]);
  };

  const handleLinkSalesOrder = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!eco) return;
    const trimmedSo = linkSoId.trim();
    if (!trimmedSo) {
      pushToast({ tone: "warn", title: "Enter or select a Sales Order ID to link" });
      return;
    }
    setBusyAction("link-so");
    try {
      const res = await bomcadApi.linkEcoToSalesOrder(activeTenant, eco.eco_id, {
        company: activeCompany,
        sales_order_id: trimmedSo,
        reason: linkSoReason.trim() || undefined,
        customer_notified: linkSoNotified,
      });
      await refreshEco();
      setShowLinkSoForm(false);
      setLinkSoId("");
      setLinkSoReason("");
      setLinkSoNotified(false);
      const impactOut =
        res.special_order_impact && typeof res.special_order_impact === "object"
          ? (res.special_order_impact as EcoSpecialOrderImpactDto)
          : null;
      const slipDays = Number(impactOut?.max_delivery_slip_days ?? impactOut?.estimated_slip_days ?? 0);
      pushToast({
        tone: "ok",
        title: `Linked ${eco.eco_id} to Sales Order ${trimmedSo}`,
        detail:
          slipDays > 0
            ? `Projected schedule slip: +${slipDays} day(s) across impacted orders.`
            : "Special-order cost and delivery impact updated.",
      });
    } catch (err) {
      reportApiError(`Link ${eco.eco_id} to ${trimmedSo}`, err);
    } finally {
      setBusyAction(null);
    }
  };

  const openEditDraft = () => {
    if (!eco) return;
    const ecoExt = eco as EcoRecordDto & {
      before_file_id?: string | null;
      after_file_id?: string | null;
    };
    setEditTitle(eco.title || "");
    setEditReason(eco.reason || "");
    setEditFromRev(eco.from_rev || "A");
    setEditToRev(eco.to_rev || "B");
    setEditLane(eco.lane || "standard_ccb");
    setEditWorkflowId(eco.workflow_id || detail?.workflow?.workflow_id || "");
    setEditPriority(eco.priority || "normal");
    setEditAssignee(eco.assignee || "");
    setEditDueDate(eco.due_date || "");
    setEditEffectiveDate(eco.effective_date || "");
    const initialBefore = (ecoExt.before_file_id || "").trim();
    const rawAfter = (ecoExt.after_file_id || "").trim();
    const afterFileMeta = rawAfter
      ? (tenantFilesQuery.data?.files ?? []).find((f) => f.file_id === rawAfter)
      : undefined;
    const initialAfter =
      rawAfter && (!afterFileMeta || isEligibleAfterFile(afterFileMeta, initialBefore, eco.from_rev))
        ? rawAfter
        : "";
    setEditBeforeFileId(initialBefore);
    setEditAfterFileId(initialAfter);
    setEditBomChanges((eco.bom_changes ?? []).map((b) => ({ ...b })));
    setEditRoutingChanges((eco.routing_changes ?? []).map((r) => ({ ...r })));
    setEditingDraft(true);
  };

  const handleSaveDraft = async () => {
    if (!eco) return;
    setBusyAction("patch");
    try {
      await bomcadApi.patchEco(activeTenant, eco.eco_id, {
        company: activeCompany,
        title: editTitle.trim() || eco.title,
        reason: editReason.trim() || undefined,
        from_rev: editFromRev.trim() || eco.from_rev,
        to_rev: editToRev.trim() || eco.to_rev,
        before_file_id: editBeforeFileId.trim(),
        after_file_id: editAfterFileId.trim(),
        lane: editLane || undefined,
        workflow_id: editWorkflowId || undefined,
        priority: editPriority || undefined,
        assignee: editAssignee.trim() || undefined,
        due_date: editDueDate.trim() || undefined,
        effective_date: editEffectiveDate.trim() || undefined,
        bom_changes: editBomChanges.filter((b) => b.part_id.trim().length > 0),
        routing_changes: editRoutingChanges.filter((r) => Number(r.seq) > 0),
      });
      await refreshEco();
      setEditingDraft(false);
      pushToast({ tone: "ok", title: `Saved changes to ${eco.eco_id}` });
    } catch (err) {
      reportApiError(`Update ${eco.eco_id}`, err);
    } finally {
      setBusyAction(null);
    }
  };

  const handleAttachAfterFile = async (file: TenantFileMeta) => {
    if (!eco) return;
    if (!isEligibleAfterFile(file, ecoBeforeFileId, eco.from_rev)) {
      pushToast({
        tone: "warn",
        title: "File cannot be set as ECO After File",
        detail:
          "Choose a revised 3D CAD file that differs from the Before File and is not a released baseline or 2D PDF.",
      });
      return;
    }
    setBusyAction("attach-after-file");
    try {
      await bomcadApi.patchEco(activeTenant, eco.eco_id, {
        company: activeCompany,
        after_file_id: file.file_id,
      });
      await refreshEco();
      pushToast({
        tone: "ok",
        title: `Set ${file.filename} as ECO After File`,
        detail: `${eco.eco_id} now references ${file.filename} (${formatRevDisplay(file.revision)}).`,
      });
    } catch (err) {
      reportApiError(`Attach ${file.filename} to ${eco.eco_id}`, err);
    } finally {
      setBusyAction(null);
    }
  };

  const handleSubmitForReview = async (confirmWithMissing = false) => {
    if (!eco) return;
    if (!confirmWithMissing && hasMissingArtifacts) {
      setShowSubmitMissingConfirm(true);
      return;
    }
    setShowSubmitMissingConfirm(false);
    setBusyAction("submit");
    try {
      const res = await bomcadApi.submitEco(activeTenant, eco.eco_id, {
        company: activeCompany,
        workflow_id: eco.workflow_id || detail?.workflow?.workflow_id || undefined,
      });
      await refreshEco();
      pushToast({
        tone: "ok",
        title: `Submitted ${eco.eco_id} for CCB review`,
        detail: res.workflow ? `Routed to "${res.workflow.name}" (${res.checklist.length} checklist items).` : undefined,
      });
    } catch (err) {
      reportApiError(`Submit ${eco.eco_id}`, err);
    } finally {
      setBusyAction(null);
    }
  };

  const handleApprove = async (singleOwnerOverride = false) => {
    if (!eco) return;
    setBusyAction("approve");
    setSodOverrideContext(null);
    try {
      const res = await bomcadApi.approveEco(activeTenant, eco.eco_id, {
        company: activeCompany,
        note: singleOwnerOverride
          ? "Approved via Single-Owner Admin Override"
          : "Approved in Engineering Review",
        single_owner_override: singleOwnerOverride,
      });
      await refreshEco();
      pushToast({
        tone: "ok",
        title: `Approved ${eco.eco_id}`,
        detail: res.single_owner_override
          ? "Single-Owner Admin Override logged in ECO audit comments."
          : "Ready to implement and release.",
      });
    } catch (err) {
      if (!singleOwnerOverride && isSelfApprovalError(err)) {
        setSodOverrideContext({ kind: "approve" });
        pushToast({
          tone: "warn",
          title: "Independent reviewer required",
          detail: "You drafted this ECO. Another reviewer can approve, or use Single-Owner Admin Override if you are the sole owner.",
        });
      } else {
        reportApiError(`Approve ${eco.eco_id}`, err);
      }
    } finally {
      setBusyAction(null);
    }
  };

  const handleRequestChanges = async () => {
    if (!eco || !requestChangesNote.trim()) {
      pushToast({ tone: "warn", title: "Enter a note describing the requested changes" });
      return;
    }
    setBusyAction("request_changes");
    try {
      await bomcadApi.requestEcoChanges(activeTenant, eco.eco_id, {
        company: activeCompany,
        note: requestChangesNote.trim(),
      });
      await refreshEco();
      setShowRequestChanges(false);
      setRequestChangesNote("");
      pushToast({ tone: "ok", title: `Returned ${eco.eco_id} for changes` });
    } catch (err) {
      reportApiError(`Request changes on ${eco.eco_id}`, err);
    } finally {
      setBusyAction(null);
    }
  };

  const handleReject = async () => {
    if (!eco || !rejectReason.trim()) {
      pushToast({ tone: "warn", title: "A rejection reason is required" });
      return;
    }
    setBusyAction("reject");
    try {
      await bomcadApi.rejectEco(activeTenant, eco.eco_id, {
        company: activeCompany,
        reason: rejectReason.trim(),
      });
      await refreshEco();
      setShowRejectForm(false);
      setRejectReason("");
      pushToast({ tone: "ok", title: `Rejected ${eco.eco_id}` });
    } catch (err) {
      reportApiError(`Reject ${eco.eco_id}`, err);
    } finally {
      setBusyAction(null);
    }
  };

  const handleStageSignoff = async (
    stageId: string,
    stageName: string,
    decision: "approved" | "changes_requested" | "rejected",
    role?: string,
    singleOwnerOverride = false,
  ) => {
    if (!eco) return;
    const comment = stageComments[stageId]?.trim() || undefined;
    setBusyAction(`signoff-${stageId}`);
    setSodOverrideContext(null);
    try {
      const res = await bomcadApi.signoffEco(activeTenant, eco.eco_id, {
        company: activeCompany,
        stage_id: stageId,
        stage_name: stageName,
        role,
        decision,
        comment,
        single_owner_override: singleOwnerOverride,
      });
      await refreshEco();
      setStageComments((prev) => ({ ...prev, [stageId]: "" }));
      pushToast({
        tone: "ok",
        title: `Recorded ${decision.replace(/_/g, " ")} for ${stageName}`,
        detail: res.auto_approved
          ? `All required CCB stages and checklist items complete — ${eco.eco_id} is now approved.`
          : res.remaining_stages.length > 0
            ? `${res.remaining_stages.length} stage(s) remaining.`
            : undefined,
      });
    } catch (err) {
      if (!singleOwnerOverride && decision === "approved" && isSelfApprovalError(err)) {
        setSodOverrideContext({ kind: "signoff", stageId, stageName, role, comment });
        pushToast({
          tone: "warn",
          title: "Independent reviewer required for this stage",
          detail: "Use Single-Owner Admin Override below if you are the sole workspace owner.",
        });
      } else {
        reportApiError(`Sign-off ${stageName}`, err);
      }
    } finally {
      setBusyAction(null);
    }
  };

  const handleToggleChecklist = async (itemId: string, nextCompleted: boolean) => {
    if (!eco) return;
    setBusyAction(`chk-${itemId}`);
    try {
      const res = await bomcadApi.updateEcoChecklistItem(activeTenant, eco.eco_id, itemId, {
        company: activeCompany,
        completed: nextCompleted,
      });
      await refreshEco();
      if (res.auto_approved) {
        pushToast({
          tone: "ok",
          title: `Checklist complete — ${eco.eco_id} approved`,
          detail: "All required checklist items and CCB stages are now satisfied.",
        });
      }
    } catch (err) {
      reportApiError("Update checklist item", err);
    } finally {
      setBusyAction(null);
    }
  };

  const handleDownloadPacketPdf = async () => {
    if (!eco) return;
    setBusyAction("packet-pdf");
    try {
      const res = await bomcadApi.downloadEcoPacketPdf(activeTenant, eco.eco_id);
      triggerBlobDownload(res.blob, res.filename || `${eco.eco_id}-packet.pdf`);
      pushToast({ tone: "ok", title: `Downloaded ${eco.eco_id} ECO Packet PDF` });
    } catch (err) {
      reportApiError(`Download ${eco.eco_id} packet PDF`, err);
    } finally {
      setBusyAction(null);
    }
  };

  const handlePushToWorkOrders = async () => {
    if (!eco) return;
    const directIds = new Set(directBuildWorkOrders.map((w) => w.id));
    const directSelectedIds = selectedWoIds.filter((id) => directIds.has(id));
    if (directSelectedIds.length === 0) {
      pushToast({ tone: "warn", title: "Select at least one direct-build work order" });
      return;
    }
    setBusyAction("push-wo");
    try {
      const res = (await bomcadApi.pushEcoToWorkOrders(activeTenant, eco.eco_id, {
        company: activeCompany,
        work_order_ids: directSelectedIds,
      })) as Awaited<ReturnType<typeof bomcadApi.pushEcoToWorkOrders>> & {
        wip_cutover_warnings?: Array<Record<string, unknown>>;
      };
      await Promise.all([
        refreshEco(),
        queryClient.invalidateQueries({ queryKey: ["master", activeTenant, "work-orders"] }),
      ]);
      const warnings = Array.isArray(res.wip_cutover_warnings) ? res.wip_cutover_warnings : [];
      setPushWoWarnings(warnings);
      const summary = `Updated ${res.updated_count} work order(s)${
        res.updated_work_order_ids.length > 0 ? `: ${res.updated_work_order_ids.join(", ")}` : ""
      }${res.skipped_work_order_ids.length > 0 ? ` (${res.skipped_work_order_ids.length} skipped)` : ""}.`;
      setPushWoSummary(summary);
      pushToast({
        tone: warnings.length > 0 ? "warn" : "ok",
        title: "Pushed BOM redlines to open work orders",
        detail:
          warnings.length > 0
            ? `${summary} ${warnings.length} WIP cutover warning(s) flagged.`
            : summary,
      });
    } catch (err) {
      reportApiError("Push BOM redlines to work orders", err);
    } finally {
      setBusyAction(null);
    }
  };

  const handleExportJira = async () => {
    if (!eco) return;
    const trimmedKey = jiraExternalIssueKey.trim();
    const trimmedWebhook = jiraWebhookUrl.trim();
    if (!trimmedKey && !trimmedWebhook) {
      pushToast({
        tone: "warn",
        title: "Enter a Jira issue key or webhook URL",
        detail:
          "Provide an existing external Jira issue key to link, or a webhook URL to deliver the ECO payload.",
      });
      return;
    }
    setBusyAction("jira");
    try {
      const res = (await bomcadApi.exportEcoToJira(activeTenant, {
        company: activeCompany,
        eco_id: eco.eco_id,
        project_key: jiraProjectKey.trim() || "ENG",
        issue_type: jiraIssueType.trim() || "Task",
        base_url: typeof window !== "undefined" ? window.location.origin : undefined,
        ...(trimmedKey
          ? { external_issue_key: trimmedKey, stamp_issue_key: true }
          : { stamp_issue_key: false }),
        ...(trimmedWebhook ? { webhook_url: trimmedWebhook } : {}),
      })) as ExportEcoToJiraResponse & { mode?: string | null };
      setJiraResult(res);
      await refreshEco();
      const modeLower = (res.mode ?? "").trim().toLowerCase();
      const webhookFailed =
        modeLower === "webhook_failed" ||
        (Boolean(trimmedWebhook) && res.webhook_delivered === false) ||
        Boolean(res.webhook_error);
      const webhookSent = modeLower === "webhook_sent" || res.webhook_delivered === true;
      const linkedKey = res.external_issue_key?.trim() || "";
      const detailParts = [
        res.webhook_error ? `Error: ${res.webhook_error}` : "",
        res.message?.trim() || "",
        linkedKey ? `Linked key ${linkedKey}` : "",
      ].filter(Boolean);
      if (webhookFailed) {
        pushToast({
          tone: "warn",
          title: `Webhook delivery failed${
            res.webhook_http_status ? ` (HTTP ${res.webhook_http_status})` : ""
          }`,
          detail: detailParts.join(" · ") || "The remote webhook endpoint did not accept the payload.",
        });
      } else if (webhookSent) {
        pushToast({
          tone: "ok",
          title: `Webhook delivered${
            res.webhook_http_status ? ` (HTTP ${res.webhook_http_status})` : ""
          }`,
          detail: detailParts.join(" · ") || `Delivered ${eco.eco_id} payload.`,
        });
      } else if (linkedKey) {
        pushToast({
          tone: "ok",
          title: `Linked Jira issue ${linkedKey}`,
          detail: detailParts.join(" · ") || `Saved external key on ${eco.eco_id}.`,
        });
      } else {
        pushToast({
          tone: "info",
          title: `Updated Jira / webhook tracking for ${eco.eco_id}`,
          detail: detailParts.join(" · ") || undefined,
        });
      }
    } catch (err) {
      reportApiError("Link Jira issue / send webhook", err);
    } finally {
      setBusyAction(null);
    }
  };

  const buildJiraPayload = (): Record<string, unknown> => {
    if (jiraResult?.payload && Object.keys(jiraResult.payload).length > 0) {
      return jiraResult.payload;
    }
    const projectKey = jiraProjectKey.trim() || "ENG";
    const issueType = jiraIssueType.trim() || "Task";
    return {
      fields: {
        project: { key: projectKey },
        issuetype: { name: issueType },
        summary: eco ? `[${eco.eco_id}] ${eco.title}` : "Engineering Change Order",
        priority: { name: (eco?.priority || "normal").replace(/\b\w/g, (c) => c.toUpperCase()) },
        labels: [
          "bomcad-eco",
          eco?.lane || "standard_ccb",
          ...(eco?.part_id ? [eco.part_id] : []),
        ],
        description: eco
          ? [
              `ECO: ${eco.eco_id} (${formatEcoStatus(eco.status)})`,
              `Part: ${eco.part_id} (Rev ${eco.from_rev} -> ${eco.to_rev})`,
              eco.reason ? `Reason: ${eco.reason}` : "",
              eco.sales_order_id ? `Sales Order: ${eco.sales_order_id}` : "",
              eco.effective_date
                ? `${showSapCodes ? "Effective Date (DATUV)" : "Effective Date"}: ${eco.effective_date}`
                : "",
              `BOM Redlines: ${(eco.bom_changes ?? []).length} · Routing Changes: ${(eco.routing_changes ?? []).length}`,
              `Deep Link: bomcad://${activeTenant}/engineering/eco/${eco.eco_id}`,
            ]
              .filter(Boolean)
              .join("\n")
          : "",
      },
      bomcad: {
        tenant: activeTenant,
        company: activeCompany,
        eco_id: eco?.eco_id,
        part_id: eco?.part_id,
        from_rev: eco?.from_rev,
        to_rev: eco?.to_rev,
        external_issue_key: jiraResult?.external_issue_key ?? eco?.external_issue_key ?? null,
      },
    };
  };

  const handleDownloadJiraJson = () => {
    if (!eco) return;
    const payload = buildJiraPayload();
    const blob = new Blob([JSON.stringify(payload, null, 2)], { type: "application/json" });
    triggerBlobDownload(blob, `${eco.eco_id}-jira.json`);
    pushToast({ tone: "ok", title: `Downloaded ${eco.eco_id}-jira.json` });
  };

  const handleDownloadJiraCsv = () => {
    if (!eco) return;
    const headers = [
      "Summary",
      "Issue Type",
      "Project Key",
      "Priority",
      "Status",
      "Assignee",
      "Due Date",
      "Part ID",
      "Revision",
      "Effective Date",
      "Sales Order",
      "External Issue Key",
      "Description",
    ];
    const row = [
      `[${eco.eco_id}] ${eco.title}`,
      jiraIssueType.trim() || "Task",
      jiraProjectKey.trim() || "ENG",
      eco.priority || "normal",
      formatEcoStatus(eco.status),
      eco.assignee || "",
      eco.due_date || "",
      eco.part_id,
      `${eco.from_rev} -> ${eco.to_rev}`,
      eco.effective_date || "",
      eco.sales_order_id || "",
      jiraResult?.external_issue_key ?? eco.external_issue_key ?? "",
      eco.reason || "",
    ];
    const csv = `${headers.map(csvCell).join(",")}\r\n${row.map(csvCell).join(",")}\r\n`;
    const blob = new Blob([csv], { type: "text/csv;charset=utf-8" });
    triggerBlobDownload(blob, `${eco.eco_id}-jira.csv`);
    pushToast({ tone: "ok", title: `Downloaded ${eco.eco_id}-jira.csv` });
  };

  const handleCopyJiraPayload = async () => {
    if (!eco) return;
    const text = JSON.stringify(buildJiraPayload(), null, 2);
    try {
      await navigator.clipboard.writeText(text);
      pushToast({ tone: "ok", title: "Copied JIRA payload JSON to clipboard" });
    } catch {
      pushToast({ tone: "warn", title: "Clipboard unavailable — use Download JIRA JSON instead" });
    }
  };

  const handlePostComment = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!eco || !commentBody.trim()) return;
    setPostingComment(true);
    try {
      await bomcadApi.postEcoComment(activeTenant, eco.eco_id, {
        company: activeCompany,
        body: commentBody.trim(),
      });
      setCommentBody("");
      await refreshEco();
    } catch (err) {
      reportApiError("Post ECO comment", err);
    } finally {
      setPostingComment(false);
    }
  };

  const comments = Array.isArray(commentsQuery.data?.comments)
    ? commentsQuery.data.comments
    : Array.isArray(detail?.comments)
      ? detail.comments
      : [];
  const auditEvents: EcoAuditEvent[] = Array.isArray(detail?.audit_events)
    ? detail.audit_events
    : [];
  const signoffs = Array.isArray(detail?.signoffs) ? detail.signoffs : [];
  const checklist = Array.isArray(detail?.checklist) ? detail.checklist : [];
  const currentBomLines = Array.isArray(detail?.current_bom_lines) ? detail.current_bom_lines : [];
  const openPoExposure = Array.isArray(detail?.open_po_exposure)
    ? (detail.open_po_exposure as Array<Record<string, unknown>>)
    : [];
  const approvalProgress = detail?.approval_progress ?? {
    ready_to_approve: false,
    remaining_stages: [],
    incomplete_required_checklist_count: 0,
  };
  const missingArtifacts: string[] = Array.isArray(approvalProgress.missing_required_artifacts)
    ? approvalProgress.missing_required_artifacts
    : [];
  const { missingArtifactReasonMap, extraArtifactReasons } = useMemo(() => {
    const reasonMap = new Map<string, string>();
    const extras: string[] = [];
    const raw = (approvalProgress as { missing_required_artifact_reasons?: unknown })
      .missing_required_artifact_reasons;
    if (Array.isArray(raw)) {
      for (const entry of raw) {
        if (typeof entry === "string" && entry.trim()) {
          extras.push(entry.trim());
        } else if (entry && typeof entry === "object") {
          const rec = entry as Record<string, unknown>;
          const key = String(rec.artifact ?? rec.code ?? "").trim().toLowerCase();
          const reason = String(rec.reason ?? rec.message ?? "").trim();
          if (key && reason) reasonMap.set(key, reason);
          else if (reason) extras.push(reason);
        }
      }
    } else if (raw && typeof raw === "object") {
      for (const [k, v] of Object.entries(raw as Record<string, unknown>)) {
        const key = k.trim().toLowerCase();
        const reason = typeof v === "string" ? v.trim() : "";
        if (key && reason) reasonMap.set(key, reason);
      }
    }
    return { missingArtifactReasonMap: reasonMap, extraArtifactReasons: extras };
  }, [approvalProgress]);
  const hasMissingArtifacts =
    missingArtifacts.length > 0 ||
    missingArtifactReasonMap.size > 0 ||
    extraArtifactReasons.length > 0;
  const fitGateFailures: Array<Record<string, unknown>> = Array.isArray(detail?.fit_gate_failures)
    ? (detail.fit_gate_failures as Array<Record<string, unknown>>)
    : Array.isArray(approvalProgress.fit_gate_failures)
      ? (approvalProgress.fit_gate_failures as Array<Record<string, unknown>>)
      : [];

  const bomDiffRows = useMemo(() => {
    const beforeRaw = Array.isArray(detail?.before_bom)
      ? (detail.before_bom as Array<Record<string, unknown>>)
      : [];
    const afterRaw = Array.isArray(detail?.after_bom)
      ? (detail.after_bom as Array<Record<string, unknown>>)
      : [];
    const beforeMap = new Map<string, ParsedBomDiffLine>();
    for (const raw of beforeRaw) {
      const parsed = parseRevisionBomLine(raw);
      if (parsed) beforeMap.set(parsed.componentPartId, parsed);
    }
    const afterMap = new Map<string, ParsedBomDiffLine>();
    for (const raw of afterRaw) {
      const parsed = parseRevisionBomLine(raw);
      if (parsed) afterMap.set(parsed.componentPartId, parsed);
    }
    const allIds = Array.from(new Set([...beforeMap.keys(), ...afterMap.keys()]));
    return allIds.map((partId) => {
      const before = beforeMap.get(partId) ?? null;
      const after = afterMap.get(partId) ?? null;
      const beforeExt = before ? before.qty * before.unitCost : 0;
      const afterExt = after ? after.qty * after.unitCost : 0;
      const deltaExt = afterExt - beforeExt;
      const kind: "added" | "removed" | "changed" | "unchanged" =
        !before && after
          ? "added"
          : before && !after
            ? "removed"
            : before && after && (Math.abs(before.qty - after.qty) > 1e-6 || before.unit !== after.unit)
              ? "changed"
              : "unchanged";
      return {
        partId,
        kind,
        before,
        after,
        unitCost: after?.unitCost ?? before?.unitCost ?? 0,
        deltaExt,
      };
    });
  }, [detail?.after_bom, detail?.before_bom]);

  const timelineItems = useMemo(() => {
    const items: Array<
      | { kind: "comment"; sortKey: string; id: string; comment: (typeof comments)[number] }
      | { kind: "audit"; sortKey: string; id: string; event: EcoAuditEvent }
    > = [];
    for (const c of comments) {
      items.push({
        kind: "comment",
        sortKey: c.created_at || "",
        id: `comment-${c.id}`,
        comment: c,
      });
    }
    for (let i = 0; i < auditEvents.length; i += 1) {
      const ev = auditEvents[i];
      items.push({
        kind: "audit",
        sortKey: ev.occurred_at || ev.recorded_at || "",
        id: `audit-${ev.id || ev.seq || i}`,
        event: ev,
      });
    }
    return items.sort((a, b) => a.sortKey.localeCompare(b.sortKey));
  }, [auditEvents, comments]);

  const whereUsedParents = Array.isArray(whereUsedQuery.data?.parents)
    ? whereUsedQuery.data.parents
    : [];
  const statusLower = String(eco?.status ?? "draft").toLowerCase();
  const canEditDraft = canEditEng && (statusLower === "draft" || statusLower === "changes_requested");
  const canUploadArtifact =
    !caps.is_agent &&
    (canEditEng || caps.can_manage_quality || caps.is_admin) &&
    (statusLower === "draft" || statusLower === "changes_requested" || statusLower === "in_review");
  const canLinkJira = canEditDraft || canEditEng || caps.can_write_draft;
  const canPushToWorkOrders =
    canPushWoCap && (statusLower === "approved" || statusLower === "implemented");

  const openInlineArtifactUpload = (preferredKind?: "cad" | "drawing") => {
    if (!eco || !canUploadArtifact) return;
    setShowSubmitMissingConfirm(false);
    setShowInlineUpload(true);
    setInlineUploadRev((prev) => prev.trim() || eco.to_rev || "B");
    if (!inlineUploadDocTouched) {
      const prefix = preferredKind === "drawing" ? "DRW" : "CAD";
      setInlineUploadDocNumber(`${prefix}-${eco.part_id}`);
    }
    window.setTimeout(() => {
      const panel = inlineUploadPanelRef.current;
      if (panel && typeof panel.scrollIntoView === "function") {
        panel.scrollIntoView({ behavior: "smooth", block: "nearest" });
      }
      inlineUploadInputRef.current?.focus();
    }, 0);
  };

  const handleInlineArtifactFileChange = (file: File | null) => {
    setInlineUploadFile(file);
    if (!file || !eco) return;
    const lower = file.name.toLowerCase();
    const isPdf = lower.endsWith(".pdf") || (file.type || "").toLowerCase().includes("pdf");
    if (!inlineUploadDocTouched) {
      setInlineUploadDocNumber(`${isPdf ? "DRW" : "CAD"}-${eco.part_id}`);
    }
  };

  const handleInlineArtifactUpload = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!eco || !canUploadArtifact) return;
    if (!inlineUploadFile) {
      pushToast({ tone: "warn", title: "Choose a 3D CAD model or 2D drawing PDF to upload" });
      return;
    }
    const lower = inlineUploadFile.name.toLowerCase();
    const isPdf =
      lower.endsWith(".pdf") || (inlineUploadFile.type || "").toLowerCase().includes("pdf");
    const isCad =
      !isPdf &&
      (isLocalDirectCadFormat(inlineUploadFile.name) ||
        requiresServerCadConversion(inlineUploadFile.name));
    const targetRev = inlineUploadRev.trim() || eco.to_rev || "B";
    setBusyAction("upload-artifact");
    try {
      const buf = await inlineUploadFile.arrayBuffer();
      const uploaded = await bomcadApi.uploadFile(activeTenant, {
        company: activeCompany,
        filename: inlineUploadFile.name,
        mime_type:
          inlineUploadFile.type || (isPdf ? "application/pdf" : "application/octet-stream"),
        content_base64: arrayBufferToBase64(buf),
        linked_entity_kind: isPdf ? "drawing" : "cad_model",
        linked_entity_id: eco.part_id,
        doc_number: inlineUploadDocNumber.trim() || undefined,
        revision: targetRev,
        pdm_state: "in_work",
        eco_id: eco.eco_id,
      });

      let attachedAsAfterFile = false;
      if (isCad && canEditDraft && inlineUploadSetAfterFile) {
        await bomcadApi.patchEco(activeTenant, eco.eco_id, {
          company: activeCompany,
          after_file_id: uploaded.file_id,
        });
        attachedAsAfterFile = true;
      }

      await Promise.all([
        queryClient.invalidateQueries({ queryKey: ["tenant-files", activeTenant] }),
        refreshEco(),
      ]);

      setInlineUploadFile(null);
      setInlineUploadDocTouched(false);
      setShowInlineUpload(false);
      if (inlineUploadInputRef.current) {
        inlineUploadInputRef.current.value = "";
      }
      pushToast({
        tone: "ok",
        title: `Uploaded ${uploaded.filename} to ${eco.eco_id}`,
        detail: `${eco.part_id} · Rev ${targetRev}${
          attachedAsAfterFile ? " · set as ECO After File" : ""
        }.`,
      });
    } catch (err) {
      reportApiError(`Upload artifact to ${eco.eco_id}`, err);
    } finally {
      setBusyAction(null);
    }
  };

  const matchesAnyWorkflowStage = useMemo(() => {
    const stages = detail?.workflow?.stages;
    if (!Array.isArray(stages) || stages.length === 0) return false;
    return stages.some(
      (st) => userMatchesCcbStage(activeRoles, caps, extractStageRoles(st as ExtendedStageDto)).allowed,
    );
  }, [activeRoles, caps, detail?.workflow?.stages]);

  const canPostComment =
    !caps.is_agent &&
    (caps.can_write_draft || canReviewEco || canApproveEco || matchesAnyWorkflowStage || caps.is_admin);

  const affectedPartSet = useMemo(() => {
    const set = new Set<string>();
    if (eco?.part_id?.trim()) set.add(eco.part_id.trim().toLowerCase());
    const rawAffected = (eco as (EcoRecordDto & { affected_parts?: unknown }) | null)?.affected_parts;
    if (Array.isArray(rawAffected)) {
      for (const p of rawAffected) {
        if (typeof p === "string" && p.trim()) set.add(p.trim().toLowerCase());
      }
    }
    for (const ch of eco?.bom_changes ?? []) {
      if (ch.part_id?.trim()) set.add(ch.part_id.trim().toLowerCase());
      if (ch.replacement_part_id?.trim()) set.add(ch.replacement_part_id.trim().toLowerCase());
    }
    return set;
  }, [eco]);

  const ecoExtFiles = (eco ?? {}) as Partial<EcoRecordDto> & {
    before_file_id?: string | null;
    after_file_id?: string | null;
  };
  const ecoBeforeFileId = (ecoExtFiles.before_file_id ?? "").trim();
  const ecoAfterFileId = (ecoExtFiles.after_file_id ?? "").trim();

  const { ecoPartVaultFiles, ecoOtherVaultFiles } = useMemo(() => {
    const all = (tenantFilesQuery.data?.files ?? []).filter(
      (f) => (f.linked_entity_kind ?? "").trim().toLowerCase() !== "configurator_quote",
    );
    if (!eco) return { ecoPartVaultFiles: [] as TenantFileMeta[], ecoOtherVaultFiles: all };
    const ecoLower = eco.eco_id.trim().toLowerCase();
    const partLower = eco.part_id.trim().toLowerCase();
    const matched: TenantFileMeta[] = [];
    const other: TenantFileMeta[] = [];
    for (const f of all) {
      const linked = (f.linked_entity_id ?? "").trim().toLowerCase();
      const cadPart = ((f as TenantFileMeta & { cad_part_id?: string | null }).cad_part_id ?? "")
        .trim()
        .toLowerCase();
      const isMatch =
        f.file_id === ecoBeforeFileId ||
        f.file_id === ecoAfterFileId ||
        (f.eco_id ?? "").trim().toLowerCase() === ecoLower ||
        (linked !== "" && (affectedPartSet.has(linked) || linked === ecoLower)) ||
        (cadPart !== "" && affectedPartSet.has(cadPart)) ||
        (partLower !== "" && f.filename.toLowerCase().includes(partLower));
      if (isMatch) matched.push(f);
      else other.push(f);
    }
    return { ecoPartVaultFiles: matched, ecoOtherVaultFiles: other };
  }, [affectedPartSet, eco, ecoAfterFileId, ecoBeforeFileId, tenantFilesQuery.data]);

  const editFromRevEffective = editFromRev.trim() || eco?.from_rev || "";
  const editBeforeIdTrimmed = editBeforeFileId.trim();
  const editAfterPartVaultFiles = useMemo(
    () =>
      ecoPartVaultFiles.filter((f) =>
        isEligibleAfterFile(f, editBeforeIdTrimmed, editFromRevEffective),
      ),
    [ecoPartVaultFiles, editBeforeIdTrimmed, editFromRevEffective],
  );
  const editAfterOtherVaultFiles = useMemo(
    () =>
      ecoOtherVaultFiles.filter((f) =>
        isEligibleAfterFile(f, editBeforeIdTrimmed, editFromRevEffective),
      ),
    [ecoOtherVaultFiles, editBeforeIdTrimmed, editFromRevEffective],
  );

  useEffect(() => {
    if (!editingDraft || !editAfterFileId || !tenantFilesQuery.data) return;
    const stillEligible =
      editAfterPartVaultFiles.some((f) => f.file_id === editAfterFileId) ||
      editAfterOtherVaultFiles.some((f) => f.file_id === editAfterFileId);
    if (!stillEligible) {
      setEditAfterFileId("");
    }
  }, [
    editAfterFileId,
    editAfterOtherVaultFiles,
    editAfterPartVaultFiles,
    editingDraft,
    tenantFilesQuery.data,
  ]);

  const ecoScopedFiles = useMemo<TenantFileMeta[]>(() => {
    const all = (tenantFilesQuery.data?.files ?? []).filter(
      (f) => (f.linked_entity_kind ?? "").trim().toLowerCase() !== "configurator_quote",
    );
    if (!eco) return [];
    const ecoExt = eco as EcoRecordDto & { before_file_id?: string | null; after_file_id?: string | null };
    const explicitFileIds = new Set(
      [ecoExt.before_file_id, ecoExt.after_file_id]
        .filter((v): v is string => typeof v === "string" && v.trim().length > 0)
        .map((v) => v.trim()),
    );
    const ecoLower = eco.eco_id.trim().toLowerCase();
    const primaryLower = eco.part_id.trim().toLowerCase();
    return all
      .filter((f) => {
        if (explicitFileIds.has(f.file_id)) return true;
        if ((f.eco_id ?? "").trim().toLowerCase() === ecoLower) return true;
        const linkedId = (f.linked_entity_id ?? "").trim().toLowerCase();
        if (linkedId && (affectedPartSet.has(linkedId) || linkedId === ecoLower)) return true;
        const cadPartId = ((f as TenantFileMeta & { cad_part_id?: string | null }).cad_part_id ?? "")
          .trim()
          .toLowerCase();
        if (cadPartId && affectedPartSet.has(cadPartId)) return true;
        return false;
      })
      .sort((a, b) => {
        const aPrimary = (a.linked_entity_id ?? "").trim().toLowerCase() === primaryLower ? 0 : 1;
        const bPrimary = (b.linked_entity_id ?? "").trim().toLowerCase() === primaryLower ? 0 : 1;
        if (aPrimary !== bPrimary) return aPrimary - bPrimary;
        return (a.uploaded_at || "").localeCompare(b.uploaded_at || "");
      });
  }, [affectedPartSet, eco, tenantFilesQuery.data]);

  const ecoCadFiles = useMemo(
    () => ecoScopedFiles.filter(isCadModelFile),
    [ecoScopedFiles],
  );
  const ecoDrawingFiles = useMemo(
    () => ecoScopedFiles.filter(isPdfDrawingFile),
    [ecoScopedFiles],
  );

  useEffect(() => {
    if (!eco || ecoCadFiles.length === 0) {
      setCadBeforeFileId("");
      setCadAfterFileId("");
      return;
    }
    const ecoExt = eco as EcoRecordDto & { before_file_id?: string | null; after_file_id?: string | null };
    const fromRevLower = (eco.from_rev ?? "").trim().toLowerCase();
    const toRevLower = (eco.to_rev ?? "").trim().toLowerCase();
    const preferredBefore =
      (ecoExt.before_file_id
        ? ecoCadFiles.find((f) => f.file_id === ecoExt.before_file_id)
        : undefined) ??
      (fromRevLower
        ? ecoCadFiles.find((f) => (f.revision ?? "").trim().toLowerCase() === fromRevLower)
        : undefined) ??
      ecoCadFiles[0];
    const preferredAfter =
      (ecoExt.after_file_id
        ? ecoCadFiles.find(
            (f) =>
              f.file_id === ecoExt.after_file_id &&
              isEligibleAfterFile(f, preferredBefore?.file_id ?? "", eco.from_rev),
          )
        : undefined) ??
      (toRevLower
        ? ecoCadFiles.find(
            (f) =>
              isEligibleAfterFile(f, preferredBefore?.file_id ?? "", eco.from_rev) &&
              (f.revision ?? "").trim().toLowerCase() === toRevLower,
          )
        : undefined) ??
      ecoCadFiles.find((f) => isEligibleAfterFile(f, preferredBefore?.file_id ?? "", eco.from_rev)) ??
      ecoCadFiles.find((f) => f.file_id !== preferredBefore?.file_id) ??
      preferredBefore;
    setCadBeforeFileId((prev) =>
      prev && ecoCadFiles.some((f) => f.file_id === prev) ? prev : (preferredBefore?.file_id ?? ""),
    );
    setCadAfterFileId((prev) =>
      prev && ecoCadFiles.some((f) => f.file_id === prev) ? prev : (preferredAfter?.file_id ?? ""),
    );
  }, [eco, ecoCadFiles]);

  const ecoRedlinesQuery = useQuery({
    queryKey: ["eco-drawing-redlines", activeTenant, ecoId, ecoDrawingFiles.map((f) => f.file_id).join(",")],
    queryFn: async () => {
      const targetFiles = ecoDrawingFiles.slice(0, 4);
      const lists = await Promise.all(
        targetFiles.map(async (f) => {
          try {
            const res = await bomcadApi.listFileRedlines(activeTenant, f.file_id);
            const raw = Array.isArray(res?.redlines) ? (res.redlines as EcoDrawingRedlineItem[]) : [];
            return raw.map((r) => ({ ...r, file_id: r.file_id || f.file_id, filename: f.filename }));
          } catch {
            return [] as EcoDrawingRedlineItem[];
          }
        }),
      );
      return lists.flat();
    },
    enabled: Boolean(ecoId) && liveAuthenticated && ecoDrawingFiles.length > 0,
    retry: false,
  });

  const ecoDrawingRedlines = ecoRedlinesQuery.data ?? [];
  const selectedBeforeCad = ecoCadFiles.find((f) => f.file_id === cadBeforeFileId) ?? ecoCadFiles[0] ?? null;
  const selectedAfterCad = ecoCadFiles.find((f) => f.file_id === cadAfterFileId) ?? ecoCadFiles[1] ?? selectedBeforeCad;

  const hasDistinctCadPair = Boolean(
    eco &&
      liveAuthenticated &&
      ecoCadFiles.length >= 2 &&
      selectedBeforeCad &&
      selectedAfterCad &&
      selectedBeforeCad.file_id !== selectedAfterCad.file_id,
  );

  const eco3dDiffQuery = useQuery({
    queryKey: [
      "eco-drawer-3d-diff",
      activeTenant,
      eco?.eco_id,
      eco?.process_kind ?? "subtractive_cnc",
      selectedBeforeCad?.file_id,
      selectedAfterCad?.file_id,
    ],
    queryFn: async () => {
      const res = await bomcadApi.cadCompareEco(activeTenant, {
        company: activeCompany,
        eco_id: eco!.eco_id,
        part_id: eco!.part_id,
        from_rev: eco!.from_rev || "A",
        to_rev: eco!.to_rev || "B",
        process_kind: eco!.process_kind || "subtractive_cnc",
        before_file_id: selectedBeforeCad!.file_id,
        after_file_id: selectedAfterCad!.file_id,
      });
      return parseVolumetricDiff(res);
    },
    enabled: hasDistinctCadPair,
    staleTime: 60_000,
    retry: false,
  });

  const workflowVersion = useMemo(() => {
    const wfRec = detail?.workflow as ({ version?: number } & Record<string, unknown>) | null | undefined;
    const raw = eco?.workflow_version ?? detailRecord?.workflow_version ?? wfRec?.version;
    const n = Number(raw);
    return Number.isFinite(n) && n > 0 ? n : null;
  }, [detail?.workflow, detailRecord?.workflow_version, eco?.workflow_version]);

  const activeStageName = useMemo(() => {
    const raw = eco?.active_stage_name ?? detailRecord?.active_stage_name;
    return typeof raw === "string" && raw.trim() ? raw.trim() : null;
  }, [detailRecord?.active_stage_name, eco?.active_stage_name]);

  const needsFallbackMemberLookup = useMemo(() => {
    if (!liveAuthenticated || members.length > 0) return false;
    const isUnresolvedUuid = (name?: string | null, rawId?: string | null) => {
      const cleanName = typeof name === "string" ? name.trim() : "";
      if (cleanName && !UUID_LIKE_PATTERN.test(cleanName)) return false;
      const candidate = (typeof rawId === "string" ? rawId.trim() : "") || cleanName;
      return Boolean(candidate && UUID_LIKE_PATTERN.test(candidate));
    };
    return (
      checklist.some((item) => isUnresolvedUuid(item.completed_by_name, item.completed_by)) ||
      auditEvents.some((ev) => isUnresolvedUuid(ev.actor_name, ev.actor ?? ev.actor_id)) ||
      signoffs.some((s) => isUnresolvedUuid(s.actor_name, s.actor_id)) ||
      comments.some((c) => isUnresolvedUuid(c.author_name, c.author_id)) ||
      isUnresolvedUuid(undefined, eco?.assignee)
    );
  }, [auditEvents, checklist, comments, eco?.assignee, liveAuthenticated, members.length, signoffs]);

  const fallbackMembersQuery = useQuery({
    queryKey: ["tenant-members-eco-drawer", activeTenant],
    queryFn: async () => {
      try {
        return await bomcadApi.listTenantMembers(activeTenant);
      } catch {
        return { tenant: activeTenant, members: [] as TenantMemberDto[] };
      }
    },
    enabled: needsFallbackMemberLookup,
    staleTime: 60_000,
    retry: false,
  });

  const memberDisplayById = useMemo(() => {
    const map = new Map<string, string>();
    const source = members.length > 0 ? members : (fallbackMembersQuery.data?.members ?? []);
    for (const m of source) {
      const label = (m.display_name || m.email || "").trim();
      if (!label) continue;
      if (m.user_id) map.set(m.user_id.trim().toLowerCase(), label);
      if (m.email) map.set(m.email.trim().toLowerCase(), label);
    }
    return map;
  }, [fallbackMembersQuery.data?.members, members]);

  const evaluatedStages = useMemo(() => {
    const rawStages = Array.isArray(detail?.workflow?.stages) ? detail.workflow.stages : [];
    const sorted = rawStages.slice().sort((a, b) => (a.order ?? 0) - (b.order ?? 0));
    const base = sorted.map((stage, idx) => {
      const extStage = stage as ExtendedStageDto;
      const stageRoles = extractStageRoles(extStage);
      const stageOrder = stage.order ?? idx + 1;
      const stageSignoffs = signoffs.filter((s) => s.stage_id === stage.stage_id);
      const latestByActor = new Map<string, string>();
      for (const s of stageSignoffs) {
        latestByActor.set(s.actor_id, String(s.decision ?? "").trim().toLowerCase());
      }
      const approvedCount = Array.from(latestByActor.values()).filter(
        (dec) => dec === "approved",
      ).length;
      const minNeeded = Math.max(1, stage.min_approvals ?? 1);
      const satisfied = approvedCount >= minNeeded;
      const stageRoleMatch = userMatchesCcbStage(activeRoles, caps, stageRoles);
      return {
        stage,
        stageRoles,
        stageOrder,
        stageSignoffs,
        approvedCount,
        minNeeded,
        satisfied,
        stageRoleMatch,
      };
    });

    return base.map((entry, idx) => {
      const targetIsSequential =
        (entry.stage.mode || "parallel").trim().toLowerCase() === "sequential";
      const blockingStages = base.slice(0, idx).filter((prev) => {
        const mustPrecede = prev.stageOrder < entry.stageOrder || targetIsSequential;
        return mustPrecede && !prev.satisfied;
      });
      const isBlockedByPriorStage = blockingStages.length > 0;
      const distinctBlockingOrders = Array.from(new Set(blockingStages.map((b) => b.stageOrder)));
      const waitingLabel = isBlockedByPriorStage
        ? distinctBlockingOrders.length === 1 && blockingStages[0].stageOrder < entry.stageOrder
          ? `Waiting on Step ${blockingStages[0].stageOrder}`
          : `Waiting on ${blockingStages[0].stage.name}`
        : null;
      const canActOnStage =
        entry.stageRoleMatch.allowed &&
        statusLower === "in_review" &&
        !isBlockedByPriorStage;
      return {
        ...entry,
        blockingStages,
        isBlockedByPriorStage,
        waitingLabel,
        canActOnStage,
      };
    });
  }, [activeRoles, caps, detail?.workflow?.stages, signoffs, statusLower]);

  const hasActiveStageControls = useMemo(
    () => evaluatedStages.some((st) => st.canActOnStage),
    [evaluatedStages],
  );

  const canToggleChecklist =
    !caps.is_agent &&
    statusLower !== "approved" &&
    statusLower !== "implemented" &&
    statusLower !== "rejected" &&
    (canEditEng || caps.can_manage_quality || caps.is_admin || hasActiveStageControls);

  const workflowChecklistTemplates = useMemo(
    () =>
      Array.isArray(detail?.workflow?.required_checklist)
        ? detail.workflow.required_checklist
        : [],
    [detail?.workflow?.required_checklist],
  );
  const checklistCompletedCount = checklist.filter((c) => c.completed).length;
  const checklistTotalCount =
    checklist.length > 0
      ? checklist.length
      : Math.max(
          workflowChecklistTemplates.length,
          approvalProgress.incomplete_required_checklist_count ?? 0,
        );

  const slaDueAt = useMemo(() => {
    const raw = eco?.sla_due_at ?? detailRecord?.sla_due_at;
    return typeof raw === "string" && raw.trim() ? raw.trim() : null;
  }, [detailRecord?.sla_due_at, eco?.sla_due_at]);

  const escalationRole = useMemo(() => {
    const raw = eco?.escalation_role ?? detailRecord?.escalation_role;
    return typeof raw === "string" && raw.trim() ? raw.trim() : null;
  }, [detailRecord?.escalation_role, eco?.escalation_role]);

  const isOverdue = useMemo(() => {
    if (statusLower === "draft" || statusLower === "implemented" || statusLower === "rejected") {
      return false;
    }
    const explicit = eco?.is_overdue ?? detailRecord?.is_overdue;
    if (typeof explicit === "boolean") return explicit;
    if (slaDueAt) {
      const dueMs = Date.parse(slaDueAt);
      if (Number.isFinite(dueMs) && Date.now() > dueMs) return true;
    }
    if (!eco?.due_date) return false;
    return eco.due_date < todayIsoDate();
  }, [detailRecord?.is_overdue, eco?.due_date, eco?.is_overdue, slaDueAt, statusLower]);

  useEffect(() => {
    if (!canEditDraft) setEditingDraft(false);
  }, [canEditDraft]);

  return (
    <DrawerModal
      open={Boolean(ecoId)}
      onClose={onClose}
      title={eco ? `${eco.eco_id} · ${eco.title}` : `ECO ${ecoId ?? ""}`}
      subtitle={
        eco
          ? `${eco.part_id} · Rev ${eco.from_rev} → ${eco.to_rev} · ${formatLaneLabel(eco.lane)}${
              eco.effective_date ? ` · Effective ${eco.effective_date}` : ""
            }`
          : "Loading engineering change details…"
      }
      variant="drawer"
      width="xl"
      testId="eco-detail-drawer"
    >
      {detailQuery.isLoading || !detail || !eco ? (
        <div style={{ fontSize: "var(--text-sm)", color: "var(--text-secondary)", padding: 12 }}>
          Loading engineering review package…
        </div>
      ) : (
        <div style={{ display: "flex", flexDirection: "column", gap: 16 }}>
          {/* Status, Metadata & Origin Strip */}
          <div
            style={{ display: "flex", flexWrap: "wrap", gap: 6, alignItems: "center" }}
            data-testid="eco-detail-sla-strip"
          >
            <span className={`badge ${statusBadgeClass(eco.status)}`} data-testid="eco-detail-status">
              {formatEcoStatus(eco.status)}
            </span>
            <span className="badge badge-teal">{formatLaneLabel(eco.lane)}</span>
            {workflowVersion && (
              <span className="badge badge-neutral mono" data-testid="eco-detail-workflow-version">
                Workflow v{workflowVersion}
              </span>
            )}
            {statusLower === "draft" ? (
              <span className="badge badge-neutral" data-testid="eco-detail-active-stage">
                Draft — not yet submitted
              </span>
            ) : (
              activeStageName && (
                <span className="badge badge-blue" data-testid="eco-detail-active-stage">
                  Stage: {activeStageName}
                </span>
              )
            )}
            {eco.priority && (
              <span
                className={`badge ${
                  eco.priority === "critical" || eco.priority === "high"
                    ? "badge-red"
                    : "badge-neutral"
                }`}
              >
                Priority: {formatEnumLabel(eco.priority)}
              </span>
            )}
            {eco.assignee && (
              <span className="badge badge-neutral">
                Assignee: {formatEcoActor(undefined, eco.assignee, memberDisplayById)}
              </span>
            )}
            {statusLower !== "draft" && (slaDueAt || eco.due_date) && (
              <span
                className={`badge ${isOverdue ? "badge-red" : "badge-neutral"} mono`}
                data-testid="eco-detail-sla-badge"
              >
                <Clock size={11} />
                <span>
                  {isOverdue ? "Overdue SLA" : "SLA Due"}{" "}
                  {slaDueAt ? slaDueAt.slice(0, 16).replace("T", " ") : eco.due_date}
                </span>
              </span>
            )}
            {statusLower === "draft" && eco.due_date && (
              <span className="badge badge-neutral mono">
                <Clock size={11} />
                <span>Due {eco.due_date}</span>
              </span>
            )}
            {escalationRole && (
              <span className="badge badge-orange" data-testid="eco-detail-escalation-role">
                Escalates to: {formatEnumLabel(escalationRole)}
              </span>
            )}
            {eco.effective_date && (
              <span className="badge badge-blue mono">
                {showSapCodes ? `DATUV ${eco.effective_date}` : `Effective ${eco.effective_date}`}
              </span>
            )}
            {eco.external_issue_key && (
              <span className="badge badge-teal mono" data-testid="eco-detail-jira-key">
                JIRA {eco.external_issue_key}
              </span>
            )}
            {eco.source_ncr_id && (
              <span className="badge badge-orange mono">From {eco.source_ncr_id}</span>
            )}
            {eco.source_capa_id && (
              <span className="badge badge-orange mono">From {eco.source_capa_id}</span>
            )}
          </div>

          {(eco.sales_order_id || eco.customer_id || eco.wbs_id) && (
            <div
              className="banner banner-info"
              data-testid="eco-detail-sales-context"
              style={{ display: "flex", justifyContent: "space-between", alignItems: "center", flexWrap: "wrap", gap: 8 }}
            >
              <div style={{ display: "flex", alignItems: "center", gap: 8, flexWrap: "wrap" }}>
                <strong>Linked Commercial / ETO Context:</strong>
                {eco.sales_order_id && (
                  <button
                    type="button"
                    className="btn"
                    style={{ padding: "2px 8px", fontSize: "var(--text-xs)" }}
                    data-testid="eco-detail-sales-order-link"
                    onClick={() => {
                      emitNavHints({
                        "bomcad.sales.tab": "orders",
                        "bomcad.sales.focusOrderId": eco.sales_order_id!,
                      });
                      onClose();
                      navigate("ops.sales");
                    }}
                  >
                    <span className="mono">Sales Order {eco.sales_order_id}</span>
                    <ExternalLink size={11} />
                  </button>
                )}
                {eco.customer_id && (
                  <button
                    type="button"
                    className="btn"
                    style={{ padding: "2px 8px", fontSize: "var(--text-xs)" }}
                    data-testid="eco-detail-customer-link"
                    onClick={() => {
                      emitNavHints({
                        "bomcad.sales.tab": "customer360",
                        "bomcad.sales.focusCustomerId": eco.customer_id!,
                      });
                      onClose();
                      navigate("ops.sales");
                    }}
                  >
                    <span className="mono">Customer {eco.customer_id}</span>
                    <ExternalLink size={11} />
                  </button>
                )}
                {eco.wbs_id && (
                  <span className="badge badge-teal mono">WBS {eco.wbs_id}</span>
                )}
              </div>
            </div>
          )}

          {eco.reason && (
            <div style={{ fontSize: "var(--text-sm)", color: "var(--text-secondary)" }}>
              <strong>Change Reason:</strong> {eco.reason}
            </div>
          )}

          {eco.changes_requested_note && (
            <div className="banner banner-warn">
              <AlertTriangle size={15} style={{ color: "var(--status-orange)", flexShrink: 0 }} />
              <span>
                <strong>Changes Requested:</strong> {eco.changes_requested_note}
              </span>
            </div>
          )}

          {eco.rejected_reason && (
            <div className="banner banner-error">
              <XCircle size={15} style={{ color: "var(--status-red)", flexShrink: 0 }} />
              <span>
                <strong>Rejected:</strong> {eco.rejected_reason}
              </span>
            </div>
          )}

          {/* Lifecycle Action Bar */}
          <div
            style={{
              display: "flex",
              flexWrap: "wrap",
              gap: 6,
              padding: 10,
              borderRadius: "var(--radius-sm)",
              border: "1px solid var(--border-hairline)",
              background: "var(--bg-panel)",
            }}
          >
            {canEditEng && (statusLower === "draft" || statusLower === "changes_requested") && (
              <button
                type="button"
                className="btn btn-primary"
                disabled={busyAction !== null}
                onClick={() => void handleSubmitForReview()}
                data-testid="eco-detail-submit-btn"
              >
                <Send size={12} />
                <span>{busyAction === "submit" ? "Submitting…" : "Submit for Review"}</span>
              </button>
            )}
            {statusLower === "draft" && !canEditEng && (
              <span
                className="badge badge-neutral"
                data-testid="eco-detail-draft-awaiting-pill"
                style={{ alignSelf: "center" }}
              >
                Draft — awaiting submission
              </span>
            )}
            {statusLower === "changes_requested" && !canEditEng && (
              <span
                className="badge badge-neutral"
                data-testid="eco-detail-changes-awaiting-pill"
                style={{ alignSelf: "center" }}
              >
                Changes requested — awaiting resubmission
              </span>
            )}
            {canApproveEco && statusLower === "in_review" && (
              <button
                type="button"
                className="btn"
                disabled={busyAction !== null || approvalProgress?.ready_to_approve === false}
                title={
                  approvalProgress?.ready_to_approve === false
                    ? [
                        approvalProgress.remaining_stages.length > 0
                          ? `${approvalProgress.remaining_stages.length} review stage(s) remaining`
                          : "",
                        approvalProgress.incomplete_required_checklist_count > 0
                          ? `${approvalProgress.incomplete_required_checklist_count} required checklist item(s) incomplete`
                          : "",
                        missingArtifacts.length > 0
                          ? `${missingArtifacts.length} required artifact(s) missing`
                          : "",
                        fitGateFailures.length > 0
                          ? `${fitGateFailures.length} fit check failure(s)`
                          : "",
                      ]
                        .filter(Boolean)
                        .join(" · ") || "Complete required review stages and checklist before approving"
                    : "Approve ECO"
                }
                onClick={() => void handleApprove(false)}
                data-testid="eco-detail-approve-btn"
              >
                <CheckCircle2 size={12} />
                <span>{busyAction === "approve" ? "Approving…" : "Approve"}</span>
              </button>
            )}
            {canReviewEco && statusLower === "in_review" && !hasActiveStageControls && (
              <>
                <button
                  type="button"
                  className="btn"
                  disabled={busyAction !== null}
                  onClick={() => {
                    setShowRequestChanges((v) => !v);
                    setShowRejectForm(false);
                  }}
                  data-testid="eco-detail-request-changes-btn"
                >
                  <AlertTriangle size={12} />
                  <span>Request Changes</span>
                </button>
                <button
                  type="button"
                  className="btn btn-danger"
                  disabled={busyAction !== null}
                  onClick={() => {
                    setShowRejectForm((v) => !v);
                    setShowRequestChanges(false);
                  }}
                  data-testid="eco-detail-reject-btn"
                >
                  <XCircle size={12} />
                  <span>Reject</span>
                </button>
              </>
            )}
            {canApproveEco && statusLower !== "implemented" && (
              <button
                type="button"
                className={`btn ${statusLower === "approved" ? "btn-primary" : ""}`}
                disabled={statusLower !== "approved" || busyAction !== null}
                title={statusLower === "approved" ? "Implement ECO and apply BOM/routing redlines" : "Approve ECO first"}
                onClick={() => onOpenImplement(eco)}
                data-testid="eco-detail-implement-btn"
              >
                <Play size={12} />
                <span>{statusLower === "approved" ? "Implement ECO" : "Approve to Implement"}</span>
              </button>
            )}
            {canEditDraft && (
              <button
                type="button"
                className="btn"
                onClick={() => (editingDraft ? setEditingDraft(false) : openEditDraft())}
                data-testid="eco-detail-edit-btn"
              >
                <Edit3 size={12} />
                <span>{editingDraft ? "Cancel Edit" : "Edit Draft"}</span>
              </button>
            )}
            <button
              type="button"
              className="btn"
              disabled={busyAction === "packet-pdf"}
              onClick={() => void handleDownloadPacketPdf()}
              data-testid="eco-detail-download-pdf-btn"
            >
              <FileText size={12} />
              <span>{busyAction === "packet-pdf" ? "Generating PDF…" : "ECO Packet PDF"}</span>
            </button>
            {canLinkJira && (
              <button
                type="button"
                className="btn"
                onClick={() => {
                  setShowJiraPanel((prev) => {
                    const next = !prev;
                    if (next) {
                      setJiraExternalIssueKey(eco.external_issue_key || "");
                    }
                    return next;
                  });
                }}
                data-testid="eco-detail-export-jira-btn"
              >
                <ExternalLink size={12} />
                <span>Link Jira / Webhook</span>
              </button>
            )}
          </div>

          {/* Missing Artifacts Confirmation before Submit for Review */}
          {showSubmitMissingConfirm &&
            hasMissingArtifacts &&
            (statusLower === "draft" || statusLower === "changes_requested") && (
              <div
                className="banner banner-warn"
                data-testid="eco-submit-missing-artifacts-confirm"
                style={{ flexDirection: "column", alignItems: "flex-start", gap: 8 }}
              >
                <div style={{ display: "flex", alignItems: "center", gap: 6, fontWeight: 650 }}>
                  <AlertTriangle size={15} style={{ color: "var(--status-orange)", flexShrink: 0 }} />
                  <span>Required Artifacts Still Missing</span>
                </div>
                <div style={{ fontSize: "var(--text-xs)", color: "var(--text-secondary)" }}>
                  Submitting now will route {eco.eco_id} into CCB review, but approval stays blocked until the missing artifacts below are attached:
                </div>
                <div style={{ display: "flex", flexWrap: "wrap", gap: 6, alignItems: "center" }}>
                  {missingArtifacts.map((art) => (
                    <span key={`submit-warn-${art}`} className="badge badge-red">
                      {formatArtifactLabel(art)}
                    </span>
                  ))}
                </div>
                {(missingArtifactReasonMap.size > 0 || extraArtifactReasons.length > 0) && (
                  <div
                    style={{
                      fontSize: "var(--text-xs)",
                      color: "var(--text-primary)",
                      display: "flex",
                      flexDirection: "column",
                      gap: 2,
                    }}
                  >
                    {missingArtifacts.map((art) => {
                      const reason = missingArtifactReasonMap.get(art.trim().toLowerCase());
                      if (!reason) return null;
                      return (
                        <div key={`submit-reason-${art}`}>
                          <strong>{formatArtifactLabel(art)}:</strong> {reason}
                        </div>
                      );
                    })}
                    {extraArtifactReasons.map((reason, idx) => (
                      <div key={`submit-extra-reason-${idx}`}>{reason}</div>
                    ))}
                  </div>
                )}
                <div style={{ display: "flex", gap: 8, flexWrap: "wrap" }}>
                  {canUploadArtifact && (
                    <button
                      type="button"
                      className="btn btn-primary"
                      data-testid="eco-submit-upload-first-btn"
                      onClick={() =>
                        openInlineArtifactUpload(
                          missingArtifacts.some((a) => a.toLowerCase().includes("drawing"))
                            ? "drawing"
                            : "cad",
                        )
                      }
                    >
                      <Upload size={12} />
                      <span>Upload Artifact First</span>
                    </button>
                  )}
                  <button
                    type="button"
                    className="btn"
                    disabled={busyAction !== null}
                    data-testid="eco-submit-confirm-anyway-btn"
                    onClick={() => void handleSubmitForReview(true)}
                  >
                    <Send size={12} />
                    <span>{busyAction === "submit" ? "Submitting…" : "Submit Anyway"}</span>
                  </button>
                  <button
                    type="button"
                    className="btn"
                    onClick={() => setShowSubmitMissingConfirm(false)}
                  >
                    Cancel
                  </button>
                </div>
              </div>
            )}

          {/* Explicit Single-Owner Admin Override Callout */}
          {sodOverrideContext && (
            <div
              className="banner banner-warn"
              data-testid="eco-self-approval-override-box"
              style={{ flexDirection: "column", alignItems: "flex-start", gap: 8 }}
            >
              <div style={{ display: "flex", alignItems: "center", gap: 6, fontWeight: 650 }}>
                <ShieldAlert size={15} style={{ color: "var(--status-orange)" }} />
                <span>Another Reviewer Must Approve</span>
              </div>
              <div style={{ fontSize: "var(--text-xs)", color: "var(--text-secondary)" }}>
                Because you drafted this ECO, another team member must review and sign off before it can be approved.
                {caps.is_admin
                  ? " If you are the sole admin in this workspace, you can record a Single-Owner Admin Override."
                  : " Ask another reviewer or Workspace Admin to complete approval."}
              </div>
              <div style={{ display: "flex", gap: 8 }}>
                {caps.is_admin && (
                  <button
                    type="button"
                    className="btn btn-primary"
                    data-testid="eco-single-owner-override-btn"
                    disabled={busyAction !== null}
                    onClick={() => {
                      if (sodOverrideContext.kind === "approve") {
                        void handleApprove(true);
                      } else {
                        void handleStageSignoff(
                          sodOverrideContext.stageId,
                          sodOverrideContext.stageName,
                          "approved",
                          sodOverrideContext.role,
                          true,
                        );
                      }
                    }}
                  >
                    <ShieldCheck size={13} />
                    <span>Approve with Single-Owner Admin Override</span>
                  </button>
                )}
                <button
                  type="button"
                  className="btn"
                  onClick={() => setSodOverrideContext(null)}
                >
                  Dismiss
                </button>
              </div>
            </div>
          )}

          {/* Inline Request Changes Form */}
          {showRequestChanges && statusLower === "in_review" && (
            <div className="card" style={{ padding: 10 }}>
              <div style={{ display: "flex", flexDirection: "column", gap: 8 }}>
                <label className="form-field">
                  <span>Changes Requested Note</span>
                  <textarea
                    className="textarea"
                    rows={2}
                    placeholder="Describe what needs to be updated before approval (supports @mentions)…"
                    value={requestChangesNote}
                    onChange={(e) => setRequestChangesNote(e.target.value)}
                    data-testid="eco-request-changes-input"
                  />
                </label>
                <div style={{ display: "flex", justifyContent: "flex-end", gap: 6 }}>
                  <button type="button" className="btn" onClick={() => setShowRequestChanges(false)}>
                    Cancel
                  </button>
                  <button
                    type="button"
                    className="btn btn-primary"
                    disabled={busyAction !== null}
                    onClick={() => void handleRequestChanges()}
                    data-testid="eco-request-changes-confirm-btn"
                  >
                    Return for Changes
                  </button>
                </div>
              </div>
            </div>
          )}

          {/* Inline Reject Form */}
          {showRejectForm && statusLower === "in_review" && (
            <div className="card" style={{ padding: 10 }}>
              <div style={{ display: "flex", flexDirection: "column", gap: 8 }}>
                <label className="form-field">
                  <span>Rejection Reason (required)</span>
                  <textarea
                    className="textarea"
                    rows={2}
                    placeholder="State why this engineering change is rejected…"
                    value={rejectReason}
                    onChange={(e) => setRejectReason(e.target.value)}
                    data-testid="eco-reject-reason-input"
                  />
                </label>
                <div style={{ display: "flex", justifyContent: "flex-end", gap: 6 }}>
                  <button type="button" className="btn" onClick={() => setShowRejectForm(false)}>
                    Cancel
                  </button>
                  <button
                    type="button"
                    className="btn btn-danger"
                    disabled={busyAction !== null}
                    onClick={() => void handleReject()}
                    data-testid="eco-reject-confirm-btn"
                  >
                    Confirm Rejection
                  </button>
                </div>
              </div>
            </div>
          )}

          {/* Inline External Jira Link & Webhook Delivery Panel */}
          {showJiraPanel && canLinkJira && (
            <div className="card" data-testid="eco-jira-export-panel">
              <div className="card-header">
                <h3 className="card-title">
                  <ExternalLink size={13} />
                  <span>Link Jira Issue / Send Webhook</span>
                </h3>
              </div>
              <div className="card-body" style={{ display: "flex", flexDirection: "column", gap: 10 }}>
                <div style={{ fontSize: "var(--text-xs)", color: "var(--text-secondary)" }}>
                  Link an existing external Jira issue key onto this ECO, send this ECO payload via HTTP POST to a webhook URL, or export JSON/CSV locally.
                </div>
                <div style={{ display: "grid", gridTemplateColumns: "1fr 1.6fr", gap: 8 }}>
                  <label className="form-field">
                    <span>Existing Jira Issue Key</span>
                    <input
                      className="input mono"
                      placeholder="ENG-412"
                      value={jiraExternalIssueKey}
                      onChange={(e) => setJiraExternalIssueKey(e.target.value)}
                      data-testid="eco-jira-issue-key-input"
                    />
                  </label>
                  <label className="form-field">
                    <span>Webhook URL (HTTP POST)</span>
                    <input
                      className="input mono"
                      placeholder="https://hooks.example.com/jira-eco"
                      value={jiraWebhookUrl}
                      onChange={(e) => setJiraWebhookUrl(e.target.value)}
                      data-testid="eco-jira-webhook-input"
                    />
                  </label>
                </div>
                <div style={{ display: "grid", gridTemplateColumns: "1fr 1fr", gap: 8 }}>
                  <label className="form-field">
                    <span>Payload Project Key</span>
                    <input
                      className="input mono"
                      value={jiraProjectKey}
                      onChange={(e) => setJiraProjectKey(e.target.value)}
                      data-testid="eco-jira-project-input"
                    />
                  </label>
                  <label className="form-field">
                    <span>Payload Issue Type</span>
                    <input
                      className="input"
                      value={jiraIssueType}
                      onChange={(e) => setJiraIssueType(e.target.value)}
                    />
                  </label>
                </div>
                <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", flexWrap: "wrap", gap: 6 }}>
                  <div style={{ display: "flex", gap: 6, flexWrap: "wrap" }}>
                    <button
                      type="button"
                      className="btn"
                      style={{ padding: "4px 8px", fontSize: "var(--text-xs)" }}
                      onClick={handleDownloadJiraJson}
                      data-testid="eco-jira-download-json-btn"
                    >
                      <Download size={12} />
                      <span>Download JSON</span>
                    </button>
                    <button
                      type="button"
                      className="btn"
                      style={{ padding: "4px 8px", fontSize: "var(--text-xs)" }}
                      onClick={handleDownloadJiraCsv}
                      data-testid="eco-jira-download-csv-btn"
                    >
                      <Download size={12} />
                      <span>Download CSV</span>
                    </button>
                    <button
                      type="button"
                      className="btn"
                      style={{ padding: "4px 8px", fontSize: "var(--text-xs)" }}
                      onClick={() => void handleCopyJiraPayload()}
                      data-testid="eco-jira-copy-payload-btn"
                    >
                      <Copy size={12} />
                      <span>Copy Payload</span>
                    </button>
                  </div>
                  <div style={{ display: "flex", gap: 6 }}>
                    <button type="button" className="btn" onClick={() => setShowJiraPanel(false)}>
                      Close
                    </button>
                    <button
                      type="button"
                      className="btn btn-primary"
                      disabled={
                        busyAction === "jira" ||
                        (!jiraExternalIssueKey.trim() && !jiraWebhookUrl.trim())
                      }
                      title={
                        !jiraExternalIssueKey.trim() && !jiraWebhookUrl.trim()
                          ? "Enter a Jira issue key or webhook URL first"
                          : undefined
                      }
                      onClick={() => void handleExportJira()}
                      data-testid="eco-jira-export-submit-btn"
                    >
                      <ExternalLink size={12} />
                      <span>
                        {busyAction === "jira"
                          ? "Sending…"
                          : jiraExternalIssueKey.trim() && jiraWebhookUrl.trim()
                            ? "Link Key & Send Webhook"
                            : jiraWebhookUrl.trim()
                              ? "Send Webhook"
                              : "Link Jira Issue"}
                      </span>
                    </button>
                  </div>
                </div>
                {jiraResult && (() => {
                  const resMode = (jiraResult.mode ?? jiraResult.export_status ?? "")
                    .trim()
                    .toLowerCase();
                  const isFailed =
                    resMode === "webhook_failed" || Boolean(jiraResult.webhook_error);
                  const isSent = resMode === "webhook_sent" || jiraResult.webhook_delivered === true;
                  const modeLabel =
                    resMode === "linked"
                      ? "Linked"
                      : resMode === "webhook_sent"
                        ? "Webhook sent"
                        : resMode === "webhook_failed"
                          ? "Webhook failed"
                          : isFailed
                            ? "Webhook failed"
                            : isSent
                              ? "Webhook sent"
                              : formatEnumLabel(jiraResult.export_status || "linked");
                  return (
                    <div
                      className={`banner ${isFailed ? "banner-error" : "banner-ok"}`}
                      data-testid="eco-jira-export-result"
                      style={{ flexDirection: "column", alignItems: "flex-start", gap: 4 }}
                    >
                      <div style={{ display: "flex", flexWrap: "wrap", gap: 6, alignItems: "center" }}>
                        <strong>{modeLabel}</strong>
                        {jiraResult.external_issue_key && (
                          <span className="badge badge-neutral mono">
                            Key: {jiraResult.external_issue_key}
                          </span>
                        )}
                        {jiraResult.webhook_http_status !== undefined &&
                          jiraResult.webhook_http_status !== null && (
                            <span
                              className={`badge ${isFailed ? "badge-red" : "badge-green"} mono`}
                            >
                              HTTP {jiraResult.webhook_http_status}
                            </span>
                          )}
                      </div>
                      {jiraResult.webhook_error && (
                        <div style={{ fontSize: "var(--text-xs)" }}>
                          <strong>Webhook error:</strong> {jiraResult.webhook_error}
                        </div>
                      )}
                      {jiraResult.message && (
                        <div style={{ fontSize: "var(--text-xs)", color: "var(--text-secondary)" }}>
                          {jiraResult.message}
                        </div>
                      )}
                      {jiraResult.deep_link && (
                        <div style={{ fontSize: "var(--text-xs)", color: "var(--text-muted)" }}>
                          Deep link: <span className="mono">{jiraResult.deep_link}</span>
                        </div>
                      )}
                    </div>
                  );
                })()}
              </div>
            </div>
          )}

          {/* Inline Draft Editor (`patchEco`) */}
          {editingDraft && canEditDraft && (
            <div className="card" data-testid="eco-edit-draft-panel">
              <div className="card-header">
                <h3 className="card-title">
                  <Edit3 size={13} />
                  <span>Edit ECO Draft &amp; Redlines</span>
                </h3>
              </div>
              <div className="card-body" style={{ display: "flex", flexDirection: "column", gap: 10 }}>
                <div style={{ display: "grid", gridTemplateColumns: "2fr 1fr 1fr", gap: 8 }}>
                  <label className="form-field">
                    <span>Title</span>
                    <input className="input" value={editTitle} onChange={(e) => setEditTitle(e.target.value)} />
                  </label>
                  <label className="form-field">
                    <span>From Rev</span>
                    <input className="input mono" value={editFromRev} onChange={(e) => setEditFromRev(e.target.value)} />
                  </label>
                  <label className="form-field">
                    <span>To Rev</span>
                    <input className="input mono" value={editToRev} onChange={(e) => setEditToRev(e.target.value)} />
                  </label>
                </div>
                <label className="form-field">
                  <span>Reason</span>
                  <input className="input" value={editReason} onChange={(e) => setEditReason(e.target.value)} />
                </label>
                <div style={{ display: "grid", gridTemplateColumns: "repeat(auto-fit, minmax(145px, 1fr))", gap: 8 }}>
                  <label className="form-field">
                    <span>Workflow</span>
                    <select className="select" value={editWorkflowId} onChange={(e) => setEditWorkflowId(e.target.value)}>
                      <option value="">Default for lane</option>
                      {workflows.map((wf) => (
                        <option key={wf.workflow_id} value={wf.workflow_id}>
                          {wf.name}
                        </option>
                      ))}
                    </select>
                  </label>
                  <label className="form-field">
                    <span>Lane</span>
                    <select className="select" value={editLane} onChange={(e) => setEditLane(e.target.value)}>
                      <option value="standard_ccb">Standard CCB</option>
                      <option value="special_order_fast_track">Special-Order Fast-Track</option>
                      <option value="quality_capa_fix">Quality / CAPA</option>
                    </select>
                  </label>
                  <label className="form-field">
                    <span>Priority</span>
                    <select className="select" value={editPriority} onChange={(e) => setEditPriority(e.target.value)}>
                      <option value="low">Low</option>
                      <option value="normal">Normal</option>
                      <option value="high">High</option>
                      <option value="critical">Critical</option>
                    </select>
                  </label>
                  <label className="form-field">
                    <span>Assignee</span>
                    <input
                      className="input"
                      list="eco-detail-member-options"
                      value={editAssignee}
                      onChange={(e) => setEditAssignee(e.target.value)}
                      placeholder="Assign engineer"
                    />
                  </label>
                  <label className="form-field">
                    <span>Due Date (SLA)</span>
                    <input type="date" className="input mono" value={editDueDate} onChange={(e) => setEditDueDate(e.target.value)} />
                  </label>
                  <label className="form-field">
                    <span>{showSapCodes ? "Effective Date (DATUV)" : "Effective Date"}</span>
                    <input type="date" className="input mono" value={editEffectiveDate} onChange={(e) => setEditEffectiveDate(e.target.value)} />
                  </label>
                </div>

                <div style={{ display: "grid", gridTemplateColumns: "1fr 1fr", gap: 8 }}>
                  <label className="form-field">
                    <span>Before File (Rev {editFromRev.trim() || eco.from_rev})</span>
                    <select
                      className="select mono"
                      value={editBeforeFileId}
                      onChange={(e) => {
                        const nextBefore = e.target.value;
                        setEditBeforeFileId(nextBefore);
                        if (nextBefore && nextBefore === editAfterFileId) {
                          setEditAfterFileId("");
                        }
                      }}
                      data-testid="eco-edit-before-file-select"
                    >
                      <option value="">None (no file attached)</option>
                      {ecoPartVaultFiles.length > 0 && (
                        <optgroup label={`Files for ${eco.part_id}`}>
                          {ecoPartVaultFiles.map((f) => (
                            <option key={f.file_id} value={f.file_id}>
                              {formatVaultFileOption(f)}
                            </option>
                          ))}
                        </optgroup>
                      )}
                      {ecoOtherVaultFiles.length > 0 && (
                        <optgroup
                          label={
                            ecoPartVaultFiles.length > 0
                              ? "Other Workspace Vault Files"
                              : "Workspace Vault Files"
                          }
                        >
                          {ecoOtherVaultFiles.map((f) => (
                            <option key={f.file_id} value={f.file_id}>
                              {formatVaultFileOption(f)}
                            </option>
                          ))}
                        </optgroup>
                      )}
                    </select>
                  </label>
                  <label className="form-field">
                    <span>After File (Rev {editToRev.trim() || eco.to_rev})</span>
                    <select
                      className="select mono"
                      value={editAfterFileId}
                      onChange={(e) => setEditAfterFileId(e.target.value)}
                      data-testid="eco-edit-after-file-select"
                    >
                      <option value="">None (no file attached)</option>
                      {editAfterPartVaultFiles.length > 0 && (
                        <optgroup label={`3D CAD Candidates for ${eco.part_id}`}>
                          {editAfterPartVaultFiles.map((f) => (
                            <option key={f.file_id} value={f.file_id}>
                              {formatVaultFileOption(f)}
                            </option>
                          ))}
                        </optgroup>
                      )}
                      {editAfterOtherVaultFiles.length > 0 && (
                        <optgroup
                          label={
                            editAfterPartVaultFiles.length > 0
                              ? "Other Eligible 3D CAD Files"
                              : "Eligible 3D CAD Files"
                          }
                        >
                          {editAfterOtherVaultFiles.map((f) => (
                            <option key={f.file_id} value={f.file_id}>
                              {formatVaultFileOption(f)}
                            </option>
                          ))}
                        </optgroup>
                      )}
                    </select>
                  </label>
                </div>

                {/* Edit BOM Redlines */}
                <div style={{ borderTop: "1px solid var(--border-hairline)", paddingTop: 8, display: "flex", flexDirection: "column", gap: 6 }}>
                  <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center" }}>
                    <strong style={{ fontSize: "var(--text-xs)" }}>BOM Redlines ({editBomChanges.length})</strong>
                    <button
                      type="button"
                      className="btn"
                      style={{ padding: "2px 8px", fontSize: "var(--text-xs)" }}
                      onClick={() =>
                        setEditBomChanges((prev) => [
                          ...prev,
                          { action: "add", part_id: "", qty_per: "1", unit: "ea" },
                        ])
                      }
                    >
                      <Plus size={11} />
                      <span>Add BOM Line</span>
                    </button>
                  </div>
                  {editBomChanges.map((ch, idx) => (
                    <div key={idx} style={{ display: "grid", gridTemplateColumns: "105px 1fr 1fr 66px 72px auto", gap: 6, alignItems: "center" }}>
                      <select
                        className="select"
                        value={ch.action}
                        onChange={(e) =>
                          setEditBomChanges((prev) =>
                            prev.map((row, i) => (i === idx ? { ...row, action: e.target.value } : row)),
                          )
                        }
                      >
                        {BOM_ACTIONS.map((a) => (
                          <option key={a} value={a}>
                            {a.replace(/_/g, " ")}
                          </option>
                        ))}
                      </select>
                      <input
                        className="input mono"
                        list="eco-detail-item-options"
                        placeholder="Part ID"
                        value={ch.part_id}
                        onChange={(e) =>
                          setEditBomChanges((prev) =>
                            prev.map((row, i) => (i === idx ? { ...row, part_id: e.target.value } : row)),
                          )
                        }
                      />
                      <input
                        className="input mono"
                        list="eco-detail-item-options"
                        placeholder={ch.action === "replace_part" ? "Replacement Part ID" : "Note"}
                        value={ch.action === "replace_part" ? ch.replacement_part_id ?? "" : ch.note ?? ""}
                        onChange={(e) =>
                          setEditBomChanges((prev) =>
                            prev.map((row, i) =>
                              i === idx
                                ? ch.action === "replace_part"
                                  ? { ...row, replacement_part_id: e.target.value }
                                  : { ...row, note: e.target.value }
                                : row,
                            ),
                          )
                        }
                      />
                      <input
                        className="input mono num"
                        placeholder="Qty"
                        disabled={ch.action === "remove"}
                        value={String(ch.qty_per ?? "1")}
                        onChange={(e) =>
                          setEditBomChanges((prev) =>
                            prev.map((row, i) => (i === idx ? { ...row, qty_per: e.target.value } : row)),
                          )
                        }
                      />
                      <select
                        className="select mono"
                        aria-label={`BOM redline ${idx + 1} unit`}
                        disabled={ch.action === "remove"}
                        value={ch.unit ?? "ea"}
                        data-testid={`eco-edit-bom-unit-${idx}`}
                        onChange={(e) =>
                          setEditBomChanges((prev) =>
                            prev.map((row, i) => (i === idx ? { ...row, unit: e.target.value } : row)),
                          )
                        }
                      >
                        {BOM_UNITS.map((u) => (
                          <option key={u} value={u}>
                            {u}
                          </option>
                        ))}
                        {ch.unit && !BOM_UNITS.includes(ch.unit as (typeof BOM_UNITS)[number]) && (
                          <option value={ch.unit}>{ch.unit}</option>
                        )}
                      </select>
                      <button
                        type="button"
                        className="btn-icon btn-ghost"
                        style={{ color: "var(--status-red)" }}
                        onClick={() => setEditBomChanges((prev) => prev.filter((_, i) => i !== idx))}
                      >
                        <Trash2 size={12} />
                      </button>
                    </div>
                  ))}
                </div>

                {/* Edit Routing Changes */}
                <div style={{ borderTop: "1px solid var(--border-hairline)", paddingTop: 8, display: "flex", flexDirection: "column", gap: 6 }}>
                  <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center" }}>
                    <strong style={{ fontSize: "var(--text-xs)" }}>Routing Changes ({editRoutingChanges.length})</strong>
                    <button
                      type="button"
                      className="btn"
                      style={{ padding: "2px 8px", fontSize: "var(--text-xs)" }}
                      onClick={() =>
                        setEditRoutingChanges((prev) => [
                          ...prev,
                          {
                            action: "update",
                            seq: (prev.length + 1) * 10,
                            op_name: "",
                            work_center: "",
                            setup_min: "15",
                            run_min_per_unit: "5",
                            instructions: "",
                          },
                        ])
                      }
                    >
                      <Plus size={11} />
                      <span>Add Routing Step</span>
                    </button>
                  </div>
                  {editRoutingChanges.map((rc, idx) => (
                    <div
                      key={idx}
                      style={{
                        display: "flex",
                        flexDirection: "column",
                        gap: 6,
                        padding: 6,
                        borderRadius: "var(--radius-sm)",
                        border: "1px solid var(--border-hairline)",
                        background: "var(--bg-panel)",
                      }}
                    >
                      <div style={{ display: "grid", gridTemplateColumns: "92px 62px 1fr 110px 68px 68px auto", gap: 6, alignItems: "center" }}>
                        <select
                          className="select"
                          value={rc.action}
                          onChange={(e) =>
                            setEditRoutingChanges((prev) =>
                              prev.map((row, i) => (i === idx ? { ...row, action: e.target.value } : row)),
                            )
                          }
                        >
                          {ROUTING_ACTIONS.map((a) => (
                            <option key={a} value={a}>
                              {a}
                            </option>
                          ))}
                        </select>
                        <input
                          type="number"
                          className="input mono num"
                          placeholder="Seq"
                          value={rc.seq}
                          onChange={(e) =>
                            setEditRoutingChanges((prev) =>
                              prev.map((row, i) => (i === idx ? { ...row, seq: Number(e.target.value) || 10 } : row)),
                            )
                          }
                        />
                        <input
                          className="input"
                          placeholder="Operation name"
                          disabled={rc.action === "remove"}
                          value={rc.op_name ?? ""}
                          onChange={(e) =>
                            setEditRoutingChanges((prev) =>
                              prev.map((row, i) => (i === idx ? { ...row, op_name: e.target.value } : row)),
                            )
                          }
                        />
                        <input
                          className="input mono"
                          placeholder="Work Center"
                          disabled={rc.action === "remove"}
                          value={rc.work_center ?? ""}
                          onChange={(e) =>
                            setEditRoutingChanges((prev) =>
                              prev.map((row, i) => (i === idx ? { ...row, work_center: e.target.value } : row)),
                            )
                          }
                        />
                        <input
                          className="input mono num"
                          placeholder="Setup"
                          title="Setup minutes"
                          disabled={rc.action === "remove"}
                          value={String(rc.setup_min ?? "")}
                          onChange={(e) =>
                            setEditRoutingChanges((prev) =>
                              prev.map((row, i) => (i === idx ? { ...row, setup_min: e.target.value } : row)),
                            )
                          }
                        />
                        <input
                          className="input mono num"
                          placeholder="Run"
                          title="Run minutes per unit"
                          disabled={rc.action === "remove"}
                          value={String(rc.run_min_per_unit ?? "")}
                          onChange={(e) =>
                            setEditRoutingChanges((prev) =>
                              prev.map((row, i) => (i === idx ? { ...row, run_min_per_unit: e.target.value } : row)),
                            )
                          }
                        />
                        <button
                          type="button"
                          className="btn-icon btn-ghost"
                          style={{ color: "var(--status-red)" }}
                          onClick={() => setEditRoutingChanges((prev) => prev.filter((_, i) => i !== idx))}
                        >
                          <Trash2 size={12} />
                        </button>
                      </div>
                      {rc.action !== "remove" && (
                        <input
                          className="input"
                          placeholder="Work instructions, fixture, or tooling note (optional)"
                          aria-label={`Routing step ${idx + 1} instructions`}
                          data-testid={`eco-edit-routing-instructions-${idx}`}
                          value={rc.instructions ?? rc.note ?? ""}
                          onChange={(e) =>
                            setEditRoutingChanges((prev) =>
                              prev.map((row, i) =>
                                i === idx ? { ...row, instructions: e.target.value } : row,
                              ),
                            )
                          }
                        />
                      )}
                    </div>
                  ))}
                </div>

                <div style={{ display: "flex", justifyContent: "flex-end", gap: 6 }}>
                  <button type="button" className="btn" onClick={() => setEditingDraft(false)}>
                    Cancel
                  </button>
                  <button
                    type="button"
                    className="btn btn-primary"
                    disabled={busyAction === "patch"}
                    onClick={() => void handleSaveDraft()}
                    data-testid="eco-edit-save-btn"
                  >
                    {busyAction === "patch" ? "Saving…" : "Save ECO Draft"}
                  </button>
                </div>

                <datalist id="eco-detail-member-options">
                  {members.map((m) => (
                    <option key={m.user_id} value={m.display_name || m.email}>
                      {m.email}
                    </option>
                  ))}
                </datalist>
                <datalist id="eco-detail-item-options">
                  {liveItems.map((it) => (
                    <option key={it.id} value={it.id}>
                      {it.name}
                    </option>
                  ))}
                </datalist>
              </div>
            </div>
          )}

          {/* Missing Required Artifacts & Fit Check Failures */}
          {(missingArtifacts.length > 0 ||
            missingArtifactReasonMap.size > 0 ||
            extraArtifactReasons.length > 0 ||
            fitGateFailures.length > 0) && (
            <div
              className="banner banner-error"
              data-testid="eco-approval-gates-banner"
              style={{ flexDirection: "column", alignItems: "flex-start", gap: 6 }}
            >
              <div
                style={{
                  display: "flex",
                  alignItems: "center",
                  justifyContent: "space-between",
                  gap: 8,
                  width: "100%",
                  flexWrap: "wrap",
                }}
              >
                <div style={{ display: "flex", alignItems: "center", gap: 6, fontWeight: 650 }}>
                  <ShieldAlert size={15} style={{ color: "var(--status-red)", flexShrink: 0 }} />
                  <span>Requirements Blocking Approval</span>
                </div>
                {canUploadArtifact && hasMissingArtifacts && (
                  <button
                    type="button"
                    className="btn"
                    style={{ padding: "3px 9px", fontSize: "var(--text-xs)" }}
                    data-testid="eco-banner-upload-artifact-btn"
                    onClick={() =>
                      openInlineArtifactUpload(
                        missingArtifacts.some((a) => a.toLowerCase().includes("drawing"))
                          ? "drawing"
                          : "cad",
                      )
                    }
                  >
                    <Upload size={12} />
                    <span>Upload artifact</span>
                  </button>
                )}
              </div>
              {(missingArtifacts.length > 0 ||
                missingArtifactReasonMap.size > 0 ||
                extraArtifactReasons.length > 0) && (
                <div
                  data-testid="eco-missing-artifacts"
                  style={{
                    fontSize: "var(--text-xs)",
                    display: "flex",
                    flexDirection: "column",
                    gap: 4,
                    width: "100%",
                  }}
                >
                  <div style={{ display: "flex", flexWrap: "wrap", gap: 6, alignItems: "center" }}>
                    <strong>Missing Required Artifacts:</strong>
                    {missingArtifacts.map((art) => (
                      <span key={art} className="badge badge-red">
                        {formatArtifactLabel(art)}
                      </span>
                    ))}
                  </div>
                  {(missingArtifactReasonMap.size > 0 || extraArtifactReasons.length > 0) && (
                    <div
                      data-testid="eco-missing-artifact-reasons"
                      style={{
                        display: "flex",
                        flexDirection: "column",
                        gap: 2,
                        color: "var(--text-primary)",
                      }}
                    >
                      {missingArtifacts.map((art) => {
                        const reason = missingArtifactReasonMap.get(art.trim().toLowerCase());
                        if (!reason) return null;
                        return (
                          <div key={`reason-${art}`}>
                            <strong>{formatArtifactLabel(art)}:</strong> {reason}
                          </div>
                        );
                      })}
                      {Array.from(missingArtifactReasonMap.entries())
                        .filter(
                          ([k]) => !missingArtifacts.some((art) => art.trim().toLowerCase() === k),
                        )
                        .map(([k, reason]) => (
                          <div key={`reason-extra-${k}`}>
                            <strong>{formatArtifactLabel(k)}:</strong> {reason}
                          </div>
                        ))}
                      {extraArtifactReasons.map((reason, idx) => (
                        <div key={`reason-str-${idx}`}>{reason}</div>
                      ))}
                    </div>
                  )}
                </div>
              )}
              {fitGateFailures.length > 0 && (
                <div data-testid="eco-fit-gate-failures" style={{ fontSize: "var(--text-xs)", display: "flex", flexDirection: "column", gap: 3 }}>
                  <strong>3D Clearance Fit Check Failures ({fitGateFailures.length}):</strong>
                  {fitGateFailures.map((f, idx) => (
                    <div key={`${String(f.rule_id ?? idx)}`}>
                      <span className="mono" style={{ fontWeight: 650 }}>
                        {String(f.rule_name ?? f.rule_id ?? "Fit Rule")}
                      </span>
                      {" — "}
                      {String(f.reason ?? "Clearance check failed")}
                    </div>
                  ))}
                </div>
              )}
            </div>
          )}

          {/* CCB Stage Sign-Off Matrix */}
          <div className="card" data-testid="eco-ccb-signoff-matrix">
            <div className="card-header">
              <h3 className="card-title">
                <ShieldCheck size={14} />
                <span>
                  CCB Approval Stages{detail.workflow ? ` · ${detail.workflow.name}` : ""}
                </span>
              </h3>
              <div style={{ display: "flex", gap: 6, alignItems: "center", flexWrap: "wrap" }}>
                {detail.workflow?.sla_hours && detail.workflow.sla_hours > 0 && (
                  <span className="badge badge-neutral mono">
                    <Clock size={10} />
                    <span>{detail.workflow.sla_hours}h SLA</span>
                  </span>
                )}
                <span
                  className={`badge ${
                    statusLower === "draft"
                      ? "badge-neutral"
                      : approvalProgress.ready_to_approve
                        ? "badge-green"
                        : "badge-amber"
                  }`}
                >
                  {statusLower === "draft"
                    ? "Draft — awaiting submission"
                    : approvalProgress.ready_to_approve
                      ? "All Stages Satisfied"
                      : `${approvalProgress.remaining_stages.length} stage(s) pending`}
                </span>
              </div>
            </div>
            <div className="card-body" style={{ display: "flex", flexDirection: "column", gap: 10 }}>
              {statusLower === "draft" && (
                <div
                  data-testid="eco-ccb-draft-pill"
                  style={{
                    fontSize: "var(--text-xs)",
                    color: "var(--text-secondary)",
                  }}
                >
                  {canEditEng
                    ? "Submit this ECO for review before recording CCB sign-offs."
                    : "CCB sign-offs open after Engineering submits this ECO for review."}
                </div>
              )}
              {evaluatedStages.length === 0 ? (
                <div style={{ fontSize: "var(--text-xs)", color: "var(--text-secondary)" }}>
                  No multi-stage workflow linked yet. Submit for review or assign a workflow to enable stage sign-offs.
                </div>
              ) : (
                evaluatedStages.map((entry) => {
                  const {
                    stage,
                    stageRoles,
                    stageSignoffs,
                    approvedCount,
                    minNeeded,
                    satisfied,
                    stageRoleMatch,
                    blockingStages,
                    isBlockedByPriorStage,
                    waitingLabel,
                    canActOnStage,
                  } = entry;
                  const showWaitingState =
                    !satisfied && statusLower === "in_review" && isBlockedByPriorStage && waitingLabel;
                  return (
                    <div
                      key={stage.stage_id}
                      data-testid={`eco-stage-${stage.stage_id}`}
                      style={{
                        border: "1px solid var(--border-hairline)",
                        borderRadius: "var(--radius-sm)",
                        padding: 10,
                        background: "var(--bg-panel)",
                        display: "flex",
                        flexDirection: "column",
                        gap: 8,
                      }}
                    >
                      <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", flexWrap: "wrap", gap: 6 }}>
                        <div>
                          <strong style={{ fontSize: "var(--text-sm)" }}>
                            Step {stage.order ?? 1}: {stage.name}
                          </strong>
                          <span className="badge badge-neutral" style={{ marginLeft: 6 }}>
                            {(stage.mode || "parallel") === "parallel" ? "Parallel" : "Sequential"}
                          </span>
                          {stage.sla_hours && stage.sla_hours > 0 && (
                            <span className="badge badge-neutral mono" style={{ marginLeft: 4 }}>
                              {stage.sla_hours}h
                            </span>
                          )}
                          <span style={{ fontSize: "var(--text-xs)", color: "var(--text-secondary)", marginLeft: 8 }}>
                            Roles: {stageRoles.map(formatEnumLabel).join(", ")} · Need {minNeeded}
                          </span>
                        </div>
                        {showWaitingState ? (
                          <span
                            className="badge badge-neutral"
                            data-testid={`eco-stage-waiting-${stage.stage_id}`}
                            title={`Requires prior approval: ${blockingStages.map((b) => b.stage.name).join(", ")}`}
                          >
                            {waitingLabel}
                          </span>
                        ) : (
                          <span className={`badge ${satisfied ? "badge-green" : "badge-amber"}`}>
                            {satisfied ? `Approved (${approvedCount}/${minNeeded})` : `Pending (${approvedCount}/${minNeeded})`}
                          </span>
                        )}
                      </div>

                      {stageSignoffs.length > 0 && (
                        <div style={{ display: "flex", flexDirection: "column", gap: 4 }}>
                          {stageSignoffs.map((s) => {
                            const decLower = String(s.decision ?? "").trim().toLowerCase();
                            const isSuperseded = decLower === "superseded";
                            const signoffActor =
                              formatEcoActor(s.actor_name, s.actor_id, memberDisplayById) ||
                              "Team member";
                            return (
                              <div
                                key={s.id}
                                style={{
                                  display: "flex",
                                  justifyContent: "space-between",
                                  alignItems: "center",
                                  fontSize: "var(--text-xs)",
                                  padding: "4px 8px",
                                  borderRadius: "var(--radius-sm)",
                                  background: "var(--bg-card)",
                                  opacity: isSuperseded ? 0.65 : 1,
                                }}
                              >
                                <span style={{ textDecoration: isSuperseded ? "line-through" : undefined }}>
                                  <strong>{signoffActor}</strong> ({s.role})
                                  {s.comment ? ` — ${s.comment}` : ""}
                                </span>
                                <span
                                  className={`badge ${
                                    decLower === "approved"
                                      ? "badge-green"
                                      : decLower === "rejected"
                                        ? "badge-red"
                                        : isSuperseded
                                          ? "badge-neutral"
                                          : "badge-orange"
                                  }`}
                                >
                                  {s.decision.replace(/_/g, " ")}
                                </span>
                              </div>
                            );
                          })}
                        </div>
                      )}

                      {canActOnStage ? (
                        <div style={{ display: "flex", gap: 6, flexWrap: "wrap", alignItems: "center" }}>
                          <input
                            className="input"
                            style={{ flex: 1, minWidth: 160, fontSize: "var(--text-xs)" }}
                            placeholder="Optional sign-off comment…"
                            value={stageComments[stage.stage_id] ?? ""}
                            onChange={(e) =>
                              setStageComments((prev) => ({ ...prev, [stage.stage_id]: e.target.value }))
                            }
                          />
                          <button
                            type="button"
                            className="btn btn-primary"
                            style={{ padding: "3px 8px", fontSize: "var(--text-xs)" }}
                            disabled={busyAction !== null}
                            data-testid={`eco-signoff-approve-${stage.stage_id}`}
                            onClick={() =>
                              void handleStageSignoff(
                                stage.stage_id,
                                stage.name,
                                "approved",
                                stageRoleMatch.matchedRole ?? stageRoles[0],
                              )
                            }
                          >
                            Approve
                          </button>
                          <button
                            type="button"
                            className="btn"
                            style={{ padding: "3px 8px", fontSize: "var(--text-xs)" }}
                            disabled={busyAction !== null}
                            data-testid={`eco-signoff-changes-${stage.stage_id}`}
                            onClick={() =>
                              void handleStageSignoff(
                                stage.stage_id,
                                stage.name,
                                "changes_requested",
                                stageRoleMatch.matchedRole ?? stageRoles[0],
                              )
                            }
                          >
                            Request Changes
                          </button>
                          <button
                            type="button"
                            className="btn btn-danger"
                            style={{ padding: "3px 8px", fontSize: "var(--text-xs)" }}
                            disabled={busyAction !== null}
                            data-testid={`eco-signoff-reject-${stage.stage_id}`}
                            onClick={() =>
                              void handleStageSignoff(
                                stage.stage_id,
                                stage.name,
                                "rejected",
                                stageRoleMatch.matchedRole ?? stageRoles[0],
                              )
                            }
                          >
                            Reject
                          </button>
                        </div>
                      ) : showWaitingState && stageRoleMatch.allowed ? (
                        <div
                          data-testid={`eco-stage-blocked-note-${stage.stage_id}`}
                          style={{ fontSize: "var(--text-xs)", color: "var(--text-muted)" }}
                        >
                          {waitingLabel} — sign-off unlocks once{" "}
                          {blockingStages.map((b) => b.stage.name).join(" and ")}{" "}
                          {blockingStages.length === 1 ? "is" : "are"} approved.
                        </div>
                      ) : null}
                    </div>
                  );
                })
              )}
            </div>
          </div>

          {/* Interactive Pre-Approval Checklist */}
          <div className="card" data-testid="eco-checklist-section">
            <div className="card-header">
              <h3 className="card-title">
                <CheckSquare size={14} />
                <span>Release Checklist ({checklistCompletedCount}/{checklistTotalCount})</span>
              </h3>
              {approvalProgress.incomplete_required_checklist_count > 0 && (
                <span className="badge badge-amber">
                  {approvalProgress.incomplete_required_checklist_count} required remaining
                </span>
              )}
            </div>
            <div className="card-body" style={{ display: "flex", flexDirection: "column", gap: 6 }}>
              {checklist.length === 0 ? (
                <div style={{ display: "flex", flexDirection: "column", gap: 6 }}>
                  <div style={{ fontSize: "var(--text-xs)", color: "var(--text-secondary)" }}>
                    Checklist items are seeded automatically when an ECO is submitted for review.
                  </div>
                  {workflowChecklistTemplates.length > 0 && (
                    <div style={{ display: "flex", flexDirection: "column", gap: 4 }}>
                      {workflowChecklistTemplates.map((tmpl, idx) => (
                        <div
                          key={`${tmpl.label}-${idx}`}
                          style={{
                            display: "flex",
                            alignItems: "center",
                            justifyContent: "space-between",
                            gap: 8,
                            padding: "5px 8px",
                            borderRadius: "var(--radius-sm)",
                            border: "1px dashed var(--border-hairline)",
                            fontSize: "var(--text-xs)",
                            color: "var(--text-secondary)",
                          }}
                        >
                          <span>{tmpl.label}</span>
                          {tmpl.required !== false && (
                            <span className="badge badge-neutral">Required on submit</span>
                          )}
                        </div>
                      ))}
                    </div>
                  )}
                </div>
              ) : (
                checklist.map((item) => {
                  const completedByLabel = formatEcoActor(
                    item.completed_by_name,
                    item.completed_by,
                    memberDisplayById,
                  );
                  return (
                    <label
                      key={item.id}
                      style={{
                        display: "flex",
                        alignItems: "center",
                        justifyContent: "space-between",
                        gap: 10,
                        padding: "6px 8px",
                        borderRadius: "var(--radius-sm)",
                        border: "1px solid var(--border-hairline)",
                        cursor: canToggleChecklist ? "pointer" : "default",
                        background: item.completed ? "var(--bg-panel)" : undefined,
                      }}
                    >
                      <span style={{ display: "inline-flex", alignItems: "center", gap: 8, fontSize: "var(--text-sm)" }}>
                        <input
                          type="checkbox"
                          checked={item.completed}
                          disabled={!canToggleChecklist || busyAction === `chk-${item.id}`}
                          data-testid={`eco-checklist-item-${item.id}`}
                          onChange={(e) => void handleToggleChecklist(item.id, e.target.checked)}
                        />
                        <span style={{ textDecoration: item.completed ? "line-through" : undefined }}>
                          {item.label}
                        </span>
                        {item.required && <span className="badge badge-amber">Required</span>}
                      </span>
                      {item.completed && completedByLabel && (
                        <span style={{ fontSize: "var(--text-xs)", color: "var(--text-muted)" }}>
                          {completedByLabel}
                        </span>
                      )}
                    </label>
                  );
                })
              )}
            </div>
          </div>

          {/* Embedded 3D CAD & 2D Drawing / Redline Review (scoped strictly to this ECO's affected parts) */}
          <div className="card" data-testid="eco-cad-drawing-review-section">
            <div className="card-header" style={{ flexWrap: "wrap", gap: 8 }}>
              <h3 className="card-title">
                <GitCompare size={14} />
                <span>3D CAD &amp; 2D Drawing Review · {eco.part_id}</span>
              </h3>
              <div style={{ display: "flex", gap: 6, flexWrap: "wrap", alignItems: "center" }}>
                <span className="badge badge-neutral mono">
                  {ecoCadFiles.length} 3D model{ecoCadFiles.length === 1 ? "" : "s"}
                </span>
                <span className="badge badge-neutral mono">
                  {ecoDrawingFiles.length} 2D drawing{ecoDrawingFiles.length === 1 ? "" : "s"}
                </span>
                {canUploadArtifact && (
                  <button
                    type="button"
                    className={`btn${showInlineUpload ? " btn-primary" : ""}`}
                    style={{ padding: "3px 8px", fontSize: "var(--text-xs)" }}
                    onClick={() =>
                      showInlineUpload ? setShowInlineUpload(false) : openInlineArtifactUpload()
                    }
                    data-testid="eco-upload-revise-file-btn"
                  >
                    <Upload size={12} />
                    <span>{showInlineUpload ? "Hide Uploader" : "Upload Revised File"}</span>
                  </button>
                )}
                {ecoDrawingFiles.length > 0 && (
                  <button
                    type="button"
                    className="btn"
                    style={{ padding: "3px 8px", fontSize: "var(--text-xs)" }}
                    data-testid="eco-open-drawing-compare-btn"
                    onClick={() => {
                      const target = ecoDrawingFiles[ecoDrawingFiles.length - 1];
                      const baseline = ecoDrawingFiles.length > 1 ? ecoDrawingFiles[0] : undefined;
                      setDrawingModalState({
                        file: target,
                        initialTab: "compare",
                        initialCompareBeforeId: baseline?.file_id,
                        initialCompareAfterId: target.file_id,
                        initialCompareLayout: "side_by_side",
                      });
                    }}
                  >
                    <Columns2 size={12} />
                    <span>Compare Drawings</span>
                  </button>
                )}
              </div>
            </div>
            <div className="card-body" style={{ display: "flex", flexDirection: "column", gap: 12 }}>
              {/* Inline Revised 3D CAD & 2D Drawing Uploader (Draft, Changes Requested, and In Review) */}
              {canUploadArtifact && showInlineUpload && (
                <form
                  ref={inlineUploadPanelRef}
                  onSubmit={(e) => void handleInlineArtifactUpload(e)}
                  data-testid="eco-inline-upload-panel"
                  style={{
                    padding: "10px 12px",
                    borderRadius: "var(--radius-sm)",
                    border: "1px solid var(--border-strong)",
                    background: "var(--bg-panel)",
                    display: "flex",
                    flexDirection: "column",
                    gap: 10,
                  }}
                >
                  <div
                    style={{
                      display: "flex",
                      justifyContent: "space-between",
                      alignItems: "center",
                      gap: 8,
                      flexWrap: "wrap",
                    }}
                  >
                    <div style={{ display: "flex", alignItems: "center", gap: 6, flexWrap: "wrap" }}>
                      <Upload size={13} style={{ color: "var(--accent)" }} />
                      <strong style={{ fontSize: "var(--text-xs)" }}>
                        Upload Revised 3D CAD or 2D Drawing PDF
                      </strong>
                      <span className="badge badge-neutral mono">{eco.part_id}</span>
                      <span className="badge badge-teal mono">{eco.eco_id}</span>
                    </div>
                    <button
                      type="button"
                      className="btn"
                      style={{ padding: "2px 8px", fontSize: "var(--text-xs)" }}
                      onClick={() => setShowInlineUpload(false)}
                    >
                      Close
                    </button>
                  </div>
                  <div
                    style={{
                      display: "grid",
                      gridTemplateColumns: "minmax(0, 1.8fr) minmax(0, 1fr) 90px",
                      gap: 8,
                    }}
                  >
                    <label className="form-field">
                      <span>File (.step, .stp, .3mf, .glb, .gltf, .stl, .obj, .pdf)</span>
                      <input
                        ref={inlineUploadInputRef}
                        type="file"
                        className="input"
                        accept={ECO_ARTIFACT_FILE_ACCEPT}
                        data-testid="eco-inline-upload-file-input"
                        onChange={(e) =>
                          handleInlineArtifactFileChange(e.target.files?.[0] ?? null)
                        }
                      />
                    </label>
                    <label className="form-field">
                      <span>Document Number</span>
                      <input
                        className="input mono"
                        placeholder={`DRW-${eco.part_id}`}
                        value={inlineUploadDocNumber}
                        data-testid="eco-inline-upload-doc-input"
                        onChange={(e) => {
                          setInlineUploadDocTouched(true);
                          setInlineUploadDocNumber(e.target.value);
                        }}
                      />
                    </label>
                    <label className="form-field">
                      <span>Revision</span>
                      <input
                        className="input mono"
                        placeholder={eco.to_rev || "B"}
                        value={inlineUploadRev}
                        data-testid="eco-inline-upload-rev-input"
                        onChange={(e) => setInlineUploadRev(e.target.value)}
                      />
                    </label>
                  </div>
                  {canEditDraft &&
                    inlineUploadFile &&
                    !(
                      inlineUploadFile.name.toLowerCase().endsWith(".pdf") ||
                      (inlineUploadFile.type || "").toLowerCase().includes("pdf")
                    ) && (
                      <label
                        style={{
                          display: "inline-flex",
                          alignItems: "center",
                          gap: 6,
                          fontSize: "var(--text-xs)",
                          cursor: "pointer",
                        }}
                      >
                        <input
                          type="checkbox"
                          checked={inlineUploadSetAfterFile}
                          onChange={(e) => setInlineUploadSetAfterFile(e.target.checked)}
                          data-testid="eco-inline-upload-set-after-checkbox"
                        />
                        <span>Also attach this 3D CAD file as the ECO After File</span>
                      </label>
                    )}
                  <div
                    style={{
                      display: "flex",
                      justifyContent: "space-between",
                      alignItems: "center",
                      gap: 8,
                      flexWrap: "wrap",
                    }}
                  >
                    <span style={{ fontSize: "var(--text-xs)", color: "var(--text-muted)" }}>
                      Enters the PDM vault as In work linked to {eco.part_id} (Rev{" "}
                      {inlineUploadRev.trim() || eco.to_rev || "B"}) and {eco.eco_id}.
                    </span>
                    <button
                      type="submit"
                      className="btn btn-primary"
                      style={{ padding: "4px 10px", fontSize: "var(--text-xs)" }}
                      disabled={!inlineUploadFile || busyAction !== null}
                      data-testid="eco-inline-upload-submit-btn"
                    >
                      <Upload size={12} />
                      <span>
                        {busyAction === "upload-artifact"
                          ? "Uploading…"
                          : "Upload & Attach to ECO"}
                      </span>
                    </button>
                  </div>
                </form>
              )}

              {/* 3D CAD Revision Preview / Side-by-Side Compare */}
              {ecoCadFiles.length === 0 ? (
                <div
                  data-testid="eco-cad-empty-state"
                  style={{
                    padding: "10px 12px",
                    borderRadius: "var(--radius-sm)",
                    border: "1px dashed var(--border-hairline)",
                    fontSize: "var(--text-xs)",
                    color: "var(--text-secondary)",
                    display: "flex",
                    alignItems: "center",
                    justifyContent: "space-between",
                    flexWrap: "wrap",
                    gap: 8,
                  }}
                >
                  <span style={{ display: "inline-flex", alignItems: "center", gap: 8 }}>
                    <Box size={14} style={{ flexShrink: 0, color: "var(--text-muted)" }} />
                    <span>
                      No 3D CAD model files linked to <strong className="mono">{eco.part_id}</strong> or affected parts yet.
                    </span>
                  </span>
                  {canUploadArtifact && (
                    <button
                      type="button"
                      className="btn"
                      style={{ padding: "2px 8px", fontSize: "var(--text-xs)" }}
                      onClick={() => openInlineArtifactUpload("cad")}
                      data-testid="eco-cad-empty-upload-btn"
                    >
                      <Upload size={11} />
                      <span>Upload 3D CAD</span>
                    </button>
                  )}
                </div>
              ) : ecoCadFiles.length >= 2 && selectedBeforeCad && selectedAfterCad ? (
                <div style={{ display: "flex", flexDirection: "column", gap: 8 }}>
                  <div style={{ display: "grid", gridTemplateColumns: "1fr 1fr", gap: 8 }}>
                    <label className="form-field">
                      <span>Baseline CAD (Rev {eco.from_rev})</span>
                      <select
                        className="select mono"
                        value={selectedBeforeCad.file_id}
                        onChange={(e) => setCadBeforeFileId(e.target.value)}
                        data-testid="eco-cad-before-select"
                      >
                        {ecoCadFiles.map((f) => (
                          <option key={f.file_id} value={f.file_id}>
                            {f.filename} ({formatRevDisplay(f.revision)})
                          </option>
                        ))}
                      </select>
                    </label>
                    <label className="form-field">
                      <span>Proposed CAD (Rev {eco.to_rev})</span>
                      <select
                        className="select mono"
                        value={selectedAfterCad.file_id}
                        onChange={(e) => setCadAfterFileId(e.target.value)}
                        data-testid="eco-cad-after-select"
                      >
                        {ecoCadFiles.map((f) => (
                          <option key={f.file_id} value={f.file_id}>
                            {f.filename} ({formatRevDisplay(f.revision)})
                          </option>
                        ))}
                      </select>
                    </label>
                  </div>
                  {canEditDraft &&
                    isEligibleAfterFile(selectedAfterCad, ecoBeforeFileId, eco.from_rev) && (
                      <div
                        style={{
                          display: "flex",
                          justifyContent: "flex-end",
                          alignItems: "center",
                          gap: 8,
                        }}
                      >
                        {selectedAfterCad.file_id === ecoAfterFileId ? (
                          <span
                            className="badge badge-green"
                            data-testid="eco-after-file-attached-badge"
                          >
                            Attached as ECO After File
                          </span>
                        ) : (
                          <button
                            type="button"
                            className="btn btn-primary"
                            style={{ padding: "3px 10px", fontSize: "var(--text-xs)" }}
                            disabled={busyAction !== null}
                            onClick={() => void handleAttachAfterFile(selectedAfterCad)}
                            data-testid="eco-set-after-file-btn"
                          >
                            <CheckCircle2 size={12} />
                            <span>
                              {busyAction === "attach-after-file"
                                ? "Attaching…"
                                : "Set as ECO After File"}
                            </span>
                          </button>
                        )}
                      </div>
                    )}
                  <div className="grid-2" data-testid="eco-drawer-3d-compare">
                    {[
                      { label: `Rev ${eco.from_rev} Baseline`, file: selectedBeforeCad, accent: "var(--text-primary)" },
                      { label: `Rev ${eco.to_rev} Proposed`, file: selectedAfterCad, accent: "var(--accent)" },
                    ].map((pane) => (
                      <div
                        key={`${pane.label}-${pane.file.file_id}`}
                        style={{
                          border: "1px solid var(--border-hairline)",
                          borderRadius: "var(--radius-sm)",
                          overflow: "hidden",
                        }}
                      >
                        <div
                          style={{
                            padding: "5px 8px",
                            fontSize: "var(--text-xs)",
                            borderBottom: "1px solid var(--border-hairline)",
                            background: "var(--bg-elevated)",
                            display: "flex",
                            justifyContent: "space-between",
                            gap: 6,
                          }}
                        >
                          <strong className="mono" style={{ color: pane.accent }}>{pane.label}</strong>
                          <span className="mono" style={{ color: "var(--text-secondary)" }}>
                            {pane.file.filename}
                          </span>
                        </div>
                        <BomcadViewer3D
                          src={bomcadApi.getCadModelUrl(activeTenant, pane.file.file_id)}
                          fileName={pane.file.filename}
                          theme={theme}
                          hideBuiltinToolbar
                          height={220}
                        />
                      </div>
                    ))}
                  </div>
                  <div
                    data-testid="eco-drawer-3d-diff-summary"
                    style={{
                      border: "1px solid var(--border-hairline)",
                      borderRadius: "var(--radius-sm)",
                      padding: "8px 10px",
                      background: "var(--bg-panel)",
                      display: "flex",
                      flexDirection: "column",
                      gap: 8,
                    }}
                  >
                    <div
                      style={{
                        display: "flex",
                        justifyContent: "space-between",
                        alignItems: "center",
                        gap: 8,
                        flexWrap: "wrap",
                      }}
                    >
                      <div style={{ display: "flex", alignItems: "center", gap: 6 }}>
                        <strong style={{ fontSize: "var(--text-xs)" }}>Volumetric 3D Diff</strong>
                        {eco3dDiffQuery.data && eco3dDiffQuery.data.compareMs > 0 && (
                          <span className="badge badge-neutral mono">
                            {Math.round(eco3dDiffQuery.data.compareMs)} ms
                          </span>
                        )}
                      </div>
                      {hasDistinctCadPair && (
                        <button
                          type="button"
                          className="btn"
                          style={{ padding: "2px 8px", fontSize: "var(--text-xs)" }}
                          disabled={eco3dDiffQuery.isFetching}
                          onClick={() => void eco3dDiffQuery.refetch()}
                          data-testid="eco-drawer-rerun-3d-diff-btn"
                        >
                          <RefreshCw size={11} />
                          <span>{eco3dDiffQuery.isFetching ? "Comparing…" : "Run 3D diff"}</span>
                        </button>
                      )}
                    </div>
                    {!hasDistinctCadPair ? (
                      <div style={{ fontSize: "var(--text-xs)", color: "var(--text-secondary)" }}>
                        Select two distinct CAD files above to compute added and removed volume.
                      </div>
                    ) : eco3dDiffQuery.isLoading ? (
                      <div style={{ fontSize: "var(--text-xs)", color: "var(--text-secondary)" }}>
                        Computing volumetric 3D diff between baseline and proposed revisions…
                      </div>
                    ) : eco3dDiffQuery.isError ? (
                      <div style={{ fontSize: "var(--text-xs)", color: "var(--text-secondary)" }}>
                        3D volumetric diff unavailable: {formatApiError(eco3dDiffQuery.error).message}
                      </div>
                    ) : eco3dDiffQuery.data ? (
                      <>
                        <div
                          style={{
                            display: "grid",
                            gridTemplateColumns: "repeat(4, minmax(0, 1fr))",
                            gap: 8,
                            fontSize: "var(--text-xs)",
                          }}
                        >
                          <div>
                            <div style={{ color: "var(--text-muted)" }}>Added Volume</div>
                            <div
                              className="mono"
                              style={{
                                fontWeight: 650,
                                color:
                                  eco3dDiffQuery.data.addedMm3 > 0.1
                                    ? "var(--status-red)"
                                    : "var(--text-primary)",
                              }}
                            >
                              +{eco3dDiffQuery.data.addedMm3.toFixed(1)} mm³
                            </div>
                          </div>
                          <div>
                            <div style={{ color: "var(--text-muted)" }}>Removed Volume</div>
                            <div className="mono" style={{ fontWeight: 650 }}>
                              -{eco3dDiffQuery.data.removedMm3.toFixed(1)} mm³
                            </div>
                          </div>
                          <div>
                            <div style={{ color: "var(--text-muted)" }}>Net Delta</div>
                            <div className="mono" style={{ fontWeight: 650 }}>
                              {eco3dDiffQuery.data.netDeltaMm3 >= 0 ? "+" : ""}
                              {eco3dDiffQuery.data.netDeltaMm3.toFixed(1)} mm³
                            </div>
                          </div>
                          <div>
                            <div style={{ color: "var(--text-muted)" }}>Max Shift</div>
                            <div className="mono" style={{ fontWeight: 650 }}>
                              {eco3dDiffQuery.data.movedMm.toFixed(2)} mm
                            </div>
                          </div>
                        </div>
                        {(eco3dDiffQuery.data.sizeBefore || eco3dDiffQuery.data.sizeAfter) && (
                          <div style={{ fontSize: "var(--text-xs)", color: "var(--text-secondary)" }}>
                            <strong>Bounding Box:</strong>{" "}
                            <span className="mono">
                              {eco3dDiffQuery.data.sizeBefore
                                ? formatBoundingTriplet(eco3dDiffQuery.data.sizeBefore)
                                : "—"}
                              {" → "}
                              {eco3dDiffQuery.data.sizeAfter
                                ? formatBoundingTriplet(eco3dDiffQuery.data.sizeAfter)
                                : "—"}
                            </span>
                          </div>
                        )}
                        {eco3dDiffQuery.data.summaryText && (
                          <div style={{ fontSize: "var(--text-xs)", color: "var(--text-secondary)" }}>
                            {eco3dDiffQuery.data.summaryText}
                          </div>
                        )}
                      </>
                    ) : null}
                  </div>
                </div>
              ) : selectedBeforeCad ? (
                <div
                  data-testid="eco-drawer-3d-single"
                  style={{
                    border: "1px solid var(--border-hairline)",
                    borderRadius: "var(--radius-sm)",
                    overflow: "hidden",
                  }}
                >
                  <div
                    style={{
                      padding: "6px 10px",
                      fontSize: "var(--text-xs)",
                      borderBottom: "1px solid var(--border-hairline)",
                      background: "var(--bg-elevated)",
                      display: "flex",
                      justifyContent: "space-between",
                      alignItems: "center",
                      gap: 8,
                    }}
                  >
                    <span>
                      <strong className="mono">{selectedBeforeCad.filename}</strong> ·{" "}
                      <span className="mono">{formatRevDisplay(selectedBeforeCad.revision)}</span>
                    </span>
                    <div style={{ display: "inline-flex", alignItems: "center", gap: 6 }}>
                      {canEditDraft &&
                        isEligibleAfterFile(selectedBeforeCad, ecoBeforeFileId, eco.from_rev) &&
                        (selectedBeforeCad.file_id === ecoAfterFileId ? (
                          <span
                            className="badge badge-green"
                            data-testid="eco-after-file-attached-badge"
                          >
                            Attached as ECO After File
                          </span>
                        ) : (
                          <button
                            type="button"
                            className="btn btn-primary"
                            style={{ padding: "2px 8px", fontSize: "var(--text-xs)" }}
                            disabled={busyAction !== null}
                            onClick={() => void handleAttachAfterFile(selectedBeforeCad)}
                            data-testid="eco-set-after-file-btn"
                          >
                            <CheckCircle2 size={11} />
                            <span>
                              {busyAction === "attach-after-file"
                                ? "Attaching…"
                                : "Set as ECO After File"}
                            </span>
                          </button>
                        ))}
                      <span className="badge badge-neutral">
                        {formatPdmState(selectedBeforeCad.pdm_state)}
                      </span>
                    </div>
                  </div>
                  <BomcadViewer3D
                    src={bomcadApi.getCadModelUrl(activeTenant, selectedBeforeCad.file_id)}
                    fileName={selectedBeforeCad.filename}
                    theme={theme}
                    hideBuiltinToolbar
                    height={230}
                  />
                </div>
              ) : null}

              {/* Linked 2D Drawings & Redlines */}
              <div style={{ display: "flex", flexDirection: "column", gap: 6 }}>
                <div style={{ fontSize: "var(--text-xs)", fontWeight: 650, color: "var(--text-muted)" }}>
                  LINKED 2D DRAWINGS &amp; REDLINES ({ecoDrawingFiles.length})
                </div>
                {ecoDrawingFiles.length === 0 ? (
                  <div
                    style={{
                      fontSize: "var(--text-xs)",
                      color: "var(--text-secondary)",
                      display: "flex",
                      alignItems: "center",
                      justifyContent: "space-between",
                      gap: 8,
                      flexWrap: "wrap",
                    }}
                  >
                    <span>
                      No 2D drawing PDFs linked to {eco.part_id} or affected parts yet.
                    </span>
                    {canUploadArtifact && (
                      <button
                        type="button"
                        className="btn"
                        style={{ padding: "2px 8px", fontSize: "var(--text-xs)" }}
                        onClick={() => openInlineArtifactUpload("drawing")}
                        data-testid="eco-drawing-upload-revise-btn"
                      >
                        <Upload size={11} />
                        <span>Upload 2D PDF</span>
                      </button>
                    )}
                  </div>
                ) : (
                  <div style={{ display: "flex", flexDirection: "column", gap: 6 }}>
                    {(() => {
                      const ecoIdLower = eco.eco_id.trim().toLowerCase();
                      const toRevLower = (eco.to_rev ?? "").trim().toLowerCase();
                      const isDrwLinkedToEco = (drw: TenantFileMeta): boolean => {
                        if (isReleasedOrObsoleteFromRev(drw, eco.from_rev)) return false;
                        const drwEco = (drw.eco_id ?? "").trim().toLowerCase();
                        const drwKind = (drw.linked_entity_kind ?? "").trim().toLowerCase();
                        const drwEntity = (drw.linked_entity_id ?? "").trim().toLowerCase();
                        const drwRev = (drw.revision ?? "").trim().toLowerCase();
                        return (
                          drwEco === ecoIdLower ||
                          (drwKind === "eco" && drwEntity === ecoIdLower) ||
                          (Boolean(toRevLower) && drwRev === toRevLower)
                        );
                      };
                      const hasLinkedRevDrawing = ecoDrawingFiles.some(isDrwLinkedToEco);
                      return (
                        <>
                          {ecoDrawingFiles.map((drw) => {
                            const fileRedlines = ecoDrawingRedlines.filter((r) => r.file_id === drw.file_id);
                            const openCount = fileRedlines.filter(
                              (r) => String(r.status ?? "open").toLowerCase() !== "resolved",
                            ).length;
                            const otherDrw = ecoDrawingFiles.find((f) => f.file_id !== drw.file_id);
                            const drwLinkedToEco = isDrwLinkedToEco(drw);
                            return (
                              <div
                                key={drw.file_id}
                                data-testid={`eco-drawing-row-${drw.file_id}`}
                                style={{
                                  padding: "7px 10px",
                                  borderRadius: "var(--radius-sm)",
                                  border: "1px solid var(--border-hairline)",
                                  background: "var(--bg-panel)",
                                  display: "flex",
                                  justifyContent: "space-between",
                                  alignItems: "center",
                                  flexWrap: "wrap",
                                  gap: 8,
                                }}
                              >
                                <div style={{ display: "flex", alignItems: "center", gap: 6, flexWrap: "wrap" }}>
                                  <FileText size={13} style={{ color: "var(--accent)", flexShrink: 0 }} />
                                  <strong className="mono" style={{ fontSize: "var(--text-xs)" }}>
                                    {drw.filename}
                                  </strong>
                                  <span className="badge badge-neutral mono" style={{ fontSize: 10 }}>
                                    {formatRevDisplay(drw.revision)}
                                  </span>
                                  <span className="badge badge-teal" style={{ fontSize: 10 }}>
                                    {formatPdmState(drw.pdm_state)}
                                  </span>
                                  {drwLinkedToEco && (
                                    <span
                                      className="badge badge-green"
                                      style={{ fontSize: 10 }}
                                      data-testid={`eco-drawing-linked-${drw.file_id}`}
                                    >
                                      Linked to ECO
                                    </span>
                                  )}
                                  {fileRedlines.length > 0 && (
                                    <span
                                      className={`badge ${openCount > 0 ? "badge-amber" : "badge-green"} mono`}
                                      style={{ fontSize: 10 }}
                                    >
                                      {openCount} open / {fileRedlines.length} redline{fileRedlines.length === 1 ? "" : "s"}
                                    </span>
                                  )}
                                </div>
                                <div style={{ display: "inline-flex", gap: 6, flexWrap: "wrap", alignItems: "center" }}>
                                  <button
                                    type="button"
                                    className="btn"
                                    style={{ padding: "2px 8px", fontSize: "var(--text-xs)" }}
                                    data-testid={`eco-drawing-inspect-${drw.file_id}`}
                                    onClick={() =>
                                      setDrawingModalState({
                                        file: drw,
                                        initialTab: fileRedlines.length > 0 ? "redlines" : "balloons",
                                      })
                                    }
                                  >
                                    <Eye size={11} />
                                    <span>Inspect</span>
                                  </button>
                                  <button
                                    type="button"
                                    className="btn"
                                    style={{ padding: "2px 8px", fontSize: "var(--text-xs)" }}
                                    data-testid={`eco-drawing-compare-${drw.file_id}`}
                                    onClick={() =>
                                      setDrawingModalState({
                                        file: drw,
                                        initialTab: "compare",
                                        initialCompareBeforeId: otherDrw?.file_id,
                                        initialCompareAfterId: drw.file_id,
                                        initialCompareLayout: "side_by_side",
                                      })
                                    }
                                  >
                                    <Columns2 size={11} />
                                    <span>Compare</span>
                                  </button>
                                </div>
                              </div>
                            );
                          })}
                          {canUploadArtifact && !hasLinkedRevDrawing && (
                            <div
                              data-testid="eco-drawing-revise-hint"
                              style={{
                                fontSize: "var(--text-xs)",
                                color: "var(--text-secondary)",
                                display: "flex",
                                alignItems: "center",
                                justifyContent: "space-between",
                                gap: 8,
                                flexWrap: "wrap",
                              }}
                            >
                              <span>
                                Upload a revised 2D PDF for Rev {eco.to_rev} directly in this ECO (2D drawings attach independently of the 3D CAD After File).
                              </span>
                              <button
                                type="button"
                                className="btn"
                                style={{ padding: "2px 8px", fontSize: "var(--text-xs)" }}
                                onClick={() => openInlineArtifactUpload("drawing")}
                                data-testid="eco-drawing-upload-revise-btn"
                              >
                                <Upload size={11} />
                                <span>Upload 2D PDF</span>
                              </button>
                            </div>
                          )}
                        </>
                      );
                    })()}
                    {ecoDrawingRedlines.length > 0 && (
                      <div
                        data-testid="eco-drawer-redlines-summary"
                        style={{ display: "flex", flexDirection: "column", gap: 4, marginTop: 2 }}
                      >
                        {ecoDrawingRedlines.slice(0, 6).map((r) => {
                          const resolved = String(r.status ?? "open").toLowerCase() === "resolved";
                          return (
                            <div
                              key={r.redline_id}
                              style={{
                                fontSize: "var(--text-xs)",
                                padding: "4px 8px",
                                borderRadius: "var(--radius-sm)",
                                border: "1px dashed var(--border-hairline)",
                                display: "flex",
                                justifyContent: "space-between",
                                gap: 8,
                              }}
                            >
                              <span>
                                <span className={`badge ${resolved ? "badge-green" : "badge-red"}`} style={{ fontSize: 10, marginRight: 6 }}>
                                  {resolved ? "Resolved" : "Open"}
                                </span>
                                {r.label ? <strong className="mono">{r.label}: </strong> : null}
                                {r.text}
                              </span>
                              <span className="mono nowrap" style={{ color: "var(--text-muted)" }}>
                                {r.filename} · Pg {r.page ?? 1}
                              </span>
                            </div>
                          );
                        })}
                      </div>
                    )}
                  </div>
                )}
              </div>
            </div>
          </div>

          {/* Current BOM Lines + BOM Redlines + Routing Changes */}
          <div className="card" data-testid="eco-bom-routing-section">
            <div className="card-header">
              <h3 className="card-title">
                <Layers size={14} />
                <span>BOM Redlines, Current BOM &amp; Routing Changes</span>
              </h3>
              <span className="badge badge-neutral mono">
                {showSapCodes
                  ? `DATUV: ${eco.effective_date || "Immediate"}`
                  : `Effective: ${eco.effective_date || "Immediate"}`}
              </span>
            </div>
            <div className="card-body" style={{ display: "flex", flexDirection: "column", gap: 12 }}>
              {/* Current BOM Lines */}
              <div>
                <div style={{ fontSize: "var(--text-xs)", fontWeight: 650, color: "var(--text-muted)", marginBottom: 6 }}>
                  CURRENT RELEASED BOM FOR {eco.part_id} ({currentBomLines.length} LINES)
                </div>
                {currentBomLines.length === 0 ? (
                  <div style={{ fontSize: "var(--text-xs)", color: "var(--text-secondary)" }}>
                    No existing BOM lines found for {eco.part_id}. Adding BOM redlines will create the revision BOM upon implementation.
                  </div>
                ) : (
                  <div className="table-wrap">
                    <table className="data-table">
                      <thead>
                        <tr>
                          <th>Component</th>
                          <th className="align-right">Qty Per</th>
                          <th>Unit</th>
                          <th>Op Seq</th>
                        </tr>
                      </thead>
                      <tbody>
                        {currentBomLines.map((line, i) => (
                          <tr key={`${line.component_item_id}-${i}`}>
                            <td className="mono" style={{ fontWeight: 650 }}>{line.component_item_id}</td>
                            <td className="align-right mono num">{line.qty_per}</td>
                            <td className="mono">{line.unit}</td>
                            <td className="mono">{line.operation_seq ?? "—"}</td>
                          </tr>
                        ))}
                      </tbody>
                    </table>
                  </div>
                )}
              </div>

              {/* Inline Before / After BOM Diff */}
              {bomDiffRows.length > 0 && (
                <div data-testid="eco-bom-diff-section">
                  <div style={{ fontSize: "var(--text-xs)", fontWeight: 650, color: "var(--text-muted)", marginBottom: 6 }}>
                    BEFORE / AFTER BOM DIFF (REV {eco.from_rev} → REV {eco.to_rev})
                  </div>
                  <div className="table-wrap">
                    <table className="data-table">
                      <thead>
                        <tr>
                          <th>Change</th>
                          <th>Component</th>
                          <th className="align-right">Before Qty</th>
                          <th className="align-right">After Qty</th>
                          <th className="align-right">Unit Cost</th>
                          <th className="align-right">Cost Delta</th>
                        </tr>
                      </thead>
                      <tbody>
                        {bomDiffRows.map((row) => (
                          <tr key={row.partId}>
                            <td>
                              <span
                                className={`badge ${
                                  row.kind === "added"
                                    ? "badge-green"
                                    : row.kind === "removed"
                                      ? "badge-red"
                                      : row.kind === "changed"
                                        ? "badge-amber"
                                        : "badge-neutral"
                                }`}
                              >
                                {row.kind === "added"
                                  ? "Added"
                                  : row.kind === "removed"
                                    ? "Removed"
                                    : row.kind === "changed"
                                      ? "Changed"
                                      : "Same"}
                              </span>
                            </td>
                            <td className="mono" style={{ fontWeight: 650 }}>{row.partId}</td>
                            <td className="align-right mono num">
                              {row.before ? `${row.before.qtyText} ${row.before.unit}` : "—"}
                            </td>
                            <td className="align-right mono num">
                              {row.after ? `${row.after.qtyText} ${row.after.unit}` : "—"}
                            </td>
                            <td className="align-right money">{formatMoney(row.unitCost)}</td>
                            <td
                              className="align-right money"
                              style={{
                                color:
                                  row.deltaExt > 0.001
                                    ? "var(--status-orange)"
                                    : row.deltaExt < -0.001
                                      ? "var(--status-green)"
                                      : undefined,
                              }}
                            >
                              {row.deltaExt >= 0 ? `+${formatMoney(row.deltaExt)}` : formatMoney(row.deltaExt)}
                            </td>
                          </tr>
                        ))}
                      </tbody>
                    </table>
                  </div>
                </div>
              )}

              {/* Proposed BOM Redlines */}
              <div>
                <div style={{ fontSize: "var(--text-xs)", fontWeight: 650, color: "var(--text-muted)", marginBottom: 6 }}>
                  PROPOSED BOM REDLINES ({(eco.bom_changes ?? []).length})
                </div>
                {(!eco.bom_changes || eco.bom_changes.length === 0) ? (
                  <div style={{ fontSize: "var(--text-xs)", color: "var(--text-secondary)" }}>No BOM line changes attached.</div>
                ) : (
                  <div style={{ display: "flex", flexWrap: "wrap", gap: 6 }}>
                    {eco.bom_changes.map((ch, idx) => {
                      const b = formatBomBadge(ch);
                      return (
                        <span key={idx} className={`badge ${b.cls} mono`}>
                          {b.label}
                          {ch.note ? ` · ${ch.note}` : ""}
                        </span>
                      );
                    })}
                  </div>
                )}
              </div>

              {/* Proposed Routing Changes */}
              <div>
                <div style={{ fontSize: "var(--text-xs)", fontWeight: 650, color: "var(--text-muted)", marginBottom: 6, display: "flex", alignItems: "center", gap: 4 }}>
                  <Wrench size={12} />
                  <span>PROPOSED ROUTING CHANGES ({(eco.routing_changes ?? []).length})</span>
                </div>
                {(!eco.routing_changes || eco.routing_changes.length === 0) ? (
                  <div style={{ fontSize: "var(--text-xs)", color: "var(--text-secondary)" }}>No routing operation changes attached.</div>
                ) : (
                  <div style={{ display: "flex", flexDirection: "column", gap: 6 }}>
                    {eco.routing_changes.map((rc, idx) => {
                      const b = formatRoutingBadge(rc);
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
                            fontSize: "var(--text-xs)",
                          }}
                        >
                          <span className={`badge ${b.cls} mono`}>{b.label}</span>
                          <span className="mono" style={{ color: "var(--text-secondary)" }}>
                            {rc.setup_min !== undefined ? `Setup ${rc.setup_min}m` : ""}
                            {rc.run_min_per_unit !== undefined ? ` · Run ${rc.run_min_per_unit}m/ea` : ""}
                            {rc.instructions ? ` · ${rc.instructions}` : ""}
                          </span>
                        </div>
                      );
                    })}
                  </div>
                )}
              </div>
            </div>
          </div>

          {/* Special-Order Cost, Schedule Slip & Margin Impact */}
          {(() => {
            const impactedOrders = Array.isArray(specialOrderImpact?.impacted_sales_orders)
              ? specialOrderImpact.impacted_sales_orders
              : [];
            const matDeltaUnit = parseDecimal(specialOrderImpact?.material_cost_delta_per_unit ?? "0");
            const laborDeltaUnit = parseDecimal(specialOrderImpact?.labor_cost_delta_per_unit ?? "0");
            const setupDeltaBatch = parseDecimal(specialOrderImpact?.setup_cost_delta_per_batch ?? "0");
            const matLtDays = Number(specialOrderImpact?.material_lead_time_delta_days ?? 0);
            const routingDays = Number(specialOrderImpact?.routing_schedule_delta_days ?? 0);
            const estSlipDays = Number(
              specialOrderImpact?.max_delivery_slip_days ??
                specialOrderImpact?.estimated_slip_days ??
                0,
            );
            const totalCostDelta = parseDecimal(specialOrderImpact?.total_cost_delta_across_orders ?? "0");
            const totalMarginDelta = parseDecimal(
              specialOrderImpact?.total_margin_delta_across_orders ?? "0",
            );
            return (
              <div className="card" data-testid="eco-special-order-impact-section">
                <div className="card-header" style={{ flexWrap: "wrap", gap: 8 }}>
                  <h3 className="card-title">
                    <Link2 size={14} />
                    <span>Special-Order &amp; Margin Impact</span>
                  </h3>
                  <div style={{ display: "flex", gap: 6, alignItems: "center", flexWrap: "wrap" }}>
                    <span className="badge badge-neutral mono">
                      {impactedOrders.length} affected SO{impactedOrders.length === 1 ? "" : "s"}
                    </span>
                    {estSlipDays > 0 && (
                      <span className="badge badge-orange mono">
                        +{estSlipDays}d slip
                      </span>
                    )}
                    {canLinkSalesOrder && (
                      <button
                        type="button"
                        className="btn"
                        style={{ padding: "3px 9px", fontSize: "var(--text-xs)" }}
                        data-testid="eco-link-so-toggle-btn"
                        onClick={() => setShowLinkSoForm((v) => !v)}
                      >
                        <Link2 size={11} />
                        <span>{showLinkSoForm ? "Cancel Link" : "Link Sales Order"}</span>
                      </button>
                    )}
                  </div>
                </div>
                <div className="card-body" style={{ display: "flex", flexDirection: "column", gap: 10 }}>
                  {showLinkSoForm && canLinkSalesOrder && (
                    <form
                      onSubmit={(e) => void handleLinkSalesOrder(e)}
                      data-testid="eco-link-so-form"
                      style={{
                        padding: 10,
                        borderRadius: "var(--radius-sm)",
                        border: "1px solid var(--border-hairline)",
                        background: "var(--bg-panel)",
                        display: "flex",
                        flexDirection: "column",
                        gap: 8,
                      }}
                    >
                      <div style={{ display: "grid", gridTemplateColumns: "1fr 1.6fr", gap: 8 }}>
                        <label className="form-field">
                          <span>Sales Order ID</span>
                          <input
                            className="input mono"
                            required
                            list="eco-link-so-options"
                            placeholder="e.g. SO-2026-0042"
                            value={linkSoId}
                            onChange={(e) => setLinkSoId(e.target.value)}
                            data-testid="eco-link-so-input"
                          />
                          <datalist id="eco-link-so-options">
                            {availableSalesOrders.map((so) => (
                              <option key={so.id} value={so.id}>
                                {so.id} · {so.customer_id} ({formatStatusLabel(so.status)})
                              </option>
                            ))}
                          </datalist>
                        </label>
                        <label className="form-field">
                          <span>Reason (optional)</span>
                          <input
                            className="input"
                            placeholder="e.g. Customer-requested special-order revision"
                            value={linkSoReason}
                            onChange={(e) => setLinkSoReason(e.target.value)}
                            data-testid="eco-link-so-reason-input"
                          />
                        </label>
                      </div>
                      <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", flexWrap: "wrap", gap: 8 }}>
                        <label style={{ display: "inline-flex", alignItems: "center", gap: 6, fontSize: "var(--text-xs)", cursor: "pointer" }}>
                          <input
                            type="checkbox"
                            checked={linkSoNotified}
                            onChange={(e) => setLinkSoNotified(e.target.checked)}
                            data-testid="eco-link-so-notified-checkbox"
                          />
                          <span>Customer notified of cost/schedule impact</span>
                        </label>
                        <button
                          type="submit"
                          className="btn btn-primary"
                          style={{ padding: "4px 10px", fontSize: "var(--text-xs)" }}
                          disabled={busyAction === "link-so" || !linkSoId.trim()}
                          data-testid="eco-link-so-submit-btn"
                        >
                          {busyAction === "link-so" ? "Linking…" : "Link Sales Order"}
                        </button>
                      </div>
                    </form>
                  )}

                  {/* Per-Unit Cost, Routing, Slip & Margin Rollup */}
                  <div
                    style={{
                      display: "grid",
                      gridTemplateColumns: "repeat(auto-fit, minmax(140px, 1fr))",
                      gap: 8,
                    }}
                  >
                    <div
                      style={{
                        padding: "8px 10px",
                        borderRadius: "var(--radius-sm)",
                        border: "1px solid var(--border-hairline)",
                        background: "var(--bg-panel)",
                      }}
                    >
                      <div style={{ fontSize: 10.5, color: "var(--text-muted)", fontWeight: 600 }}>
                        BOM Material Δ / Unit
                      </div>
                      <div
                        className="mono num"
                        style={{
                          fontWeight: 700,
                          marginTop: 2,
                          color:
                            matDeltaUnit > 0.001
                              ? "var(--status-orange)"
                              : matDeltaUnit < -0.001
                                ? "var(--status-green)"
                                : undefined,
                        }}
                      >
                        {formatSignedMoney(matDeltaUnit)}
                      </div>
                    </div>

                    <div
                      style={{
                        padding: "8px 10px",
                        borderRadius: "var(--radius-sm)",
                        border: "1px solid var(--border-hairline)",
                        background: "var(--bg-panel)",
                      }}
                    >
                      <div style={{ fontSize: 10.5, color: "var(--text-muted)", fontWeight: 600 }}>
                        Routing Labor / Setup Δ
                      </div>
                      <div className="mono num" style={{ fontWeight: 700, marginTop: 2 }}>
                        {formatSignedMoney(laborDeltaUnit)} / ea
                      </div>
                      <div className="mono" style={{ fontSize: 10.5, color: "var(--text-muted)" }}>
                        Setup {formatSignedMoney(setupDeltaBatch)}
                      </div>
                    </div>

                    <div
                      style={{
                        padding: "8px 10px",
                        borderRadius: "var(--radius-sm)",
                        border: "1px solid var(--border-hairline)",
                        background: "var(--bg-panel)",
                      }}
                    >
                      <div style={{ fontSize: 10.5, color: "var(--text-muted)", fontWeight: 600 }}>
                        FIFO Schedule Slip
                      </div>
                      <div
                        className="mono num"
                        style={{
                          fontWeight: 700,
                          marginTop: 2,
                          color: estSlipDays > 0 ? "var(--status-orange)" : "var(--status-green)",
                        }}
                      >
                        {estSlipDays > 0 ? `+${estSlipDays} days` : "On schedule"}
                      </div>
                      <div className="mono" style={{ fontSize: 10.5, color: "var(--text-muted)" }}>
                        Mat +{matLtDays}d · WC +{routingDays}d
                      </div>
                    </div>

                    <div
                      style={{
                        padding: "8px 10px",
                        borderRadius: "var(--radius-sm)",
                        border: "1px solid var(--border-hairline)",
                        background: "var(--bg-panel)",
                      }}
                    >
                      <div style={{ fontSize: 10.5, color: "var(--text-muted)", fontWeight: 600 }}>
                        Order Margin Δ
                      </div>
                      <div
                        className="mono num"
                        style={{
                          fontWeight: 700,
                          marginTop: 2,
                          color:
                            totalMarginDelta < -0.001
                              ? "var(--status-red)"
                              : totalMarginDelta > 0.001
                                ? "var(--status-green)"
                                : undefined,
                        }}
                      >
                        {formatSignedMoney(totalMarginDelta)}
                      </div>
                      <div className="mono" style={{ fontSize: 10.5, color: "var(--text-muted)" }}>
                        Cost Δ {formatSignedMoney(totalCostDelta)}
                      </div>
                    </div>
                  </div>

                  {impactedOrders.length === 0 ? (
                    <div style={{ fontSize: "var(--text-xs)", color: "var(--text-secondary)" }}>
                      No open Sales Orders are matched to {eco.part_id} yet. Link a special order above to quantify cost, margin, and ship-date impact.
                    </div>
                  ) : (
                    <div className="table-wrap">
                      <table className="data-table">
                        <thead>
                          <tr>
                            <th>Sales Order</th>
                            <th className="align-right">Qty</th>
                            <th className="align-right">Cost Δ</th>
                            <th className="align-right">Margin Δ</th>
                            <th>Revised Ship Date</th>
                          </tr>
                        </thead>
                        <tbody>
                          {impactedOrders.map((so) => {
                            const marginVal = parseDecimal(so.margin_delta ?? "0");
                            const slip = Number(so.delivery_slip_days ?? 0);
                            const shortComps = Array.isArray(so.slip_breakdown?.short_components)
                              ? so.slip_breakdown.short_components
                              : [];
                            return (
                              <tr key={so.sales_order_id} data-testid={`eco-impact-so-row-${so.sales_order_id}`}>
                                <td>
                                  <div style={{ display: "flex", alignItems: "center", gap: 6, flexWrap: "wrap" }}>
                                    <button
                                      type="button"
                                      className="btn btn-ghost mono"
                                      style={{ padding: "1px 5px", fontSize: "var(--text-xs)", fontWeight: 700 }}
                                      onClick={() => {
                                        emitNavHints({
                                          "bomcad.sales.tab": "orders",
                                          "bomcad.sales.focusOrderId": so.sales_order_id,
                                        });
                                        onClose();
                                        navigate("ops.sales");
                                      }}
                                    >
                                      {so.sales_order_id} ↗
                                    </button>
                                    <span className="badge badge-neutral" style={{ fontSize: 10 }}>
                                      {formatLinkSourceLabel(so.link_source)}
                                    </span>
                                    {so.is_special_order && (
                                      <span className="badge badge-teal" style={{ fontSize: 10 }}>
                                        Special Order
                                      </span>
                                    )}
                                    {so.customer_notified && (
                                      <span className="badge badge-green" style={{ fontSize: 10 }}>
                                        Notified
                                      </span>
                                    )}
                                  </div>
                                  <div style={{ fontSize: "var(--text-xs)", color: "var(--text-secondary)", marginTop: 2 }}>
                                    {so.customer_name || so.customer_id || "Customer"}
                                    {so.status ? ` · ${formatStatusLabel(so.status)}` : ""}
                                    {so.linked_reason ? ` · ${so.linked_reason}` : ""}
                                  </div>
                                </td>
                                <td className="align-right mono num">{so.impacted_qty ?? "0"}</td>
                                <td className="align-right money">
                                  {formatSignedMoney(so.total_cost_delta ?? "0")}
                                </td>
                                <td
                                  className="align-right money"
                                  style={{
                                    fontWeight: 650,
                                    color:
                                      marginVal < -0.001
                                        ? "var(--status-red)"
                                        : marginVal > 0.001
                                          ? "var(--status-green)"
                                          : undefined,
                                  }}
                                >
                                  {formatSignedMoney(marginVal)}
                                </td>
                                <td>
                                  <div style={{ display: "flex", alignItems: "center", gap: 6, flexWrap: "wrap" }}>
                                    <span className="mono" style={{ fontSize: "var(--text-xs)" }}>
                                      {so.original_promised_date || "—"} →{" "}
                                      <strong>{so.revised_projected_ship_date || so.original_promised_date || "—"}</strong>
                                    </span>
                                    <span className={`badge ${slip > 0 ? "badge-orange" : "badge-green"} mono`} style={{ fontSize: 10 }}>
                                      {slip > 0 ? `+${slip}d` : "On time"}
                                    </span>
                                  </div>
                                  {shortComps.length > 0 && (
                                    <div style={{ display: "flex", gap: 4, flexWrap: "wrap", marginTop: 3 }}>
                                      {shortComps.map((sc) => (
                                        <span key={sc.part_id} className="badge badge-red mono" style={{ fontSize: 10 }}>
                                          Short {sc.part_id} ({sc.shortage_qty}, LT {sc.lead_time_days ?? 0}d)
                                        </span>
                                      ))}
                                    </div>
                                  )}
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
            );
          })()}

          {/* Open Work Orders & Push BOM Redlines */}
          {(() => {
            const directIdSet = new Set(directBuildWorkOrders.map((wo) => wo.id));
            const selectedDirectWoIds = selectedWoIds.filter((id) => directIdSet.has(id));
            const hasDirectWos = directBuildWorkOrders.length > 0;
            return (
              <div className="card" data-testid="eco-push-wo-section">
                <div className="card-header">
                  <h3 className="card-title">
                    <GitBranch size={14} />
                    <span>Open Work Orders ({openWorkOrders.length})</span>
                  </h3>
                  {openWorkOrders.length > 0 && (
                    <button
                      type="button"
                      className="btn btn-primary"
                      style={{ padding: "4px 10px", fontSize: "var(--text-xs)" }}
                      disabled={
                        !canPushToWorkOrders ||
                        busyAction === "push-wo" ||
                        !hasDirectWos ||
                        selectedDirectWoIds.length === 0
                      }
                      title={
                        !canPushToWorkOrders
                          ? "Approve or implement ECO before pushing redlines to open shop work orders"
                          : !hasDirectWos
                            ? "Only parent assembly work orders are open; BOM redlines push to direct-build work orders only"
                            : "Push approved BOM redlines to selected direct-build work orders"
                      }
                      onClick={() => void handlePushToWorkOrders()}
                      data-testid="eco-push-work-orders-btn"
                    >
                      <Play size={11} />
                      <span>
                        {busyAction === "push-wo"
                          ? "Pushing…"
                          : !hasDirectWos
                            ? "No Direct-Build WOs to Push"
                            : `Push BOM Redlines to ${selectedDirectWoIds.length} Work Order(s)`}
                      </span>
                    </button>
                  )}
                </div>
                <div className="card-body" style={{ display: "flex", flexDirection: "column", gap: 8 }}>
                  {pushWoSummary && (
                    <div className="banner banner-ok" data-testid="eco-push-wo-summary">
                      <span>{pushWoSummary}</span>
                    </div>
                  )}
                  {pushWoWarnings.length > 0 && (
                    <div
                      className="banner banner-warn"
                      data-testid="eco-push-wo-warnings"
                      style={{ flexDirection: "column", alignItems: "flex-start", gap: 4 }}
                    >
                      <strong>WIP Cutover Warnings ({pushWoWarnings.length})</strong>
                      {pushWoWarnings.map((w, idx) => (
                        <div key={idx} style={{ fontSize: "var(--text-xs)" }}>
                          {formatWipWarningText(w)}
                        </div>
                      ))}
                    </div>
                  )}
                  {openWorkOrders.length === 0 ? (
                    <div style={{ fontSize: "var(--text-xs)", color: "var(--text-secondary)" }}>
                      No open work orders currently reference {eco.part_id}.
                    </div>
                  ) : (
                    <>
                      {hasDirectWos ? (
                        <div
                          style={{ display: "flex", flexDirection: "column", gap: 6 }}
                          data-testid="eco-direct-build-wos"
                        >
                          {parentAssemblyWorkOrders.length > 0 && (
                            <div style={{ fontSize: "var(--text-xs)", fontWeight: 650, color: "var(--text-muted)" }}>
                              Direct-Build Work Orders ({directBuildWorkOrders.length})
                            </div>
                          )}
                          {directBuildWorkOrders.map((wo) => {
                            const checked = selectedWoIds.includes(wo.id);
                            return (
                              <label
                                key={wo.id}
                                style={{
                                  display: "flex",
                                  alignItems: "center",
                                  justifyContent: "space-between",
                                  gap: 8,
                                  padding: "6px 8px",
                                  borderRadius: "var(--radius-sm)",
                                  border: "1px solid var(--border-hairline)",
                                  fontSize: "var(--text-xs)",
                                  cursor: "pointer",
                                }}
                              >
                                <span style={{ display: "inline-flex", alignItems: "center", gap: 8 }}>
                                  <input
                                    type="checkbox"
                                    checked={checked}
                                    onChange={(e) =>
                                      setSelectedWoIds((prev) =>
                                        e.target.checked
                                          ? [...prev, wo.id]
                                          : prev.filter((id) => id !== wo.id),
                                      )
                                    }
                                  />
                                  <strong className="mono">{wo.id}</strong>
                                  <span className="mono">
                                    {wo.item_id} ({formatRevDisplay(wo.revision)})
                                  </span>
                                  <span>Qty {wo.qty_ordered}</span>
                                </span>
                                <span className="badge badge-neutral">
                                  {formatStatusLabel(wo.status || "open")}
                                </span>
                              </label>
                            );
                          })}
                        </div>
                      ) : (
                        <div style={{ fontSize: "var(--text-xs)", color: "var(--text-secondary)" }}>
                          No open direct-build work orders for <span className="mono">{eco.part_id}</span>.
                        </div>
                      )}

                      {parentAssemblyWorkOrders.length > 0 && (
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
                          data-testid="eco-parent-assembly-wos"
                        >
                          <div style={{ fontSize: "var(--text-xs)", fontWeight: 650, color: "var(--text-muted)" }}>
                            Impacted Parent Assembly WOs ({parentAssemblyWorkOrders.length})
                          </div>
                          <div style={{ fontSize: "var(--text-xs)", color: "var(--text-secondary)" }}>
                            Informational only — these open work orders consume{" "}
                            <span className="mono">{eco.part_id}</span> as a component and do not receive direct BOM redline pushes.
                          </div>
                          <div style={{ display: "flex", flexDirection: "column", gap: 4 }}>
                            {parentAssemblyWorkOrders.map((wo) => (
                              <div
                                key={wo.id}
                                style={{
                                  display: "flex",
                                  alignItems: "center",
                                  justifyContent: "space-between",
                                  gap: 8,
                                  padding: "5px 8px",
                                  borderRadius: "var(--radius-sm)",
                                  border: "1px solid var(--border-hairline)",
                                  background: "var(--bg-card)",
                                  fontSize: "var(--text-xs)",
                                }}
                              >
                                <span style={{ display: "inline-flex", alignItems: "center", gap: 8 }}>
                                  <strong className="mono">{wo.id}</strong>
                                  <span className="mono">
                                    {wo.item_id} ({formatRevDisplay(wo.revision)})
                                  </span>
                                  <span>Qty {wo.qty_ordered}</span>
                                </span>
                                <span className="badge badge-neutral">
                                  {formatStatusLabel(wo.status || "open")}
                                </span>
                              </div>
                            ))}
                          </div>
                        </div>
                      )}
                    </>
                  )}
                </div>
              </div>
            );
          })()}

          {/* Open Purchase Order Exposure */}
          <div className="card" data-testid="eco-open-po-exposure-section">
            <div className="card-header">
              <h3 className="card-title">
                <ShoppingCart size={14} />
                <span>Open PO Exposure ({openPoExposure.length} line{openPoExposure.length === 1 ? "" : "s"})</span>
              </h3>
              {openPoExposure.length > 0 && (
                <span className="badge badge-orange mono">
                  {formatMoney(
                    openPoExposure.reduce(
                      (acc, r) => acc + parseDecimal(String(r.open_exposure_value ?? "0")),
                      0,
                    ),
                    String(openPoExposure[0]?.currency ?? "USD"),
                  )}
                </span>
              )}
            </div>
            <div className="card-body">
              {openPoExposure.length === 0 ? (
                <div style={{ fontSize: "var(--text-xs)", color: "var(--text-secondary)" }}>
                  No open purchase order lines exposed to {eco.part_id} or its changed BOM components.
                </div>
              ) : (
                <div className="table-wrap">
                  <table className="data-table">
                    <thead>
                      <tr>
                        <th>PO #</th>
                        <th>Vendor</th>
                        <th>Part</th>
                        <th className="align-right">Open Qty</th>
                        <th className="align-right">Exposure</th>
                        <th>Expected</th>
                      </tr>
                    </thead>
                    <tbody>
                      {openPoExposure.map((po, idx) => (
                        <tr key={`${String(po.po_id ?? idx)}-${String(po.line_no ?? idx)}`}>
                          <td className="mono" style={{ fontWeight: 650 }}>{String(po.po_id ?? "—")}</td>
                          <td className="mono">{String(po.vendor_id ?? "—")}</td>
                          <td className="mono">{String(po.part_id ?? "—")}</td>
                          <td className="align-right mono num">
                            {String(po.open_qty ?? "0")} {String(po.unit ?? "ea")}
                          </td>
                          <td className="align-right money">
                            {formatMoney(
                              String(po.open_exposure_value ?? "0"),
                              String(po.currency ?? "USD"),
                            )}
                          </td>
                          <td className="mono nowrap">{String(po.expected_delivery ?? "—")}</td>
                        </tr>
                      ))}
                    </tbody>
                  </table>
                </div>
              )}
            </div>
          </div>

          {/* Where Used Summary */}
          <div className="card" data-testid="eco-where-used-section">
            <div className="card-header">
              <h3 className="card-title">
                <ListTree size={14} />
                <span>{showSapCodes ? "Where Used (CS15)" : "Where Used"} · {eco.part_id}</span>
              </h3>
              <span className="badge badge-teal mono">
                {whereUsedQuery.isLoading
                  ? "Checking…"
                  : `${whereUsedQuery.data?.total_parents ?? 0} parent assemblies`}
              </span>
            </div>
            <div className="card-body">
              {whereUsedParents.length === 0 ? (
                <div style={{ fontSize: "var(--text-xs)", color: "var(--text-secondary)" }}>
                  Top-level assembly or not referenced as a component in any parent BOM.
                </div>
              ) : (
                <div className="table-wrap">
                  <table className="data-table">
                    <thead>
                      <tr>
                        <th>Parent Assembly</th>
                        <th>Depth</th>
                        <th className="align-right">Qty / Cumul.</th>
                        <th className="align-right">Open WOs / SOs</th>
                      </tr>
                    </thead>
                    <tbody>
                      {whereUsedParents.map((p, idx) => (
                        <tr key={`${p.parent_part_id}-${idx}`}>
                          <td>
                            <div className="mono" style={{ fontWeight: 650 }}>
                              {p.parent_part_id}{" "}
                              <span className="badge badge-neutral">
                                {formatRevDisplay(p.parent_rev)}
                              </span>
                            </div>
                            <div style={{ fontSize: "var(--text-xs)", color: "var(--text-secondary)" }}>
                              {p.parent_name}
                            </div>
                          </td>
                          <td className="mono">L{p.depth}</td>
                          <td className="align-right mono num">
                            {p.qty_per} / {p.cumulative_qty_per} {p.unit}
                          </td>
                          <td className="align-right mono num">
                            {p.open_work_orders} WO · {p.open_sales_orders} SO
                          </td>
                        </tr>
                      ))}
                    </tbody>
                  </table>
                </div>
              )}
            </div>
          </div>

          {/* Full EventStore Activity Timeline + Threaded @mention Comments */}
          <div className="card" data-testid="eco-comments-section">
            <div className="card-header">
              <h3 className="card-title">
                <MessageSquare size={14} />
                <span>Review Discussion &amp; Activity Timeline ({timelineItems.length})</span>
              </h3>
              <span className="badge badge-neutral mono">
                <History size={10} />
                <span>{auditEvents.length} audit · {comments.length} comment{comments.length === 1 ? "" : "s"}</span>
              </span>
            </div>
            <div className="card-body" style={{ display: "flex", flexDirection: "column", gap: 10 }}>
              {timelineItems.length === 0 ? (
                <div style={{ fontSize: "var(--text-xs)", color: "var(--text-secondary)" }}>
                  No review comments or lifecycle events recorded yet. Use <span className="mono">@name</span> to notify engineers or quality reviewers.
                </div>
              ) : (
                <div
                  style={{ display: "flex", flexDirection: "column", gap: 8 }}
                  data-testid="eco-activity-timeline"
                >
                  {timelineItems.map((item) => {
                    if (item.kind === "audit") {
                      const ev = item.event;
                      const actor =
                        formatEcoActor(ev.actor_name, ev.actor ?? ev.actor_id, memberDisplayById) ||
                        "System";
                      const summary = summarizeAuditEvent(ev);
                      const ts = (ev.occurred_at || ev.recorded_at || "").slice(0, 16).replace("T", " ");
                      return (
                        <div
                          key={item.id}
                          data-testid={`eco-audit-event-${ev.event_type}`}
                          style={{
                            padding: "6px 10px",
                            borderRadius: "var(--radius-sm)",
                            border: "1px dashed var(--border-hairline)",
                            background: "var(--bg-card)",
                            fontSize: "var(--text-xs)",
                            display: "flex",
                            justifyContent: "space-between",
                            alignItems: "flex-start",
                            gap: 8,
                          }}
                        >
                          <div style={{ display: "flex", alignItems: "center", gap: 6, flexWrap: "wrap" }}>
                            <span className="badge badge-teal">{formatAuditEventLabel(ev.event_type)}</span>
                            <strong>{actor}</strong>
                            {summary && <span style={{ color: "var(--text-secondary)" }}>— {summary}</span>}
                          </div>
                          <span className="mono nowrap" style={{ color: "var(--text-muted)" }}>
                            {ts}
                          </span>
                        </div>
                      );
                    }
                    const c = item.comment;
                    const commentAuthor =
                      formatEcoActor(c.author_name, c.author_id, memberDisplayById) || "Team member";
                    return (
                      <div
                        key={item.id}
                        style={{
                          padding: 8,
                          borderRadius: "var(--radius-sm)",
                          border: "1px solid var(--border-hairline)",
                          background: "var(--bg-panel)",
                          fontSize: "var(--text-sm)",
                        }}
                      >
                        <div style={{ display: "flex", justifyContent: "space-between", fontSize: "var(--text-xs)", marginBottom: 4 }}>
                          <strong>{commentAuthor}</strong>
                          <span className="mono" style={{ color: "var(--text-muted)" }}>
                            {c.created_at.slice(0, 16).replace("T", " ")}
                          </span>
                        </div>
                        <div style={{ whiteSpace: "pre-wrap" }}>{c.body}</div>
                        {c.mentions && c.mentions.length > 0 && (
                          <div style={{ display: "flex", gap: 4, flexWrap: "wrap", marginTop: 4 }}>
                            {c.mentions.map((m) => (
                              <span key={m} className="badge badge-blue mono">
                                @{m}
                              </span>
                            ))}
                          </div>
                        )}
                      </div>
                    );
                  })}
                </div>
              )}

              {canPostComment && (
                <form onSubmit={(e) => void handlePostComment(e)} style={{ display: "flex", flexDirection: "column", gap: 6 }}>
                  {members.length > 0 && (
                    <div style={{ display: "flex", flexWrap: "wrap", gap: 4, alignItems: "center" }}>
                      <span style={{ fontSize: "var(--text-xs)", color: "var(--text-muted)" }}>Mention:</span>
                      {members.slice(0, 6).map((m) => {
                        const handle = m.email.split("@")[0];
                        return (
                          <button
                            key={m.user_id}
                            type="button"
                            className="btn"
                            style={{ padding: "1px 6px", fontSize: "var(--text-xs)" }}
                            onClick={() =>
                              setCommentBody((prev) => `${prev}${prev && !prev.endsWith(" ") ? " " : ""}@${handle} `)
                            }
                          >
                            @{handle}
                          </button>
                        );
                      })}
                    </div>
                  )}
                  <div style={{ display: "flex", gap: 6 }}>
                    <input
                      className="input"
                      style={{ flex: 1 }}
                      placeholder="Add a review comment (supports @mentions)…"
                      value={commentBody}
                      onChange={(e) => setCommentBody(e.target.value)}
                      data-testid="eco-comment-input"
                    />
                    <button
                      type="submit"
                      className="btn btn-primary"
                      disabled={postingComment || !commentBody.trim()}
                      data-testid="eco-comment-submit-btn"
                    >
                      <Send size={12} />
                      <span>{postingComment ? "Posting…" : "Post"}</span>
                    </button>
                  </div>
                </form>
              )}
            </div>
          </div>
        </div>
      )}
      <DrawingViewerModal
        file={drawingModalState?.file ?? null}
        initialTab={drawingModalState?.initialTab}
        initialCompareBeforeId={drawingModalState?.initialCompareBeforeId}
        initialCompareAfterId={drawingModalState?.initialCompareAfterId}
        initialCompareLayout={drawingModalState?.initialCompareLayout}
        onClose={() => setDrawingModalState(null)}
      />
    </DrawerModal>
  );
}
