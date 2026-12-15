import { useEffect, useMemo, useRef, useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import type { ColumnDef } from "@tanstack/react-table";
import {
  AlertOctagon,
  CheckCircle2,
  ClipboardCheck,
  FileCheck2,
  Gauge,
  Plus,
  Ruler,
  ShieldAlert,
  ShieldCheck,
  Trash2,
  Upload,
  Wrench,
} from "lucide-react";
import { DataTable } from "../../components/DataTable";
import { DrawerModal } from "../../components/DrawerModal";
import { LinkedIssues } from "../issues/LinkedIssues";
import { OpenEscalationsChip } from "../../components/OpenEscalationsChip";
import { RecordLink, useOpenRecord } from "../../components/RecordLink";
import { RowActionMenu, type RowActionItem } from "../../components/RowActionMenu";
import { BomcadApiError, bomcadApi } from "../../api/client";
import { useQueryErrorToast } from "../../api/useQueryErrorToast";
import {
  DEMO_GAUGES,
  DEMO_QUALITY_CERTS,
  type DemoGauge,
  type DemoQualityCert,
} from "../../data/demoWorkspace";
import {
  fileToBase64,
  formatMoney,
  parseDecimal,
  todayIsoDate,
  triggerBlobDownload,
  countOf,
} from "../../lib/format";
import { formatEnumLabel, formatStatusLabel } from "../../lib/enumLabels";
import { consumeNavHint, useNavHintListener } from "../../lib/navHints";
import { useShowSapCodes } from "../../lib/preferences";
import { useAppState, useCapabilities } from "../../state/AppStateContext";
import type {
  CreateQualityInspectionRequest,
  CreateQualityNcrRequest,
  ItemRecord,
  MrbDispositionKind,
  PlantRecord,
  QualityCapaDto,
  QualityCharacteristicDto,
  QualityCorrectiveActionDto,
  QualityGaugeDto,
  QualityInspectionDto,
  QualityNcrDto,
  QualityPlanDto,
  TenantFileMeta,
  WorkOrderRecord,
} from "../../types/domain";

type QualitySubtab = "ncrs" | "capas" | "certs" | "plans_gauges";

function mapQualityTabHint(raw: string | null): QualitySubtab | null {
  if (!raw) return null;
  const normalized = raw.trim().toLowerCase();
  if (normalized === "ncr" || normalized === "ncrs") return "ncrs";
  if (normalized === "capa" || normalized === "capas") return "capas";
  if (normalized === "cert" || normalized === "certs" || normalized === "coc" || normalized === "fai") {
    return "certs";
  }
  if (
    normalized === "plans_gauges" ||
    normalized === "plans-gauges" ||
    normalized === "plans" ||
    normalized === "gauges"
  ) {
    return "plans_gauges";
  }
  return null;
}

const QUALITY_ESCALATION_DEPARTMENTS = ["quality", "engineering"];

function readRecordPlant(rec: { plant?: unknown; plant_id?: unknown } | null | undefined): string {
  if (!rec) return "";
  const raw = rec.plant ?? rec.plant_id;
  return typeof raw === "string" ? raw.trim() : "";
}

interface Capa8dDraft {
  d1_team: string;
  d2_problem_statement: string;
  d3_containment: string;
  d4_root_cause_method: string;
  d5_chosen_corrective_action: string;
  d6_implementation_notes: string;
  d7_preventive_measures: string;
  d8_team_recognition: string;
  linked_eco_id: string;
}

const EMPTY_8D_DRAFT: Capa8dDraft = {
  d1_team: "",
  d2_problem_statement: "",
  d3_containment: "",
  d4_root_cause_method: "",
  d5_chosen_corrective_action: "",
  d6_implementation_notes: "",
  d7_preventive_measures: "",
  d8_team_recognition: "",
  linked_eco_id: "",
};

function readCapa8d(capa: QualityCapaDto): Capa8dDraft {
  const raw =
    capa.disciplines_8d && typeof capa.disciplines_8d === "object"
      ? (capa.disciplines_8d as Record<string, unknown>)
      : {};
  const str = (k: string, fallback = "") =>
    typeof raw[k] === "string" && (raw[k] as string).trim().length > 0
      ? (raw[k] as string)
      : fallback;
  const actions = capa.corrective_actions ?? [];
  const correctiveFallback =
    (typeof capa.corrective_action === "string" && capa.corrective_action.trim()) ||
    actions
      .filter((a) => (a.action_type ?? "corrective").toLowerCase() !== "preventive")
      .map((a) => a.description?.trim() ?? "")
      .filter(Boolean)
      .join("; ");
  const preventiveFromActions = actions
    .filter((a) => (a.action_type ?? "").toLowerCase() === "preventive")
    .map((a) => a.description?.trim() ?? "")
    .filter(Boolean);
  const preventiveText = (capa.preventive_actions ?? [])
    .map((s) => (typeof s === "string" ? s.trim() : ""))
    .filter(Boolean);
  const preventiveFallback = Array.from(
    new Set([...preventiveFromActions, ...preventiveText]),
  ).join("; ");
  const verificationFallback = capa.verification
    ? [capa.verification.method, capa.verification.notes]
        .map((v) => (typeof v === "string" ? v.trim() : ""))
        .filter(Boolean)
        .join(" — ")
    : "";
  return {
    d1_team: str("d1_team"),
    d2_problem_statement: str("d2_problem_statement"),
    d3_containment: str("d3_containment", capa.containment_action ?? ""),
    d4_root_cause_method: str("d4_root_cause_method", capa.root_cause ?? ""),
    d5_chosen_corrective_action: str("d5_chosen_corrective_action", correctiveFallback),
    d6_implementation_notes: str("d6_implementation_notes", verificationFallback),
    d7_preventive_measures: str("d7_preventive_measures", preventiveFallback),
    d8_team_recognition: str("d8_team_recognition"),
    linked_eco_id: typeof capa.linked_eco_id === "string" ? capa.linked_eco_id : "",
  };
}

function countCompleted8d(capa: QualityCapaDto): number {
  const draft = readCapa8d(capa);
  const disciplines = [
    draft.d1_team,
    draft.d2_problem_statement,
    draft.d3_containment,
    draft.d4_root_cause_method,
    draft.d5_chosen_corrective_action,
    draft.d6_implementation_notes,
    draft.d7_preventive_measures,
    draft.d8_team_recognition,
  ];
  return disciplines.filter((val) => val.trim().length > 0).length;
}

function formatAffectedQty(raw: unknown): string {
  if (raw === undefined || raw === null) return "—";
  if (typeof raw === "object") {
    const obj = raw as Record<string, unknown>;
    const val = obj.value ?? obj.qty ?? obj.amount;
    const unit = obj.unit ? ` ${String(obj.unit)}` : "";
    return val !== undefined && val !== null ? `${String(val)}${unit}` : "—";
  }
  return String(raw);
}

interface QualityCertRow {
  id: string;
  workOrderId: string;
  partId: string;
  revision: string;
  lotId: string;
  customer: string;
  qaInspectionCount: number;
  measurementCount: number;
  cocStatus: "PASS" | "COC_EVIDENCE_MISSING";
  faiStatus: string;
  mtrAttached: boolean;
  mtrFileIds: string[];
  mtrCount: number;
}

interface GaugeRow {
  id: string;
  name: string;
  serial: string;
  lastCalDate: string;
  nextCalDue: string;
  status: "Calibrated" | "Due Soon" | "Overdue";
}

function addDaysIso(iso: string, days: number): string {
  const d = /^\d{4}-\d{2}-\d{2}$/.test(iso) ? new Date(`${iso}T00:00:00Z`) : new Date();
  d.setUTCDate(d.getUTCDate() + days);
  return d.toISOString().slice(0, 10);
}

function normalizeGaugeStatus(rawStatus: string | undefined, calDue: string): GaugeRow["status"] {
  const today = todayIsoDate();
  if (calDue && calDue < today) return "Overdue";
  const lower = (rawStatus ?? "").toLowerCase();
  if (lower.includes("overdue") || lower.includes("expired") || lower.includes("out")) return "Overdue";
  if (lower.includes("due")) return "Due Soon";
  if (calDue && calDue <= addDaysIso(today, 30)) return "Due Soon";
  return "Calibrated";
}

function mapDemoCerts(rows: DemoQualityCert[]): QualityCertRow[] {
  return rows.map((r) => ({
    id: r.id,
    workOrderId: r.workOrderId,
    partId: r.partId,
    revision: "A",
    lotId: r.lotId,
    customer: r.customer,
    qaInspectionCount: r.qaInspectionCount,
    measurementCount: r.qaInspectionCount,
    cocStatus: r.cocStatus,
    faiStatus: r.faiStatus,
    mtrAttached: r.mtrAttached,
    mtrFileIds: [],
    mtrCount: r.mtrAttached ? 1 : 0,
  }));
}

function formatMrbDispositionLabel(kind?: string | null): string {
  if (!kind) return "Pending MRB";
  return formatStatusLabel(kind);
}

function mapDemoGauges(rows: DemoGauge[]): GaugeRow[] {
  return rows.map((g) => ({ ...g }));
}

function mapLiveGauges(rows: QualityGaugeDto[]): GaugeRow[] {
  return rows.map((g) => ({
    id: g.gauge_id,
    name: g.name,
    serial: g.serial_no,
    lastCalDate: g.calibrated_on,
    nextCalDue: g.calibration_due,
    status: normalizeGaugeStatus(g.status, g.calibration_due),
  }));
}

const UUID_LIKE_PATTERN =
  /^(?:usr[-_])?[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;

function formatQualityActor(
  displayName?: string | null,
  rawId?: string | null,
  memberLookup?: Map<string, string>,
): string {
  const cleanName = typeof displayName === "string" ? displayName.trim() : "";
  if (cleanName && !UUID_LIKE_PATTERN.test(cleanName)) {
    return cleanName;
  }
  const candidate = (typeof rawId === "string" ? rawId.trim() : "") || cleanName;
  if (!candidate) return "—";
  const resolved = memberLookup?.get(candidate.toLowerCase());
  if (resolved) return resolved;
  if (UUID_LIKE_PATTERN.test(candidate)) return "Team member";
  return candidate;
}

export function QualityCertsView() {
  const {
    activeRoles,
    activeTenant,
    activeTenantObj,
    authUser,
    isLiveServerConnected,
    liveAuthenticated,
    inspect,
    pushToast,
    reportApiError,
  } = useAppState();
  const [showSapCodes] = useShowSapCodes();
  const caps = useCapabilities();
  const openRecord = useOpenRecord();
  const canManageQuality = !isLiveServerConnected || caps.can_manage_quality;
  const canVerifyCloseCapa = useMemo(() => {
    if (!isLiveServerConnected) return true;
    if (caps.is_agent) return false;
    if (caps.is_admin) return true;
    const normalizedRoles = activeRoles
      .map((r) => r.trim().toLowerCase().replace(/[\s-]+/g, "_"))
      .filter(Boolean);
    if (normalizedRoles.length > 0) {
      return normalizedRoles.some(
        (r) => r === "qualityinspector" || r === "quality_inspector" || r === "admin",
      );
    }
    return caps.can_manage_quality && !caps.can_edit_engineering_master;
  }, [
    isLiveServerConnected,
    caps.is_agent,
    caps.is_admin,
    caps.can_manage_quality,
    caps.can_edit_engineering_master,
    activeRoles,
  ]);
  const queryClient = useQueryClient();
  const activeCompany = activeTenantObj?.companies?.[0] ?? "US01";

  // Connected workspaces open into active NCRs; offline preview shows sample CoC/FAI certs
  const [subtab, setSubtab] = useState<QualitySubtab>(() =>
    isLiveServerConnected ? "ncrs" : "certs",
  );
  const hasExplicitSubtabRef = useRef(false);
  const prevLiveRef = useRef(isLiveServerConnected);
  useEffect(() => {
    if (!prevLiveRef.current && isLiveServerConnected) {
      if (!hasExplicitSubtabRef.current) {
        setSubtab("ncrs");
      }
      setLastCocError(null);
    } else if (prevLiveRef.current && !isLiveServerConnected) {
      if (!hasExplicitSubtabRef.current) {
        setSubtab("certs");
      }
    }
    prevLiveRef.current = isLiveServerConnected;
  }, [isLiveServerConnected]);

  const [selectedId, setSelectedId] = useState<string>(() =>
    isLiveServerConnected ? "" : DEMO_QUALITY_CERTS[1].id,
  );
  const [selectedWoId, setSelectedWoId] = useState<string>("");
  const [uploadingMtr, setUploadingMtr] = useState(false);
  const [offlineMtrCount, setOfflineMtrCount] = useState(0);
  const [lastCocError, setLastCocError] = useState<string | null>(null);

  // Local map of spawned ECOs per NCR so UI displays badge immediately even before refetch
  const [ncrSpawnedEcos, setNcrSpawnedEcos] = useState<Record<string, string>>({});
  const [busyNcrId, setBusyNcrId] = useState<string | null>(null);
  const [busyCapaId, setBusyCapaId] = useState<string | null>(null);
  const [downloadingNcrPdfId, setDownloadingNcrPdfId] = useState<string | null>(null);
  const [downloadingCapaPdfId, setDownloadingCapaPdfId] = useState<string | null>(null);

  // NCR queue filter, sort, and detail drawer state
  const [ncrSearch, setNcrSearch] = useState("");
  const [ncrSeverityFilter, setNcrSeverityFilter] = useState<string>("all");
  const [ncrStatusFilter, setNcrStatusFilter] = useState<string>("all");
  const [ncrPartFilter, setNcrPartFilter] = useState<string>("all");
  const [ncrLotFilter, setNcrLotFilter] = useState<string>("all");
  const [ncrSortCol, setNcrSortCol] = useState<"ncr_id" | "qty" | "severity" | "created_at">("ncr_id");
  const [ncrSortDir, setNcrSortDir] = useState<"asc" | "desc">("desc");
  const [detailNcrId, setDetailNcrId] = useState<string | null>(null);
  const [focusedCapaId, setFocusedCapaId] = useState<string | null>(null);
  const [pendingFocusCapaId, setPendingFocusCapaId] = useState<string | null>(null);
  const capaCardRefs = useRef<Map<string, HTMLDivElement>>(new Map());

  useNavHintListener(() => {
    const tabHint = mapQualityTabHint(consumeNavHint("bomcad.quality.tab"));
    if (tabHint) {
      hasExplicitSubtabRef.current = true;
      setSubtab(tabHint);
    }
    const focusNcrId = consumeNavHint("bomcad.quality.focusNcrId")?.trim();
    if (focusNcrId) {
      hasExplicitSubtabRef.current = true;
      setSubtab("ncrs");
      setNcrSearch("");
      setNcrSeverityFilter("all");
      setNcrStatusFilter("all");
      setNcrPartFilter("all");
      setNcrLotFilter("all");
      setDetailNcrId(focusNcrId);
    }
    const focusCapaId = consumeNavHint("bomcad.quality.focusCapaId")?.trim();
    if (focusCapaId) {
      hasExplicitSubtabRef.current = true;
      setSubtab("capas");
      setFocusedCapaId(focusCapaId);
      setPendingFocusCapaId(focusCapaId);
    }
  });

  // Drawer 5: MRB Disposition (`POST /quality/ncrs/{id}/disposition`)
  const [mrbNcr, setMrbNcr] = useState<QualityNcrDto | null>(null);
  const [mrbDisposition, setMrbDisposition] = useState<MrbDispositionKind>("rework");
  const [mrbRationale, setMrbRationale] = useState("");
  const [mrbConcessionApprover, setMrbConcessionApprover] = useState(authUser?.display_name || "");
  const [mrbReworkRouting, setMrbReworkRouting] = useState("");
  const [mrbVendorRma, setMrbVendorRma] = useState("");
  const [submittingMrb, setSubmittingMrb] = useState(false);

  // Drawer 6: Create CAPA (`POST /quality/capas`)
  const [capaDrawerOpen, setCapaDrawerOpen] = useState(false);
  const [capaNcrId, setCapaNcrId] = useState("");
  const [capaPlant, setCapaPlant] = useState("");
  const [capaRootCause, setCapaRootCause] = useState("");
  const [capaContainment, setCapaContainment] = useState("");
  const [capaOwner, setCapaOwner] = useState(authUser?.display_name || "Quality Lead");
  const [capaDueDate, setCapaDueDate] = useState(() => addDaysIso(todayIsoDate(), 14));
  const [capaActions, setCapaActions] = useState<QualityCorrectiveActionDto[]>([
    {
      action_id: "CA-1",
      description: "Update machining fixture / drawing tolerance and retrain operator",
      owner: authUser?.display_name || "Manufacturing Lead",
      due_date: addDaysIso(todayIsoDate(), 10),
      action_type: "corrective",
    },
  ]);
  const [capaPreventiveActions, setCapaPreventiveActions] = useState<QualityCorrectiveActionDto[]>([
    {
      action_id: "PA-1",
      description: "",
      owner: authUser?.display_name || "Quality Lead",
      due_date: addDaysIso(todayIsoDate(), 21),
      action_type: "preventive",
    },
  ]);
  const [submittingCapa, setSubmittingCapa] = useState(false);

  // Drawer 7: Verify & Close CAPA (`POST /quality/capas/{id}/verify-close`) — verified effective starts unchecked.
  const [verifyCapaTarget, setVerifyCapaTarget] = useState<QualityCapaDto | null>(null);
  const [verifyMethod, setVerifyMethod] = useState("First-article dimensional audit on next production lot");
  const [verifyNotes, setVerifyNotes] = useState("");
  const [verifyEffective, setVerifyEffective] = useState(false);
  const [verifyCapaError, setVerifyCapaError] = useState<string | null>(null);
  const [submittingVerifyCapa, setSubmittingVerifyCapa] = useState(false);

  // Drawer 8: 8D CAPA Disciplines (`PATCH /quality/capas/{id}/8d`)
  const [capa8dTarget, setCapa8dTarget] = useState<QualityCapaDto | null>(null);
  const [capa8dDraft, setCapa8dDraft] = useState<Capa8dDraft>(EMPTY_8D_DRAFT);
  const [submittingCapa8d, setSubmittingCapa8d] = useState(false);

  // Modal: Target Part ID prompt when spawning ECO from a standalone CAPA
  const [spawnEcoCapaTarget, setSpawnEcoCapaTarget] = useState<QualityCapaDto | null>(null);
  const [spawnEcoPartId, setSpawnEcoPartId] = useState("");

  // Drawer 1: Register / Calibrate Gauge (`POST /quality/gauges` or `PUT /quality/gauges/{id}`)
  const [gaugeDrawerOpen, setGaugeDrawerOpen] = useState(false);
  const [editingGaugeId, setEditingGaugeId] = useState<string | null>(null);
  const [gaugeIdInput, setGaugeIdInput] = useState("GAUGE-MIC-01");
  const [gaugeName, setGaugeName] = useState("Mitutoyo 0-1 in Digital Micrometer");
  const [gaugeSerial, setGaugeSerial] = useState("MIT-293-88412");
  const [gaugeCalOn, setGaugeCalOn] = useState(todayIsoDate);
  const [gaugeCalDue, setGaugeCalDue] = useState(() => addDaysIso(todayIsoDate(), 365));
  const [submittingGauge, setSubmittingGauge] = useState(false);

  // Drawer 2: Create Inspection Plan (`POST /quality/plans`)
  const [planDrawerOpen, setPlanDrawerOpen] = useState(false);
  const [planIdInput, setPlanIdInput] = useState("PLAN-001");
  const [planPartId, setPlanPartId] = useState("");
  const [planRevision, setPlanRevision] = useState("A");
  const [planStage, setPlanStage] = useState("final");
  const [planImportDrawingFileId, setPlanImportDrawingFileId] = useState("");
  const [planChars, setPlanChars] = useState<QualityCharacteristicDto[]>([
    { id: "B1", label: "Main Bore Diameter", nominal_mm: "25.000", tol_plus_mm: "0.025", tol_minus_mm: "0.025" },
    { id: "B2", label: "Overall Length", nominal_mm: "100.000", tol_plus_mm: "0.050", tol_minus_mm: "0.050" },
  ]);
  const [submittingPlan, setSubmittingPlan] = useState(false);

  // Drawer 3: Record Physical Inspection Measurement (`POST /quality/inspections`)
  const [inspDrawerOpen, setInspDrawerOpen] = useState(false);
  const [inspWoId, setInspWoId] = useState("");
  const [inspPartId, setInspPartId] = useState("");
  const [inspPlant, setInspPlant] = useState("");
  const [inspPlanId, setInspPlanId] = useState("");
  const [inspSerialNo, setInspSerialNo] = useState("SN-0001");
  const [inspInspectorId, setInspInspectorId] = useState(authUser?.display_name || "QA-Inspector");
  const [inspDate, setInspDate] = useState(todayIsoDate);
  const [inspMeasurements, setInspMeasurements] = useState<
    Array<{ characteristic_id: string; label: string; nominal: string; tolPlus: string; tolMinus: string; gauge_id: string; measured_value: string; unit: string }>
  >([
    {
      characteristic_id: "B1",
      label: "Main Bore Diameter",
      nominal: "25.000",
      tolPlus: "0.025",
      tolMinus: "0.025",
      gauge_id: "",
      measured_value: "25.004",
      unit: "mm",
    },
  ]);
  const [submittingInsp, setSubmittingInsp] = useState(false);

  // Drawer 4: Open NCR (`POST /quality/ncrs` — with quarantine quantity, lot, serial, unit cost & defect codes)
  const [ncrDrawerOpen, setNcrDrawerOpen] = useState(false);
  const [ncrWoId, setNcrWoId] = useState("");
  const [ncrPartId, setNcrPartId] = useState("");
  const [ncrPlant, setNcrPlant] = useState("");
  const [ncrSeverity, setNcrSeverity] = useState<"minor" | "major" | "critical">("major");
  const [ncrAffectedQty, setNcrAffectedQty] = useState("1");
  const [ncrLotId, setNcrLotId] = useState("");
  const [ncrSerialNo, setNcrSerialNo] = useState("");
  const [ncrUnitCost, setNcrUnitCost] = useState("");
  const [ncrDefectCodes, setNcrDefectCodes] = useState("");
  const [ncrDescription, setNcrDescription] = useState("");
  const [submittingNcr, setSubmittingNcr] = useState(false);

  // Live Queries
  const gaugesQuery = useQuery({
    queryKey: ["quality-gauges", activeTenant],
    queryFn: () => bomcadApi.listQualityGauges(activeTenant, { company: activeCompany }),
    enabled: liveAuthenticated,
    retry: false,
  });

  const plansQuery = useQuery({
    queryKey: ["quality-plans", activeTenant],
    queryFn: () => bomcadApi.listQualityPlans(activeTenant, { company: activeCompany }),
    enabled: liveAuthenticated,
    retry: false,
  });

  const inspectionsQuery = useQuery({
    queryKey: ["quality-inspections", activeTenant],
    queryFn: () => bomcadApi.listQualityInspections(activeTenant, { company: activeCompany }),
    enabled: liveAuthenticated,
    retry: false,
  });

  const ncrsQuery = useQuery({
    queryKey: ["quality-ncrs", activeTenant],
    queryFn: () => bomcadApi.listQualityNcrs(activeTenant, { company: activeCompany }),
    enabled: liveAuthenticated,
    retry: false,
  });

  const capasQuery = useQuery({
    queryKey: ["quality-capas", activeTenant],
    queryFn: () => bomcadApi.listQualityCapas(activeTenant, { company: activeCompany }),
    enabled: liveAuthenticated,
    retry: false,
  });

  const filesQuery = useQuery({
    queryKey: ["tenant-files", activeTenant],
    queryFn: () => bomcadApi.listTenantFiles(activeTenant, { company: activeCompany }),
    enabled: liveAuthenticated,
    retry: false,
  });

  const workOrdersQuery = useQuery({
    queryKey: ["master-work-orders", activeTenant],
    queryFn: () =>
      bomcadApi.listMaster<WorkOrderRecord>(activeTenant, "work-orders", {
        company: activeCompany,
      }),
    enabled: liveAuthenticated,
    retry: false,
  });

  const plantsQuery = useQuery({
    queryKey: ["master", activeTenant, "plants"],
    queryFn: () =>
      bomcadApi.listMaster<PlantRecord>(activeTenant, "plants", { include_archived: false }),
    enabled: liveAuthenticated,
    retry: false,
  });

  useQueryErrorToast("Quality gauges query", gaugesQuery.error, liveAuthenticated);
  useQueryErrorToast("Quality inspections query", inspectionsQuery.error, liveAuthenticated);

  const livePlans: QualityPlanDto[] = plansQuery.data?.plans ?? [];
  const liveInspections: QualityInspectionDto[] = inspectionsQuery.data?.inspections ?? [];
  const liveNcrs: QualityNcrDto[] = ncrsQuery.data?.ncrs ?? [];
  const liveCapas: QualityCapaDto[] = capasQuery.data?.capas ?? [];

  const tenantPlants = useMemo(() => {
    const byId = new Map<string, { id: string; name: string }>();
    for (const entry of plantsQuery.data?.items ?? []) {
      if (entry.archived) continue;
      const rec = entry.data as Partial<PlantRecord> & { id?: string };
      const id = String(rec?.plant_id ?? rec?.id ?? entry.id ?? "").trim();
      if (!id || byId.has(id)) continue;
      byId.set(id, { id, name: String(rec?.name ?? "").trim() });
    }
    return Array.from(byId.values()).sort((a, b) => a.id.localeCompare(b.id));
  }, [plantsQuery.data]);

  const primaryPlantId = tenantPlants[0]?.id ?? "";

  const plantNameById = useMemo(() => {
    const map = new Map<string, string>();
    for (const p of tenantPlants) {
      if (p.name && p.name !== p.id) map.set(p.id, p.name);
    }
    return map;
  }, [tenantPlants]);

  const formatPlantTitle = (code: string) => {
    const name = plantNameById.get(code);
    return name ? `${code} — ${name}` : code;
  };

  const ncrPartOptions = useMemo(() => {
    const set = new Set<string>();
    for (const n of liveNcrs) {
      if (n.part_id && n.part_id.trim()) set.add(n.part_id.trim());
    }
    return Array.from(set).sort();
  }, [liveNcrs]);

  const ncrLotOptions = useMemo(() => {
    const set = new Set<string>();
    for (const n of liveNcrs) {
      if (n.lot_id && n.lot_id.trim()) set.add(n.lot_id.trim());
    }
    return Array.from(set).sort();
  }, [liveNcrs]);

  const filteredSortedNcrs = useMemo(() => {
    const q = ncrSearch.trim().toLowerCase();
    const severityRank = (sev?: string) => {
      const s = (sev ?? "").toLowerCase();
      if (s === "critical") return 3;
      if (s === "major") return 2;
      if (s === "minor") return 1;
      return 0;
    };
    const numericQty = (raw: unknown): number => {
      if (raw === null || raw === undefined) return 0;
      if (typeof raw === "number") return Number.isFinite(raw) ? raw : 0;
      if (typeof raw === "object") {
        const obj = raw as Record<string, unknown>;
        return parseDecimal(String(obj.value ?? obj.qty ?? obj.amount ?? "0"));
      }
      return parseDecimal(String(raw));
    };

    const list = liveNcrs.filter((ncr) => {
      const ncrId = ncr.ncr_id || ncr.id || "";
      const isOpen =
        !ncr.disposition && String(ncr.status ?? "open").toLowerCase() !== "closed";
      if (ncrSeverityFilter !== "all" && (ncr.severity ?? "").toLowerCase() !== ncrSeverityFilter) {
        return false;
      }
      if (ncrStatusFilter === "open" && !isOpen) return false;
      if (ncrStatusFilter === "closed" && isOpen) return false;
      const activelyQuarantined =
        Boolean(ncr.quarantined_in_stock_ledger) && !Boolean(ncr.quarantine_released);
      if (ncrStatusFilter === "quarantined" && !activelyQuarantined) return false;
      if (ncrPartFilter !== "all" && (ncr.part_id ?? "").trim() !== ncrPartFilter) return false;
      if (ncrLotFilter !== "all" && (ncr.lot_id ?? "").trim() !== ncrLotFilter) return false;
      if (q) {
        const haystack = [
          ncrId,
          readRecordPlant(ncr),
          ncr.part_id,
          ncr.work_order_id,
          ncr.lot_id,
          ncr.serial_no,
          ncr.description,
          ncr.disposition?.disposition,
          ncr.disposition?.rationale,
          ...(Array.isArray(ncr.defect_codes) ? ncr.defect_codes : []),
        ]
          .filter(Boolean)
          .join(" ")
          .toLowerCase();
        if (!haystack.includes(q)) return false;
      }
      return true;
    });

    const dir = ncrSortDir === "asc" ? 1 : -1;
    return [...list].sort((a, b) => {
      if (ncrSortCol === "severity") {
        return (severityRank(a.severity) - severityRank(b.severity)) * dir;
      }
      if (ncrSortCol === "qty") {
        return (numericQty(a.affected_qty) - numericQty(b.affected_qty)) * dir;
      }
      if (ncrSortCol === "created_at") {
        const ta = String(a.opened_at ?? a.created_at ?? "");
        const tb = String(b.opened_at ?? b.created_at ?? "");
        return ta.localeCompare(tb) * dir;
      }
      const idA = a.ncr_id || a.id || "";
      const idB = b.ncr_id || b.id || "";
      return idA.localeCompare(idB, undefined, { numeric: true }) * dir;
    });
  }, [
    liveNcrs,
    ncrLotFilter,
    ncrPartFilter,
    ncrSearch,
    ncrSeverityFilter,
    ncrSortCol,
    ncrSortDir,
    ncrStatusFilter,
  ]);

  const toggleNcrSort = (col: "ncr_id" | "qty" | "severity" | "created_at") => {
    if (ncrSortCol === col) {
      setNcrSortDir((d) => (d === "asc" ? "desc" : "asc"));
    } else {
      setNcrSortCol(col);
      setNcrSortDir(col === "severity" || col === "qty" ? "desc" : "asc");
    }
  };

  const hasActiveNcrFilters =
    ncrSearch.trim().length > 0 ||
    ncrSeverityFilter !== "all" ||
    ncrStatusFilter !== "all" ||
    ncrPartFilter !== "all" ||
    ncrLotFilter !== "all";

  const detailNcr = useMemo(() => {
    if (!detailNcrId) return null;
    const target = detailNcrId.trim().toLowerCase();
    return (
      liveNcrs.find((n) => (n.ncr_id || n.id || "").trim().toLowerCase() === target) ?? null
    );
  }, [detailNcrId, liveNcrs]);

  useEffect(() => {
    if (!pendingFocusCapaId || liveCapas.length === 0) return;
    const target = pendingFocusCapaId.trim().toLowerCase();
    const matched = liveCapas.find(
      (c) => (c.capa_id || c.id || "").trim().toLowerCase() === target,
    );
    if (!matched) return;
    const matchedId = matched.capa_id || matched.id || pendingFocusCapaId;
    setFocusedCapaId(matchedId);
    setPendingFocusCapaId(null);
    const statusLower = String(matched.status ?? "open").toLowerCase();
    const isClosed = statusLower.includes("closed") || statusLower.includes("verified");
    if (!isClosed && canManageQuality) {
      setCapa8dTarget(matched);
      setCapa8dDraft(readCapa8d(matched));
    }
    const rowEl = capaCardRefs.current.get(matchedId);
    if (rowEl && typeof rowEl.scrollIntoView === "function") {
      rowEl.scrollIntoView({ block: "nearest" });
    }
  }, [canManageQuality, liveCapas, pendingFocusCapaId]);
  const needsMemberLookup = useMemo(() => {
    if (!liveAuthenticated) return false;
    const isUnresolvedUuid = (name?: string | null, rawId?: string | null) => {
      const cleanName = typeof name === "string" ? name.trim() : "";
      if (cleanName && !UUID_LIKE_PATTERN.test(cleanName)) return false;
      const candidate = (typeof rawId === "string" ? rawId.trim() : "") || cleanName;
      return Boolean(candidate && UUID_LIKE_PATTERN.test(candidate));
    };
    if (detailNcr && isUnresolvedUuid(detailNcr.opened_by_name, detailNcr.opened_by)) {
      return true;
    }
    return liveCapas.some(
      (capa) =>
        isUnresolvedUuid(capa.owner_name, capa.owner) ||
        isUnresolvedUuid(capa.opened_by_name, capa.opened_by) ||
        (capa.verification &&
          isUnresolvedUuid(capa.verification.verified_by_name, capa.verification.verified_by)) ||
        (capa.corrective_actions ?? []).some((act) => isUnresolvedUuid(act.owner_name, act.owner)),
    );
  }, [detailNcr, liveAuthenticated, liveCapas]);
  const membersQuery = useQuery({
    queryKey: ["tenant-members-quality", activeTenant],
    queryFn: async () => {
      try {
        return await bomcadApi.listTenantMembers(activeTenant);
      } catch {
        return { tenant: activeTenant, members: [] };
      }
    },
    enabled: needsMemberLookup,
    staleTime: 60_000,
    retry: false,
  });
  const memberDisplayById = useMemo(() => {
    const map = new Map<string, string>();
    for (const m of membersQuery.data?.members ?? []) {
      const label = (m.display_name || m.email || "").trim();
      if (!label) continue;
      if (m.user_id) map.set(m.user_id.trim().toLowerCase(), label);
      if (m.email) map.set(m.email.trim().toLowerCase(), label);
    }
    return map;
  }, [membersQuery.data]);
  const liveTenantFiles: TenantFileMeta[] = filesQuery.data?.files ?? [];
  const pdfDrawingFiles = useMemo<TenantFileMeta[]>(
    () =>
      liveTenantFiles.filter((f) => {
        const isPdf =
          f.filename.toLowerCase().endsWith(".pdf") ||
          (f.mime_type || "").toLowerCase().includes("pdf");
        if (!isPdf) return false;
        const kind = (f.linked_entity_kind ?? "").toLowerCase();
        return kind !== "work_order";
      }),
    [liveTenantFiles],
  );
  const selectedDrawingBalloonsQuery = useQuery({
    queryKey: ["drawing-balloons", activeTenant, planImportDrawingFileId],
    queryFn: () =>
      bomcadApi.listDrawingBalloons(activeTenant, planImportDrawingFileId, activeCompany),
    enabled: planDrawerOpen && liveAuthenticated && Boolean(planImportDrawingFileId),
    retry: false,
  });
  const liveWorkOrders: WorkOrderRecord[] = useMemo(
    () => (workOrdersQuery.data?.items ?? []).map((item) => item.data),
    [workOrdersQuery.data],
  );

  const spawnEcoItemsQuery = useQuery({
    queryKey: ["master", activeTenant, "items"],
    queryFn: () => bomcadApi.listMaster<ItemRecord>(activeTenant, "items", { include_archived: false }),
    enabled: liveAuthenticated && Boolean(spawnEcoCapaTarget),
    retry: false,
  });

  const spawnEcoPartOptions = useMemo(() => {
    const set = new Set<string>();
    for (const entry of spawnEcoItemsQuery.data?.items ?? []) {
      if (!entry.archived && entry.data.id?.trim()) set.add(entry.data.id.trim());
    }
    for (const wo of liveWorkOrders) {
      if (wo.item_id?.trim()) set.add(wo.item_id.trim());
    }
    for (const plan of livePlans) {
      if (plan.part_id?.trim()) set.add(plan.part_id.trim());
    }
    for (const ncr of liveNcrs) {
      if (ncr.part_id?.trim()) set.add(ncr.part_id.trim());
    }
    return Array.from(set).sort();
  }, [liveNcrs, livePlans, liveWorkOrders, spawnEcoItemsQuery.data]);

  // Persisted MTR / Cert PDFs indexed per Work Order ID from `/files`
  const mtrFilesByWo = useMemo(() => {
    const map = new Map<string, TenantFileMeta[]>();
    for (const f of liveTenantFiles) {
      const isPdf =
        f.filename.toLowerCase().endsWith(".pdf") ||
        (f.mime_type || "").toLowerCase().includes("pdf");
      if (!isPdf) continue;
      const entityId = (f.linked_entity_id ?? "").trim();
      if (!entityId) continue;
      if (f.linked_entity_kind && f.linked_entity_kind.toLowerCase() !== "work_order") continue;
      const list = map.get(entityId) ?? [];
      list.push(f);
      map.set(entityId, list);
    }
    return map;
  }, [liveTenantFiles]);

  // Keep selectedWoId synced to first live work order when available
  useEffect(() => {
    if (!isLiveServerConnected) return;
    if (selectedWoId && liveWorkOrders.some((w) => w.id === selectedWoId)) return;
    if (liveWorkOrders.length > 0) {
      setSelectedWoId(liveWorkOrders[0].id);
    } else if (liveInspections.length > 0) {
      setSelectedWoId(liveInspections[0].work_order_id);
    }
  }, [isLiveServerConnected, liveInspections, liveWorkOrders, selectedWoId]);

  const gaugeRows = useMemo<GaugeRow[]>(() => {
    if (!isLiveServerConnected) return mapDemoGauges(DEMO_GAUGES);
    return mapLiveGauges(gaugesQuery.data?.gauges ?? []);
  }, [isLiveServerConnected, gaugesQuery.data]);

  const certRows = useMemo<QualityCertRow[]>(() => {
    if (!isLiveServerConnected) return mapDemoCerts(DEMO_QUALITY_CERTS);
    const byWo = new Map<string, QualityInspectionDto[]>();
    for (const ins of liveInspections) {
      const list = byWo.get(ins.work_order_id) ?? [];
      list.push(ins);
      byWo.set(ins.work_order_id, list);
    }

    const rows: QualityCertRow[] = liveWorkOrders.map((wo) => {
      const matching = byWo.get(wo.id) ?? [];
      const measurementCount = matching.reduce((acc, ins) => acc + (ins.measurements?.length ?? 0), 0);
      const anyFailed = matching.some(
        (ins) =>
          ins.passed === false || (ins.measurements ?? []).some((m) => m.passed === false),
      );
      const passed = measurementCount > 0 && !anyFailed;
      const woMtrs = mtrFilesByWo.get(wo.id) ?? [];
      return {
        id: `CERT-${wo.id}`,
        workOrderId: wo.id,
        partId: wo.item_id,
        revision: wo.revision || "A",
        lotId: wo.sales_order_id ?? wo.wbs_id ?? wo.id,
        customer: wo.sales_order_id ? `SO ${wo.sales_order_id}` : activeCompany,
        qaInspectionCount: matching.length,
        measurementCount,
        cocStatus: passed ? "PASS" : "COC_EVIDENCE_MISSING",
        faiStatus:
          measurementCount > 0
            ? anyFailed
              ? "Out of Tolerance"
              : `${measurementCount} Dim(s) Verified`
            : "Pending Measurements",
        mtrAttached: woMtrs.length > 0,
        mtrFileIds: woMtrs.map((f) => f.file_id),
        mtrCount: woMtrs.length,
      };
    });

    // Also include inspections logged against a work order ID not yet in master work-orders
    const seenWos = new Set(liveWorkOrders.map((w) => w.id));
    for (const [woId, matching] of byWo.entries()) {
      if (seenWos.has(woId)) continue;
      const first = matching[0];
      const measurementCount = matching.reduce((acc, ins) => acc + (ins.measurements?.length ?? 0), 0);
      const anyFailed = matching.some(
        (ins) =>
          ins.passed === false || (ins.measurements ?? []).some((m) => m.passed === false),
      );
      const woMtrs = mtrFilesByWo.get(woId) ?? [];
      rows.push({
        id: `CERT-${woId}`,
        workOrderId: woId,
        partId: first.part_id,
        revision: "A",
        lotId: first.serial_no ?? woId,
        customer: activeCompany,
        qaInspectionCount: matching.length,
        measurementCount,
        cocStatus: measurementCount > 0 && !anyFailed ? "PASS" : "COC_EVIDENCE_MISSING",
        faiStatus: measurementCount > 0 ? `${measurementCount} Dim(s) Verified` : "Pending Measurements",
        mtrAttached: woMtrs.length > 0,
        mtrFileIds: woMtrs.map((f) => f.file_id),
        mtrCount: woMtrs.length,
      });
    }

    return rows;
  }, [isLiveServerConnected, liveWorkOrders, liveInspections, activeCompany, mtrFilesByWo]);

  const blockedCertCount = useMemo(
    () => certRows.filter((c) => c.cocStatus !== "PASS").length,
    [certRows],
  );
  const overdueGaugeCount = useMemo(
    () => gaugeRows.filter((g) => g.status === "Overdue").length,
    [gaugeRows],
  );
  const dueSoonGaugeCount = useMemo(
    () => gaugeRows.filter((g) => g.status === "Due Soon").length,
    [gaugeRows],
  );

  const activeSelectedWoId = selectedWoId || certRows[0]?.workOrderId || liveWorkOrders[0]?.id || "";
  const selectedWoMtrCount = isLiveServerConnected
    ? (mtrFilesByWo.get(activeSelectedWoId)?.length ?? 0)
    : offlineMtrCount;

  const handleAttachMtrPdf = async (file: File | null, targetWoOverride?: string) => {
    if (!file) return;
    const sizeLabel = file.size < 1024 ? `${file.size} B` : `${(file.size / 1024).toFixed(1)} KB`;
    if (!isLiveServerConnected) {
      setOfflineMtrCount((c) => c + 1);
      pushToast({
        tone: "ok",
        title: `Attached MTR PDF (Preview): ${file.name}`,
        detail: `${sizeLabel} — ready for merged cert packets.`,
      });
      return;
    }
    if (!liveAuthenticated) {
      pushToast({
        tone: "info",
        title: "Sign in required",
        detail: "Sign in to upload MTR PDFs into the workspace vault.",
      });
      return;
    }
    const targetWo = (targetWoOverride || activeSelectedWoId).trim();
    if (!targetWo) {
      pushToast({
        tone: "warn",
        title: "Select a Work Order first",
        detail: "Click a Work Order row before uploading an MTR PDF so it links directly to that Cert Packet.",
      });
      return;
    }
    setUploadingMtr(true);
    try {
      const b64 = await fileToBase64(file);
      const uploaded = await bomcadApi.uploadFile(activeTenant, {
        company: activeCompany,
        filename: file.name,
        mime_type: file.type || "application/pdf",
        content_base64: b64,
        linked_entity_kind: "work_order",
        linked_entity_id: targetWo,
        pdm_state: "released",
        doc_kind: "mtr",
      });
      await queryClient.invalidateQueries({ queryKey: ["tenant-files", activeTenant] });
      pushToast({
        tone: "ok",
        title: `Uploaded MTR PDF to ${targetWo}`,
        detail: `${uploaded.filename} (${sizeLabel}) saved to vault — will automatically merge into ${targetWo} Cert Packet.`,
      });
    } catch (err) {
      reportApiError(`Upload MTR PDF for ${targetWo}`, err);
    } finally {
      setUploadingMtr(false);
    }
  };

  const openInspectionDrawerForWo = (woId?: string, partId?: string) => {
    const targetWo = woId ?? liveWorkOrders[0]?.id ?? "WO-0001";
    const woRec = liveWorkOrders.find((w) => w.id === targetWo);
    const targetPart = partId ?? woRec?.item_id ?? livePlans[0]?.part_id ?? "";
    const matchingPlan = livePlans.find((p) => p.part_id === targetPart) ?? livePlans[0];
    const calibratedGauge = gaugeRows.find((g) => g.status !== "Overdue") ?? gaugeRows[0];

    setInspWoId(targetWo);
    setInspPartId(targetPart);
    setInspPlant(woRec?.plant_id?.trim() || primaryPlantId);
    setInspPlanId(matchingPlan?.plan_id ?? "");
    if (matchingPlan && matchingPlan.characteristics.length > 0) {
      setInspMeasurements(
        matchingPlan.characteristics.map((c) => ({
          characteristic_id: c.id,
          label: c.label,
          nominal: String(c.nominal_mm),
          tolPlus: String(c.tol_plus_mm),
          tolMinus: String(c.tol_minus_mm),
          gauge_id: calibratedGauge?.id ?? "",
          measured_value: String(c.nominal_mm),
          unit: "mm",
        })),
      );
    } else {
      setInspMeasurements([
        {
          characteristic_id: "B1",
          label: "Critical Dimension",
          nominal: "25.000",
          tolPlus: "0.025",
          tolMinus: "0.025",
          gauge_id: calibratedGauge?.id ?? "",
          measured_value: "25.000",
          unit: "mm",
        },
      ]);
    }
    setInspDrawerOpen(true);
  };

  const handleSaveGauge = async (e: React.FormEvent) => {
    e.preventDefault();
    const gid = gaugeIdInput.trim();
    if (!gid || !gaugeName.trim() || !gaugeSerial.trim()) {
      pushToast({ tone: "error", title: "Gauge ID, name, and serial number are required" });
      return;
    }
    const status = gaugeCalDue < todayIsoDate() ? "overdue" : "calibrated";
    if (!isLiveServerConnected) {
      pushToast({ tone: "info", title: `Preview gauge ${gid} staged` });
      setGaugeDrawerOpen(false);
      return;
    }
    setSubmittingGauge(true);
    try {
      if (editingGaugeId) {
        await bomcadApi.updateQualityGauge(activeTenant, editingGaugeId, {
          name: gaugeName.trim(),
          serial_no: gaugeSerial.trim(),
          calibrated_on: gaugeCalOn,
          calibration_due: gaugeCalDue,
          status,
        });
        pushToast({ tone: "ok", title: `Recalibrated gauge ${editingGaugeId} (due ${gaugeCalDue})` });
      } else {
        await bomcadApi.createQualityGauge(activeTenant, {
          gauge_id: gid,
          name: gaugeName.trim(),
          serial_no: gaugeSerial.trim(),
          calibrated_on: gaugeCalOn,
          calibration_due: gaugeCalDue,
          status,
        });
        pushToast({ tone: "ok", title: `Registered calibrated gauge ${gid}` });
      }
      await queryClient.invalidateQueries({ queryKey: ["quality-gauges", activeTenant] });
      setGaugeDrawerOpen(false);
      setEditingGaugeId(null);
    } catch (err) {
      reportApiError("Save inspection gauge", err);
    } finally {
      setSubmittingGauge(false);
    }
  };

  const handleCreatePlan = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!planIdInput.trim() || !planPartId.trim() || (planChars.length === 0 && !planImportDrawingFileId)) {
      pushToast({
        tone: "error",
        title: "Plan ID, Part ID, and at least one characteristic (or a ballooned drawing) are required",
      });
      return;
    }
    if (!isLiveServerConnected) {
      pushToast({ tone: "info", title: `Preview inspection plan ${planIdInput} staged` });
      setPlanDrawerOpen(false);
      return;
    }
    setSubmittingPlan(true);
    try {
      const res = await bomcadApi.createQualityPlan(activeTenant, {
        plan_id: planIdInput.trim(),
        part_id: planPartId.trim(),
        revision: planRevision.trim() || "A",
        stage: planStage,
        import_from_drawing_file_id: planImportDrawingFileId || undefined,
        characteristics: planChars
          .filter((c) => c.id.trim() && c.label.trim())
          .map((c) => ({
            id: c.id.trim(),
            label: c.label.trim(),
            nominal_mm: String(c.nominal_mm),
            tol_plus_mm: String(c.tol_plus_mm),
            tol_minus_mm: String(c.tol_minus_mm),
          })),
      });
      await queryClient.invalidateQueries({ queryKey: ["quality-plans", activeTenant] });
      const totalChars = res.plan?.characteristics?.length ?? planChars.length;
      pushToast({
        tone: "ok",
        title: `Created inspection plan ${planIdInput.trim()}`,
        detail: `${totalChars} ballooned characteristic(s) on ${planPartId.trim()} Rev ${planRevision}${
          planImportDrawingFileId ? " (imported from drawing balloons)" : ""
        }.`,
      });
      setPlanImportDrawingFileId("");
      setPlanDrawerOpen(false);
    } catch (err) {
      reportApiError("Create inspection plan", err);
    } finally {
      setSubmittingPlan(false);
    }
  };

  const handleRecordInspection = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!inspWoId.trim() || !inspPartId.trim() || inspMeasurements.length === 0) {
      pushToast({ tone: "error", title: "Work Order ID, Part ID, and at least one measurement are required" });
      return;
    }
    const missingGauge = inspMeasurements.some((m) => !m.gauge_id.trim());
    if (missingGauge) {
      pushToast({ tone: "error", title: "Select a calibrated gauge for every physical measurement" });
      return;
    }
    const usedExpiredGauge = inspMeasurements.find((m) => {
      const g = gaugeRows.find((gr) => gr.id === m.gauge_id);
      return g?.status === "Overdue";
    });
    if (usedExpiredGauge) {
      pushToast({
        tone: "error",
        title: `Gauge ${usedExpiredGauge.gauge_id} calibration is OVERDUE`,
        detail: "Recalibrate gauge or select an in-calibration instrument before logging measurements.",
      });
      return;
    }
    if (!isLiveServerConnected) {
      pushToast({ tone: "info", title: `Preview physical inspection logged for ${inspWoId}` });
      setInspDrawerOpen(false);
      return;
    }
    setSubmittingInsp(true);
    try {
      const resolvedInspPlant = inspPlant.trim() || primaryPlantId;
      const inspPayload: CreateQualityInspectionRequest & { company?: string; plant?: string } = {
        company: activeCompany,
        ...(resolvedInspPlant ? { plant: resolvedInspPlant } : {}),
        plan_id: inspPlanId.trim() || "PLAN-ADHOC",
        work_order_id: inspWoId.trim(),
        part_id: inspPartId.trim(),
        serial_no: inspSerialNo.trim() || undefined,
        inspector_id: inspInspectorId.trim() || "QA-Inspector",
        inspected_at: inspDate || todayIsoDate(),
        measurements: inspMeasurements.map((m) => ({
          characteristic_id: m.characteristic_id.trim(),
          gauge_id: m.gauge_id.trim(),
          measured_value: String(m.measured_value),
          unit: m.unit || "mm",
        })),
      };
      await bomcadApi.createQualityInspection(activeTenant, inspPayload);
      await Promise.all([
        queryClient.invalidateQueries({ queryKey: ["quality-inspections", activeTenant] }),
        queryClient.invalidateQueries({ queryKey: ["quality-plans", activeTenant] }),
        queryClient.invalidateQueries({ queryKey: ["master-work-orders", activeTenant] }),
        queryClient.invalidateQueries({ queryKey: ["overview", activeTenant] }),
      ]);
      setLastCocError(null);
      pushToast({
        tone: "ok",
        title: `Logged ${inspMeasurements.length} physical measurement(s) on ${inspWoId.trim()}`,
        detail: "Inspection recorded — signed CoC and Cert Packet PDFs are ready to download.",
      });
      setInspDrawerOpen(false);
    } catch (err) {
      reportApiError(`Record inspection for ${inspWoId}`, err);
    } finally {
      setSubmittingInsp(false);
    }
  };

  const handleCreateNcr = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!ncrPartId.trim() || !ncrDescription.trim()) {
      pushToast({ tone: "error", title: "Part ID and non-conformance description are required" });
      return;
    }
    const qtyNum = parseDecimal(ncrAffectedQty);
    if (qtyNum <= 0) {
      pushToast({ tone: "error", title: "Affected quantity must be greater than zero" });
      return;
    }
    if (!isLiveServerConnected) {
      pushToast({ tone: "info", title: `Preview NCR logged for ${ncrPartId}` });
      setNcrDrawerOpen(false);
      return;
    }
    const parsedDefectCodes = ncrDefectCodes
      .split(",")
      .map((s) => s.trim())
      .filter((s) => s.length > 0);
    const cleanedUnitCost = ncrUnitCost.trim().replace(/[$,\s]/g, "");
    const resolvedNcrPlant = ncrPlant.trim() || primaryPlantId;
    const payload: CreateQualityNcrRequest & {
      affected_qty?: string;
      lot_id?: string;
      serial_no?: string;
      unit_cost?: string;
      defect_codes?: string[];
    } = {
      company: activeCompany,
      ...(resolvedNcrPlant ? { plant: resolvedNcrPlant } : {}),
      work_order_id: ncrWoId.trim() || undefined,
      part_id: ncrPartId.trim(),
      severity: ncrSeverity,
      description: ncrDescription.trim(),
      affected_qty: String(qtyNum),
      ...(ncrLotId.trim() ? { lot_id: ncrLotId.trim() } : {}),
      ...(ncrSerialNo.trim() ? { serial_no: ncrSerialNo.trim() } : {}),
      ...(cleanedUnitCost && !Number.isNaN(Number(cleanedUnitCost))
        ? { unit_cost: cleanedUnitCost }
        : {}),
      ...(parsedDefectCodes.length > 0 ? { defect_codes: parsedDefectCodes } : {}),
    };
    setSubmittingNcr(true);
    try {
      const res = (await bomcadApi.createQualityNcr(activeTenant, payload)) as {
        ncr: QualityNcrDto;
        quarantine_warning?: string | null;
        quarantined_in_stock_ledger?: boolean;
        work_order_quality_hold_placed?: boolean;
      };
      await Promise.all([
        queryClient.invalidateQueries({ queryKey: ["quality-ncrs", activeTenant] }),
        queryClient.invalidateQueries({ queryKey: ["ledger-stock", activeTenant] }),
        queryClient.invalidateQueries({ queryKey: ["master-work-orders", activeTenant] }),
      ]);
      const ncrData = res.ncr as Record<string, unknown> | undefined;
      const quarantined = Boolean(
        res.quarantined_in_stock_ledger ?? ncrData?.quarantined_in_stock_ledger,
      );
      const woHeld = Boolean(
        res.work_order_quality_hold_placed ?? ncrData?.work_order_quality_hold_placed,
      );
      const quarantineWarning =
        (typeof res.quarantine_warning === "string" && res.quarantine_warning.trim()) ||
        (typeof ncrData?.quarantine_warning === "string" && ncrData.quarantine_warning.trim()) ||
        "";
      const detailParts = [
        `${formatEnumLabel(ncrSeverity)} non-conformance on ${ncrPartId.trim()} (qty ${qtyNum})`,
        quarantined
          ? showSapCodes
            ? "SAP 322 quarantine posted (GL 1340)"
            : "Affected stock quarantined"
          : "",
        woHeld ? `WO ${ncrWoId.trim()} placed on Quality hold` : "",
        quarantineWarning,
      ].filter(Boolean);
      pushToast({
        tone: quarantineWarning ? "warn" : "ok",
        title: `Logged NCR ${res.ncr?.ncr_id ?? ""}`,
        detail: detailParts.join(" · "),
      });
      setNcrDrawerOpen(false);
      setNcrPlant(primaryPlantId);
      setNcrDescription("");
      setNcrAffectedQty("1");
      setNcrLotId("");
      setNcrSerialNo("");
      setNcrUnitCost("");
      setNcrDefectCodes("");
    } catch (err) {
      reportApiError("Create NCR", err);
    } finally {
      setSubmittingNcr(false);
    }
  };

  const handleDownloadNcrReportPdf = async (ncr: QualityNcrDto) => {
    const ncrId = ncr.ncr_id || ncr.id || "";
    if (!ncrId) return;
    if (!isLiveServerConnected) {
      pushToast({ tone: "info", title: `Preview NCR Report PDF requested for ${ncrId}` });
      return;
    }
    setDownloadingNcrPdfId(ncrId);
    try {
      const res = await bomcadApi.downloadNcrReportPdf(activeTenant, ncrId);
      triggerBlobDownload(res.blob, res.filename || `ncr-${ncrId}.pdf`);
      pushToast({ tone: "ok", title: `Downloaded NCR Report PDF (${res.filename || ncrId})` });
    } catch (err) {
      reportApiError(`NCR Report PDF (${ncrId})`, err);
    } finally {
      setDownloadingNcrPdfId(null);
    }
  };

  const handleDownloadCapa8dPdf = async (capa: QualityCapaDto) => {
    const capaId = capa.capa_id || capa.id || "";
    if (!capaId) return;
    if (!isLiveServerConnected) {
      pushToast({ tone: "info", title: `Preview 8D CAPA PDF requested for ${capaId}` });
      return;
    }
    setDownloadingCapaPdfId(capaId);
    try {
      const res = await bomcadApi.downloadCapa8dPdf(activeTenant, capaId);
      triggerBlobDownload(res.blob, res.filename || `capa-8d-${capaId}.pdf`);
      pushToast({ tone: "ok", title: `Downloaded 8D CAPA PDF (${res.filename || capaId})` });
    } catch (err) {
      reportApiError(`8D CAPA PDF (${capaId})`, err);
    } finally {
      setDownloadingCapaPdfId(null);
    }
  };

  const openCapa8dDrawer = (capa: QualityCapaDto) => {
    setCapa8dTarget(capa);
    setCapa8dDraft(readCapa8d(capa));
  };

  const handleSaveCapa8d = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!capa8dTarget) return;
    const capaId = capa8dTarget.capa_id || capa8dTarget.id || "";
    const hasAnyField = [
      capa8dDraft.d1_team,
      capa8dDraft.d2_problem_statement,
      capa8dDraft.d3_containment,
      capa8dDraft.d4_root_cause_method,
      capa8dDraft.d5_chosen_corrective_action,
      capa8dDraft.d6_implementation_notes,
      capa8dDraft.d7_preventive_measures,
      capa8dDraft.d8_team_recognition,
    ].some((v) => v.trim().length > 0);
    if (!hasAnyField) {
      pushToast({ tone: "warn", title: "Enter at least one 8D discipline (D1–D8) before saving" });
      return;
    }
    setSubmittingCapa8d(true);
    try {
      await bomcadApi.patchQualityCapa8d(activeTenant, capaId, {
        company: activeCompany,
        ...(capa8dDraft.linked_eco_id.trim() ? { eco_id: capa8dDraft.linked_eco_id.trim() } : {}),
        ...(capa8dDraft.d1_team.trim() ? { d1_team: capa8dDraft.d1_team.trim() } : {}),
        ...(capa8dDraft.d2_problem_statement.trim()
          ? { d2_problem_statement: capa8dDraft.d2_problem_statement.trim() }
          : {}),
        ...(capa8dDraft.d3_containment.trim()
          ? { d3_containment: capa8dDraft.d3_containment.trim() }
          : {}),
        ...(capa8dDraft.d4_root_cause_method.trim()
          ? { d4_root_cause_method: capa8dDraft.d4_root_cause_method.trim() }
          : {}),
        ...(capa8dDraft.d5_chosen_corrective_action.trim()
          ? { d5_chosen_corrective_action: capa8dDraft.d5_chosen_corrective_action.trim() }
          : {}),
        ...(capa8dDraft.d6_implementation_notes.trim()
          ? { d6_implementation_notes: capa8dDraft.d6_implementation_notes.trim() }
          : {}),
        ...(capa8dDraft.d7_preventive_measures.trim()
          ? { d7_preventive_measures: capa8dDraft.d7_preventive_measures.trim() }
          : {}),
        ...(capa8dDraft.d8_team_recognition.trim()
          ? { d8_team_recognition: capa8dDraft.d8_team_recognition.trim() }
          : {}),
      });
      await queryClient.invalidateQueries({ queryKey: ["quality-capas", activeTenant] });
      setCapa8dTarget(null);
      pushToast({
        tone: "ok",
        title: `Saved 8D Disciplines on ${capaId}`,
        detail: capa8dDraft.linked_eco_id.trim()
          ? `Linked ECO ${capa8dDraft.linked_eco_id.trim()} recorded.`
          : "Ready for 8D PDF export and effectiveness verification.",
      });
    } catch (err) {
      reportApiError(`Save 8D disciplines on ${capaId}`, err);
    } finally {
      setSubmittingCapa8d(false);
    }
  };

  const openVerifyCloseDrawer = (capa: QualityCapaDto) => {
    if (!canVerifyCloseCapa) return;
    setVerifyCapaTarget(capa);
    setVerifyEffective(false);
    setVerifyNotes("");
    setVerifyCapaError(null);
  };

  const openMrbDrawer = (ncr: QualityNcrDto) => {
    setMrbNcr(ncr);
    setMrbDisposition(ncr.disposition?.disposition || "rework");
    setMrbRationale(ncr.disposition?.rationale || "");
    setMrbConcessionApprover(ncr.disposition?.concession_approver || authUser?.display_name || "");
    setMrbReworkRouting(ncr.disposition?.rework_routing_id || "");
    setMrbVendorRma(ncr.disposition?.vendor_rma_ref || "");
  };

  const handleSubmitMrbDisposition = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!mrbNcr) return;
    const ncrId = mrbNcr.ncr_id || mrbNcr.id || "";
    if (!mrbRationale.trim()) {
      pushToast({ tone: "warn", title: "Enter an MRB rationale for this disposition" });
      return;
    }
    setSubmittingMrb(true);
    try {
      const res = await bomcadApi.dispositionNcr(activeTenant, ncrId, {
        company: activeCompany,
        disposition: mrbDisposition,
        rationale: mrbRationale.trim(),
        concession_approver:
          mrbDisposition === "use_as_is" && mrbConcessionApprover.trim()
            ? mrbConcessionApprover.trim()
            : undefined,
        rework_routing_id:
          mrbDisposition === "rework" && mrbReworkRouting.trim()
            ? mrbReworkRouting.trim()
            : undefined,
        vendor_rma_ref:
          mrbDisposition === "return_to_vendor" && mrbVendorRma.trim()
            ? mrbVendorRma.trim()
            : undefined,
      });
      await Promise.all([
        queryClient.invalidateQueries({ queryKey: ["quality-ncrs", activeTenant] }),
        queryClient.invalidateQueries({ queryKey: ["overview", activeTenant] }),
      ]);
      setMrbNcr(null);
      const dispLower = String(mrbDisposition).trim().toLowerCase();
      const dispDetail =
        dispLower === "scrap"
          ? res.journal_entry
            ? "Scrap — scrap GL entry posted"
            : "Scrap"
          : dispLower === "rework"
            ? "Rework"
            : dispLower === "use_as_is"
              ? "Use As Is"
              : dispLower === "return_to_vendor"
                ? "Return to Vendor"
                : formatMrbDispositionLabel(mrbDisposition);
      pushToast({
        tone: "ok",
        title: `MRB Disposition Recorded (${ncrId})`,
        detail: `${dispDetail}.`,
      });
    } catch (err) {
      reportApiError(`MRB disposition for ${ncrId}`, err);
    } finally {
      setSubmittingMrb(false);
    }
  };

  const handleSpawnEcoFromNcr = async (ncr: QualityNcrDto) => {
    const ncrId = ncr.ncr_id || ncr.id || "";
    setBusyNcrId(ncrId);
    try {
      const res = await bomcadApi.spawnEcoFromNcr(activeTenant, ncrId, {
        company: activeCompany,
        part_id: ncr.part_id,
        title: `NCR ${ncrId} Corrective Engineering Change (${ncr.part_id})`,
      });
      setNcrSpawnedEcos((prev) => ({ ...prev, [ncrId]: res.linked_eco_id }));
      await Promise.all([
        queryClient.invalidateQueries({ queryKey: ["quality-ncrs", activeTenant] }),
        queryClient.invalidateQueries({ queryKey: ["ecm-ecos", activeTenant] }),
      ]);
      pushToast({
        tone: "ok",
        title: `Spawned Engineering ECO ${res.linked_eco_id}`,
        detail: `Linked directly to NCR ${ncrId} in the Quality / CAPA lane.`,
      });
    } catch (err) {
      reportApiError(`Spawn ECO from ${ncrId}`, err);
    } finally {
      setBusyNcrId(null);
    }
  };

  const handleCreateCapa = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!capaRootCause.trim()) {
      pushToast({ tone: "warn", title: "Root cause analysis is required to open a CAPA" });
      return;
    }
    setSubmittingCapa(true);
    try {
      const validCorrective = capaActions
        .filter((a) => a.description.trim().length > 0)
        .map((a) => ({ ...a, action_type: "corrective" as const }));
      const validPreventive = capaPreventiveActions
        .filter((a) => a.description.trim().length > 0)
        .map((a) => ({ ...a, action_type: "preventive" as const }));
      const resolvedCapaPlant = capaPlant.trim() || primaryPlantId;
      const res = await bomcadApi.createQualityCapa(activeTenant, {
        company: activeCompany,
        ...(resolvedCapaPlant ? { plant: resolvedCapaPlant } : {}),
        ncr_id: capaNcrId || undefined,
        ncr_ids: capaNcrId ? [capaNcrId] : undefined,
        root_cause: capaRootCause.trim(),
        containment_action: capaContainment.trim() || undefined,
        corrective_action: validCorrective[0]?.description || validPreventive[0]?.description || capaRootCause.trim(),
        corrective_actions: validCorrective,
        preventive_actions: validPreventive,
        owner: capaOwner.trim() || undefined,
        due_date: capaDueDate || undefined,
      });
      await Promise.all([
        queryClient.invalidateQueries({ queryKey: ["quality-capas", activeTenant] }),
        queryClient.invalidateQueries({ queryKey: ["quality-ncrs", activeTenant] }),
      ]);
      setCapaDrawerOpen(false);
      setCapaPlant(primaryPlantId);
      setCapaRootCause("");
      setCapaContainment("");
      setCapaNcrId("");
      setCapaPreventiveActions([
        {
          action_id: "PA-1",
          description: "",
          owner: capaOwner || "Quality Lead",
          due_date: addDaysIso(todayIsoDate(), 21),
          action_type: "preventive",
        },
      ]);
      pushToast({
        tone: "ok",
        title: `Opened CAPA ${res.capa.capa_id}`,
        detail: `Assigned to ${capaOwner || "Quality"} · ${validCorrective.length} corrective, ${validPreventive.length} preventive action(s).`,
      });
    } catch (err) {
      reportApiError("Create CAPA", err);
    } finally {
      setSubmittingCapa(false);
    }
  };

  const handleCompleteCapaAction = async (capaId: string, actionId: string) => {
    setBusyCapaId(capaId);
    try {
      await bomcadApi.completeCapaAction(activeTenant, capaId, actionId, {
        company: activeCompany,
        completed_at: todayIsoDate(),
      });
      await queryClient.invalidateQueries({ queryKey: ["quality-capas", activeTenant] });
      pushToast({ tone: "ok", title: `Completed action ${actionId} on ${capaId}` });
    } catch (err) {
      reportApiError(`Complete action ${actionId}`, err);
    } finally {
      setBusyCapaId(null);
    }
  };

  const handleVerifyCloseCapa = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!verifyCapaTarget) return;
    const capaId = verifyCapaTarget.capa_id || verifyCapaTarget.id || "";
    setVerifyCapaError(null);
    setSubmittingVerifyCapa(true);
    try {
      const res = await bomcadApi.verifyCloseCapa(activeTenant, capaId, {
        company: activeCompany,
        verified_by: authUser?.display_name || "Quality Manager",
        verified_at: todayIsoDate(),
        method: verifyMethod.trim() || "Dimensional audit verification",
        effective: verifyEffective,
        notes: verifyNotes.trim() || undefined,
      });
      await Promise.all([
        queryClient.invalidateQueries({ queryKey: ["quality-capas", activeTenant] }),
        queryClient.invalidateQueries({ queryKey: ["quality-ncrs", activeTenant] }),
      ]);
      setVerifyCapaTarget(null);
      setVerifyNotes("");
      setVerifyEffective(false);
      setVerifyCapaError(null);
      pushToast({
        tone: "ok",
        title: `Verified & Closed ${capaId}`,
        detail:
          res.closed_ncrs.length > 0
            ? `Auto-closed linked NCR(s): ${res.closed_ncrs.join(", ")}.`
            : "Effectiveness verified.",
      });
    } catch (err) {
      if (
        err instanceof BomcadApiError &&
        (err.code === "CAPA_LINKED_ECO_NOT_IMPLEMENTED" || err.status === 409)
      ) {
        const msg =
          err.message ||
          `Cannot close ${capaId}: linked Engineering ECO must be Implemented before CAPA closure.`;
        setVerifyCapaError(msg);
        pushToast({
          tone: "error",
          title: "Linked ECO Not Implemented",
          detail: msg,
        });
      } else {
        reportApiError(`Verify & close ${capaId}`, err);
      }
    } finally {
      setSubmittingVerifyCapa(false);
    }
  };

  const resolveCapaPartId = (capa: QualityCapaDto): string => {
    const directPart = typeof capa.part_id === "string" ? capa.part_id.trim() : "";
    if (directPart) return directPart;
    const linkedIds = [
      ...(Array.isArray(capa.ncr_ids) ? capa.ncr_ids : []),
      ...(typeof capa.ncr_id === "string" ? [capa.ncr_id] : []),
    ]
      .map((id) => id.trim())
      .filter(Boolean);
    for (const nid of linkedIds) {
      const matched = liveNcrs.find(
        (n) => (n.ncr_id || n.id || "").trim().toLowerCase() === nid.toLowerCase(),
      );
      const part = (matched?.part_id ?? "").trim();
      if (part) return part;
    }
    return "";
  };

  const submitSpawnEcoFromCapa = async (capa: QualityCapaDto, explicitPartId?: string) => {
    const capaId = capa.capa_id || capa.id || "";
    const trimmedPart = (explicitPartId ?? "").trim();
    setBusyCapaId(capaId);
    try {
      const res = await bomcadApi.spawnEcoFromCapa(activeTenant, capaId, {
        company: activeCompany,
        title: `CAPA ${capaId} Engineering Corrective Action`,
        ...(trimmedPart ? { part_id: trimmedPart } : {}),
      });
      setSpawnEcoCapaTarget(null);
      setSpawnEcoPartId("");
      await Promise.all([
        queryClient.invalidateQueries({ queryKey: ["quality-capas", activeTenant] }),
        queryClient.invalidateQueries({ queryKey: ["ecm-ecos", activeTenant] }),
      ]);
      pushToast({
        tone: "ok",
        title: `Spawned Engineering ECO ${res.linked_eco_id}`,
        detail: `Linked directly to ${capaId}. Click the ECO badge to review in Engineering.`,
      });
    } catch (err) {
      reportApiError(`Spawn ECO from ${capaId}`, err);
    } finally {
      setBusyCapaId(null);
    }
  };

  const handleSpawnEcoFromCapa = (capa: QualityCapaDto) => {
    const resolvedPart = resolveCapaPartId(capa);
    if (!resolvedPart) {
      setSpawnEcoCapaTarget(capa);
      setSpawnEcoPartId("");
      return;
    }
    const directPart = typeof capa.part_id === "string" ? capa.part_id.trim() : "";
    void submitSpawnEcoFromCapa(capa, directPart || undefined);
  };

  const handleSubmitSpawnEcoPartModal = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!spawnEcoCapaTarget) return;
    const trimmedPart = spawnEcoPartId.trim();
    if (!trimmedPart) {
      pushToast({ tone: "warn", title: "Enter a target Part ID" });
      return;
    }
    await submitSpawnEcoFromCapa(spawnEcoCapaTarget, trimmedPart);
  };

  // Hydrated live PDF downloads (`GET /ops/work-orders/{id}/{fai,coc,cert-packet}.pdf`)
  const handleDownloadFai = async (cert: QualityCertRow) => {
    if (!isLiveServerConnected) {
      pushToast({
        tone: "info",
        title: `AS9102 FAI PDF requested for ${cert.workOrderId}`,
        detail: "Connect to your workspace to download PDF certificates.",
      });
      return;
    }
    try {
      const res = await bomcadApi.downloadWorkOrderFaiPdf(activeTenant, cert.workOrderId, {
        company: activeCompany,
      });
      triggerBlobDownload(res.blob, res.filename);
      pushToast({ tone: "ok", title: `Downloaded AS9102 FAI (${res.filename})` });
    } catch (err) {
      reportApiError(`AS9102 FAI for ${cert.workOrderId}`, err);
    }
  };

  const handleDownloadCoc = async (cert: QualityCertRow) => {
    if (!isLiveServerConnected) {
      if (cert.cocStatus === "COC_EVIDENCE_MISSING" || cert.measurementCount === 0) {
        const msg = `Cannot generate CoC for ${cert.workOrderId} until at least one physical QA inspection is recorded.`;
        setLastCocError(msg);
        pushToast({ tone: "error", title: "Inspection Required", detail: msg });
        return;
      }
      pushToast({
        tone: "info",
        title: `Certificate of Conformance ready for ${cert.workOrderId}`,
        detail: "Connect to your workspace to download the signed PDF.",
      });
      return;
    }
    try {
      const res = await bomcadApi.downloadWorkOrderCocPdf(activeTenant, cert.workOrderId, {
        company: activeCompany,
      });
      setLastCocError(null);
      triggerBlobDownload(res.blob, res.filename);
      pushToast({ tone: "ok", title: `Downloaded signed CoC PDF (${res.filename})` });
    } catch (err) {
      if (err instanceof BomcadApiError && (err.code === "COC_EVIDENCE_MISSING" || err.status === 422)) {
        const msg = `Inspection required: ${err.message}`;
        setLastCocError(msg);
        pushToast({ tone: "error", title: "Inspection Required", detail: err.message });
      } else {
        reportApiError(`CoC PDF for ${cert.workOrderId}`, err);
      }
    }
  };

  const handleDownloadCertPacket = async (cert: QualityCertRow) => {
    if (!isLiveServerConnected) {
      if (cert.cocStatus === "COC_EVIDENCE_MISSING" || cert.measurementCount === 0) {
        const msg = `Cannot generate a Cert Packet for ${cert.workOrderId} until at least one physical QA inspection is recorded.`;
        setLastCocError(msg);
        pushToast({ tone: "error", title: "Inspection Required", detail: msg });
        return;
      }
      pushToast({
        tone: "info",
        title: `Merged Cert Packet prepared for ${cert.workOrderId}`,
        detail: `${offlineMtrCount} MTR PDF(s) included.`,
      });
      return;
    }

    try {
      const res = await bomcadApi.downloadWorkOrderCertPacketPdf(activeTenant, cert.workOrderId, {
        company: activeCompany,
      });
      setLastCocError(null);
      triggerBlobDownload(res.blob, res.filename);
      pushToast({
        tone: "ok",
        title: `Downloaded Merged Cert Packet (${res.filename})`,
        detail:
          cert.mtrCount > 0
            ? `Includes the signed CoC, the AS9102 FAI, and ${countOf(cert.mtrCount, "mill test report")}.`
            : "Includes signed CoC and AS9102 FAI.",
      });
    } catch (err) {
      if (err instanceof BomcadApiError && err.code === "PDM_UNRELEASED_FILE") {
        setLastCocError(err.message);
        pushToast({
          tone: "error",
          title: "Unreleased Drawing Blocks Cert Packet",
          detail: "Release all controlled drawings in Parts & 3D → PDM Vault before issuing an external Cert Packet.",
        });
      } else if (err instanceof BomcadApiError && (err.code === "COC_EVIDENCE_MISSING" || err.status === 422)) {
        const msg = `Inspection required: ${err.message}`;
        setLastCocError(msg);
        pushToast({ tone: "error", title: "Inspection Required", detail: err.message });
      } else {
        reportApiError(`Cert Packet for ${cert.workOrderId}`, err);
      }
    }
  };

  const certColumns = useMemo<ColumnDef<QualityCertRow, unknown>[]>(
    () => [
      {
        accessorKey: "workOrderId",
        header: "WO",
        cell: ({ row }) => (
          <span className="mono" style={{ fontWeight: 700, whiteSpace: "nowrap", fontSize: "var(--text-xs)" }}>
            {row.original.workOrderId}
          </span>
        ),
      },
      {
        accessorKey: "partId",
        header: "Part",
        cell: ({ row }) => (
          <span
            className="mono"
            style={{
              display: "inline-block",
              maxWidth: 112,
              overflow: "hidden",
              textOverflow: "ellipsis",
              whiteSpace: "nowrap",
              verticalAlign: "bottom",
              fontSize: "var(--text-xs)",
            }}
            title={row.original.partId}
          >
            {row.original.partId}
          </span>
        ),
      },
      {
        accessorKey: "lotId",
        header: "Lot",
        cell: ({ row }) => (
          <span
            className="mono"
            style={{
              display: "inline-block",
              maxWidth: 70,
              overflow: "hidden",
              textOverflow: "ellipsis",
              whiteSpace: "nowrap",
              verticalAlign: "bottom",
              fontSize: "var(--text-xs)",
            }}
            title={row.original.lotId}
          >
            {row.original.lotId}
          </span>
        ),
      },
      {
        accessorKey: "measurementCount",
        header: "QA",
        meta: { align: "right" },
        cell: ({ row }) => (
          <span
            className="mono num"
            style={{
              fontWeight: 700,
              fontSize: "var(--text-xs)",
              color: row.original.measurementCount === 0 ? "var(--status-red)" : "var(--status-green)",
            }}
          >
            {row.original.measurementCount}
          </span>
        ),
      },
      {
        accessorKey: "cocStatus",
        header: "CoC",
        cell: ({ row }) =>
          row.original.cocStatus === "PASS" ? (
            <span
              className="badge badge-green"
              style={{ fontSize: 11, padding: "2px 6px", whiteSpace: "nowrap" }}
              data-testid="coc-pass-verified-badge"
            >
              <ShieldCheck size={10} />
              <span>Verified</span>
            </span>
          ) : (
            <span
              className="badge badge-red"
              style={{ fontSize: 11, padding: "2px 6px", whiteSpace: "nowrap" }}
              data-testid="coc-evidence-missing-badge"
              data-status="COC_EVIDENCE_MISSING"
              title="Physical QA measurements required before issuing a Certificate of Conformance"
            >
              <ShieldAlert size={10} />
              <span>Inspection Required</span>
            </span>
          ),
      },
      {
        accessorKey: "faiStatus",
        header: "FAI",
        cell: ({ row }) => {
          const shortFai =
            row.original.faiStatus === "Pending Measurements"
              ? "Pending"
              : row.original.faiStatus.replace(" Dim(s) Verified", " Verified");
          return (
            <span
              style={{
                display: "inline-block",
                maxWidth: 82,
                overflow: "hidden",
                textOverflow: "ellipsis",
                whiteSpace: "nowrap",
                verticalAlign: "bottom",
                fontSize: "var(--text-xs)",
              }}
              title={row.original.faiStatus}
            >
              {shortFai}
            </span>
          );
        },
      },
      {
        id: "mtrs",
        header: "MTR",
        cell: ({ row }) => (
          <div style={{ display: "inline-flex", alignItems: "center", gap: 3, whiteSpace: "nowrap" }} onClick={(e) => e.stopPropagation()}>
            <span
              className={`badge ${row.original.mtrCount > 0 ? "badge-green" : "badge-neutral"} mono`}
              style={{ fontSize: 11, padding: "2px 5px" }}
              data-testid={`wo-mtr-count-${row.original.workOrderId}`}
            >
              {row.original.mtrCount} PDF
            </span>
            {isLiveServerConnected && canManageQuality && (
              <label
                className="btn"
                style={{ padding: "2px 4px", fontSize: "var(--text-xs)", cursor: uploadingMtr ? "wait" : "pointer" }}
                title={`Upload MTR PDF linked to ${row.original.workOrderId}`}
              >
                <Upload size={10} />
                <input
                  type="file"
                  accept="application/pdf,.pdf"
                  hidden
                  disabled={uploadingMtr}
                  data-testid={`wo-mtr-upload-${row.original.workOrderId}`}
                  onChange={(e) => {
                    void handleAttachMtrPdf(e.target.files?.[0] ?? null, row.original.workOrderId);
                    e.currentTarget.value = "";
                  }}
                />
              </label>
            )}
          </div>
        ),
      },
      {
        id: "actions",
        header: "Actions",
        meta: { align: "right" },
        cell: ({ row }) => {
          const cert = row.original;
          const primary: RowActionItem =
            cert.cocStatus === "PASS"
              ? {
                  label: "Cert Packet",
                  testId: `wo-cert-packet-btn-${cert.workOrderId}`,
                  onClick: () => void handleDownloadCertPacket(cert),
                }
              : isLiveServerConnected && canManageQuality
                ? {
                    label: "Log Meas.",
                    onClick: () => openInspectionDrawerForWo(cert.workOrderId, cert.partId),
                  }
                : {
                    label: "Cert Packet",
                    testId: `wo-cert-packet-btn-${cert.workOrderId}`,
                    onClick: () => void handleDownloadCertPacket(cert),
                  };
          const overflow: RowActionItem[] = [
            ...(cert.cocStatus === "PASS" && isLiveServerConnected && canManageQuality
              ? [
                  {
                    label: "Log Measurement",
                    onClick: () => openInspectionDrawerForWo(cert.workOrderId, cert.partId),
                  },
                ]
              : []),
            {
              label: "Download AS9102 FAI PDF",
              onClick: () => void handleDownloadFai(cert),
            },
            {
              label: "Download Signed CoC PDF",
              onClick: () => void handleDownloadCoc(cert),
            },
            ...(cert.cocStatus !== "PASS" && isLiveServerConnected && canManageQuality
              ? [
                  {
                    label: "Download Cert Packet",
                    testId: `wo-cert-packet-btn-${cert.workOrderId}`,
                    onClick: () => void handleDownloadCertPacket(cert),
                  },
                ]
              : []),
          ];
          return (
            <div onClick={(e) => e.stopPropagation()}>
              <RowActionMenu
                primary={primary}
                overflow={overflow}
                menuLabel={`Certification exports for ${cert.workOrderId}`}
              />
            </div>
          );
        },
      },
    ],
    [
      uploadingMtr,
      offlineMtrCount,
      isLiveServerConnected,
      activeTenant,
      activeCompany,
      liveWorkOrders,
      livePlans,
      gaugeRows,
      canManageQuality,
    ],
  );

  const gaugeColumns = useMemo<ColumnDef<GaugeRow, unknown>[]>(
    () => [
      {
        accessorKey: "id",
        header: "Gauge ID",
        cell: ({ row }) => (
          <span className="mono" style={{ fontWeight: 700 }}>
            {row.original.id}
          </span>
        ),
      },
      { accessorKey: "name", header: "Instrument" },
      {
        accessorKey: "serial",
        header: "Serial #",
        cell: ({ row }) => <span className="mono">{row.original.serial}</span>,
      },
      {
        accessorKey: "lastCalDate",
        header: "Last Cal",
        cell: ({ row }) => <span className="mono" style={{ whiteSpace: "nowrap" }}>{row.original.lastCalDate}</span>,
      },
      {
        accessorKey: "nextCalDue",
        header: "Next Due",
        cell: ({ row }) => <span className="mono" style={{ whiteSpace: "nowrap" }}>{row.original.nextCalDue}</span>,
      },
      {
        accessorKey: "status",
        header: "Calibration",
        cell: ({ row }) => (
          <span
            className={`badge ${
              row.original.status === "Calibrated"
                ? "badge-green"
                : row.original.status === "Due Soon"
                  ? "badge-orange"
                  : "badge-red"
            }`}
          >
            {row.original.status}
          </span>
        ),
      },
      ...(isLiveServerConnected && canManageQuality
        ? [
            {
              id: "actions",
              header: "Actions",
              meta: { align: "right" as const },
              cell: ({ row }: { row: { original: GaugeRow } }) => (
                <div onClick={(e) => e.stopPropagation()}>
                  <RowActionMenu
                    primary={{
                      label: "Recalibrate",
                      onClick: () => {
                        const g = row.original;
                        setEditingGaugeId(g.id);
                        setGaugeIdInput(g.id);
                        setGaugeName(g.name);
                        setGaugeSerial(g.serial);
                        setGaugeCalOn(todayIsoDate());
                        setGaugeCalDue(addDaysIso(todayIsoDate(), 365));
                        setGaugeDrawerOpen(true);
                      },
                    }}
                    menuLabel={`Actions for ${row.original.id}`}
                  />
                </div>
              ),
            },
          ]
        : []),
    ],
    [isLiveServerConnected, canManageQuality],
  );

  const openNcrCount = useMemo(
    () => liveNcrs.filter((n) => String(n.status ?? "open").toLowerCase() !== "closed").length,
    [liveNcrs],
  );
  const openCapaCount = useMemo(
    () =>
      liveCapas.filter((c) => {
        const s = String(c.status ?? "open").toLowerCase();
        return !s.includes("closed") && !s.includes("verified");
      }).length,
    [liveCapas],
  );
  const woStatusById = useMemo(() => {
    const map = new Map<string, string>();
    for (const wo of liveWorkOrders) {
      map.set(wo.id, String(wo.status ?? ""));
    }
    return map;
  }, [liveWorkOrders]);

  const openNcrDrawer = () => {
    const targetWo = ncrWoId
      ? liveWorkOrders.find((w) => w.id === ncrWoId)
      : liveWorkOrders[0];
    if (!ncrWoId && targetWo) {
      setNcrWoId(targetWo.id);
      setNcrPartId(targetWo.item_id);
    }
    setNcrPlant(targetWo?.plant_id?.trim() || primaryPlantId);
    setNcrDrawerOpen(true);
  };

  const openCapaDrawer = (presetNcrId?: string) => {
    const resolvedNcrId =
      presetNcrId !== undefined
        ? presetNcrId
        : capaNcrId || (liveNcrs[0] ? liveNcrs[0].ncr_id || liveNcrs[0].id || "" : "");
    setCapaNcrId(resolvedNcrId);
    const linkedNcr = resolvedNcrId
      ? liveNcrs.find((n) => (n.ncr_id || n.id || "") === resolvedNcrId)
      : undefined;
    setCapaPlant(readRecordPlant(linkedNcr) || primaryPlantId);
    setCapaDrawerOpen(true);
  };

  const renderPlantField = (opts: {
    id: string;
    testId: string;
    value: string;
    onChange: (next: string) => void;
  }) => {
    const resolvedValue = opts.value || primaryPlantId;
    const hasCustom = Boolean(
      resolvedValue.trim() && !tenantPlants.some((p) => p.id === resolvedValue.trim()),
    );
    return (
      <div className="field">
        <label htmlFor={opts.id}>Plant</label>
        {tenantPlants.length > 0 ? (
          <select
            id={opts.id}
            className="select mono"
            data-testid={opts.testId}
            value={resolvedValue}
            onChange={(e) => opts.onChange(e.target.value)}
          >
            {hasCustom && <option value={resolvedValue}>{resolvedValue}</option>}
            {tenantPlants.map((p) => (
              <option key={p.id} value={p.id}>
                {p.name && p.name !== p.id ? `${p.id} — ${p.name}` : p.id}
              </option>
            ))}
          </select>
        ) : (
          <input
            id={opts.id}
            className="input mono"
            data-testid={opts.testId}
            placeholder="Primary plant"
            value={resolvedValue}
            onChange={(e) => opts.onChange(e.target.value)}
          />
        )}
      </div>
    );
  };

  return (
    <>
      <div className="page-header">
        <h1 className="page-title">Quality &amp; Certs</h1>
        <div className="page-actions" style={{ flexWrap: "wrap" }}>
          <OpenEscalationsChip
            departments={QUALITY_ESCALATION_DEPARTMENTS}
            defaultFilterDepartment="quality"
          />
          {canManageQuality && subtab === "ncrs" && (!isLiveServerConnected || liveNcrs.length > 0) && (
            <button
              type="button"
              className="btn btn-primary"
              data-testid="create-ncr-btn"
              onClick={openNcrDrawer}
            >
              <Plus size={13} />
              <span>Log non-conformance</span>
            </button>
          )}
          {canManageQuality && subtab === "capas" && (
            <button
              type="button"
              className="btn btn-primary"
              data-testid="create-capa-btn"
              onClick={() => openCapaDrawer()}
            >
              <Plus size={13} />
              <span>New CAPA</span>
            </button>
          )}
          {canManageQuality && subtab === "certs" && (
            <>
              <button
                type="button"
                className="btn btn-primary"
                data-testid="log-inspection-btn"
                onClick={() => openInspectionDrawerForWo()}
              >
                <Ruler size={13} />
                <span>Log Measurement</span>
              </button>
              <label
                className="btn"
                style={{ cursor: uploadingMtr ? "wait" : "pointer" }}
                title={
                  activeSelectedWoId
                    ? `Uploads MTR PDF directly to vault linked to ${activeSelectedWoId}`
                    : "Select a work order to attach an MTR PDF"
                }
              >
                <Upload size={13} />
                <span>
                  {uploadingMtr
                    ? "Uploading MTR…"
                    : `Attach MTR PDF${activeSelectedWoId ? ` (${activeSelectedWoId}: ${selectedWoMtrCount})` : ` (${selectedWoMtrCount})`}`}
                </span>
                <input
                  type="file"
                  accept="application/pdf,.pdf"
                  hidden
                  disabled={uploadingMtr}
                  data-testid="attach-mtr-pdf-input"
                  onChange={(e) => {
                    void handleAttachMtrPdf(e.target.files?.[0] ?? null);
                    e.currentTarget.value = "";
                  }}
                />
              </label>
            </>
          )}
          {canManageQuality && subtab === "plans_gauges" && (
            <>
              <button
                type="button"
                className="btn btn-primary"
                data-testid="create-plan-btn"
                onClick={() => {
                  if (!planPartId && liveWorkOrders[0]) setPlanPartId(liveWorkOrders[0].item_id);
                  setPlanDrawerOpen(true);
                }}
              >
                <ClipboardCheck size={13} />
                <span>New Inspection Plan</span>
              </button>
              <button
                type="button"
                className="btn"
                data-testid="register-gauge-btn"
                onClick={() => {
                  setEditingGaugeId(null);
                  setGaugeIdInput(`GAUGE-${(gaugeRows.length + 1).toString().padStart(2, "0")}`);
                  setGaugeDrawerOpen(true);
                }}
              >
                <Gauge size={13} />
                <span>Register Gauge</span>
              </button>
            </>
          )}
        </div>
      </div>

      <div className="subtabs" role="tablist" aria-label="Quality sections">
        <button
          type="button"
          role="tab"
          aria-selected={subtab === "ncrs"}
          className={`subtab${subtab === "ncrs" ? " active" : ""}`}
          data-testid="quality-tab-ncrs"
          onClick={() => setSubtab("ncrs")}
        >
          <AlertOctagon size={13} />
          <span>Non-conformances</span>
          {openNcrCount > 0 && <span className="tab-count num">{openNcrCount}</span>}
        </button>
        <button
          type="button"
          role="tab"
          aria-selected={subtab === "capas"}
          className={`subtab${subtab === "capas" ? " active" : ""}`}
          data-testid="quality-tab-capas"
          onClick={() => setSubtab("capas")}
        >
          <ShieldCheck size={13} />
          <span>Corrective actions</span>
          {openCapaCount > 0 && <span className="tab-count num">{openCapaCount}</span>}
        </button>
        <button
          type="button"
          role="tab"
          aria-selected={subtab === "certs"}
          className={`subtab${subtab === "certs" ? " active" : ""}`}
          data-testid="quality-tab-certs"
          onClick={() => setSubtab("certs")}
        >
          <FileCheck2 size={13} />
          <span>Certificates &amp; FAI</span>
          {certRows.length > 0 && <span className="tab-count num">{certRows.length}</span>}
        </button>
        <button
          type="button"
          role="tab"
          aria-selected={subtab === "plans_gauges"}
          className={`subtab${subtab === "plans_gauges" ? " active" : ""}`}
          data-testid="quality-tab-plans-gauges"
          onClick={() => setSubtab("plans_gauges")}
        >
          <Gauge size={13} />
          <span>Inspection plans</span>
          {livePlans.length + gaugeRows.length > 0 && (
            <span className="tab-count num">{livePlans.length + gaugeRows.length}</span>
          )}
        </button>
      </div>

      {lastCocError && (
        <div className="banner banner-error" role="alert">
          <ShieldAlert size={16} style={{ color: "var(--status-red)", flexShrink: 0, marginTop: 2 }} />
          <div>
            <strong>Inspection Evidence Required</strong>
            <div style={{ fontSize: "var(--text-xs)", marginTop: 2 }}>
              {lastCocError}
            </div>
          </div>
        </div>
      )}

      {subtab === "ncrs" && (
        <div data-testid="quality-ncr-card">
          {!isLiveServerConnected ? (
            <div
              style={{
                padding: "48px 16px",
                display: "flex",
                flexDirection: "column",
                alignItems: "center",
                textAlign: "center",
                gap: 8,
              }}
            >
              <div style={{ fontSize: "var(--text-md)", fontWeight: 550, color: "var(--ink-primary)" }}>
                No open non-conformances
              </div>
              <div style={{ fontSize: "var(--text-sm)", color: "var(--ink-muted)", maxWidth: 420 }}>
                Connect to your workspace to log non-conformances, quarantine affected stock, and record MRB dispositions.
              </div>
            </div>
          ) : liveNcrs.length === 0 ? (
            <div
              style={{
                padding: "48px 16px",
                display: "flex",
                flexDirection: "column",
                alignItems: "center",
                textAlign: "center",
                gap: 8,
              }}
            >
              <div style={{ fontSize: "var(--text-md)", fontWeight: 550, color: "var(--ink-primary)" }}>
                No open non-conformances
              </div>
              <div style={{ fontSize: "var(--text-sm)", color: "var(--ink-muted)", maxWidth: 420 }}>
                Log an NCR when parts fail inspection to quarantine stock, hold the work order, and route to MRB review.
              </div>
              {canManageQuality && (
                <button
                  type="button"
                  className="btn btn-primary"
                  data-testid="create-ncr-btn"
                  style={{ marginTop: 6 }}
                  onClick={openNcrDrawer}
                >
                  <Plus size={13} />
                  <span>Log non-conformance</span>
                </button>
              )}
            </div>
          ) : (
            <div style={{ display: "flex", flexDirection: "column", gap: 10 }}>
              {/* NCR Search & Faceted Filters */}
              <div
                data-testid="ncr-filter-bar"
                style={{
                  display: "flex",
                  flexWrap: "wrap",
                  alignItems: "center",
                  gap: 8,
                }}
              >
                <input
                  type="search"
                  className="input"
                  style={{ flex: "1 1 200px", minWidth: 180, maxWidth: 280 }}
                  placeholder="Search NCR, part, WO, lot, defect…"
                  aria-label="Search NCRs"
                  data-testid="ncr-search-input"
                  value={ncrSearch}
                  onChange={(e) => setNcrSearch(e.target.value)}
                />
                <select
                  className="select"
                  style={{ width: "auto", minWidth: 128 }}
                  aria-label="Filter NCRs by severity"
                  data-testid="ncr-filter-severity"
                  value={ncrSeverityFilter}
                  onChange={(e) => setNcrSeverityFilter(e.target.value)}
                >
                  <option value="all">All Severities</option>
                  <option value="critical">Critical</option>
                  <option value="major">Major</option>
                  <option value="minor">Minor</option>
                </select>
                <select
                  className="select"
                  style={{ width: "auto", minWidth: 128 }}
                  aria-label="Filter NCRs by status"
                  data-testid="ncr-filter-status"
                  value={ncrStatusFilter}
                  onChange={(e) => setNcrStatusFilter(e.target.value)}
                >
                  <option value="all">All Statuses</option>
                  <option value="open">Open / Pending MRB</option>
                  <option value="closed">Dispositioned / Closed</option>
                  <option value="quarantined">Quarantined</option>
                </select>
                <select
                  className="select mono"
                  style={{ width: "auto", minWidth: 136 }}
                  aria-label="Filter NCRs by part"
                  data-testid="ncr-filter-part"
                  value={ncrPartFilter}
                  onChange={(e) => setNcrPartFilter(e.target.value)}
                >
                  <option value="all">All Parts</option>
                  {ncrPartOptions.map((part) => (
                    <option key={part} value={part}>
                      {part}
                    </option>
                  ))}
                </select>
                {ncrLotOptions.length > 0 && (
                  <select
                    className="select mono"
                    style={{ width: "auto", minWidth: 132 }}
                    aria-label="Filter NCRs by lot"
                    data-testid="ncr-filter-lot"
                    value={ncrLotFilter}
                    onChange={(e) => setNcrLotFilter(e.target.value)}
                  >
                    <option value="all">All Lots</option>
                    {ncrLotOptions.map((lot) => (
                      <option key={lot} value={lot}>
                        Lot {lot}
                      </option>
                    ))}
                  </select>
                )}
                <span className="badge badge-neutral mono" style={{ marginLeft: "auto" }}>
                  {filteredSortedNcrs.length} / {liveNcrs.length}
                </span>
                {hasActiveNcrFilters && (
                  <button
                    type="button"
                    className="btn"
                    style={{ padding: "3px 8px", fontSize: "var(--text-xs)" }}
                    onClick={() => {
                      setNcrSearch("");
                      setNcrSeverityFilter("all");
                      setNcrStatusFilter("all");
                      setNcrPartFilter("all");
                      setNcrLotFilter("all");
                    }}
                  >
                    Clear
                  </button>
                )}
              </div>

              {filteredSortedNcrs.length === 0 ? (
                <div
                  style={{
                    padding: "24px 16px",
                    borderRadius: "var(--radius-sm)",
                    border: "1px dashed var(--border-hairline)",
                    textAlign: "center",
                    fontSize: "var(--text-sm)",
                    color: "var(--text-secondary)",
                  }}
                >
                  No non-conformances match the active filters.
                </div>
              ) : (
            <div className="table-wrap">
              <table className="data-table stack-on-phone">
                <thead>
                  <tr>
                    <th>
                      <button
                        type="button"
                        className="btn-ghost"
                        style={{ padding: 0, font: "inherit", fontWeight: "inherit", color: "inherit", cursor: "pointer", background: "none", border: "none", whiteSpace: "nowrap" }}
                        onClick={() => toggleNcrSort("ncr_id")}
                        data-testid="ncr-sort-id"
                      >
                        NCR / Part {ncrSortCol === "ncr_id" ? (ncrSortDir === "asc" ? "↑" : "↓") : ""}
                      </button>
                    </th>
                    <th>
                      <button
                        type="button"
                        className="btn-ghost"
                        style={{ padding: 0, font: "inherit", fontWeight: "inherit", color: "inherit", cursor: "pointer", background: "none", border: "none", whiteSpace: "nowrap" }}
                        onClick={() => toggleNcrSort("qty")}
                        data-testid="ncr-sort-qty"
                      >
                        Lot / Qty / Hold {ncrSortCol === "qty" ? (ncrSortDir === "asc" ? "↑" : "↓") : ""}
                      </button>
                    </th>
                    <th>
                      <button
                        type="button"
                        className="btn-ghost"
                        style={{ padding: 0, font: "inherit", fontWeight: "inherit", color: "inherit", cursor: "pointer", background: "none", border: "none", whiteSpace: "nowrap" }}
                        onClick={() => toggleNcrSort("severity")}
                        data-testid="ncr-sort-severity"
                      >
                        Severity &amp; MRB {ncrSortCol === "severity" ? (ncrSortDir === "asc" ? "↑" : "↓") : ""}
                      </button>
                    </th>
                    <th>
                      <button
                        type="button"
                        className="btn-ghost"
                        style={{ padding: 0, font: "inherit", fontWeight: "inherit", color: "inherit", cursor: "pointer", background: "none", border: "none", whiteSpace: "nowrap" }}
                        onClick={() => toggleNcrSort("created_at")}
                        data-testid="ncr-sort-date"
                      >
                        Description &amp; Defects {ncrSortCol === "created_at" ? (ncrSortDir === "asc" ? "↑" : "↓") : ""}
                      </button>
                    </th>
                    <th className="align-right">Actions</th>
                  </tr>
                </thead>
                <tbody>
                  {filteredSortedNcrs.map((ncr) => {
                    const ncrId = ncr.ncr_id || ncr.id || "";
                    const isOpen =
                      !ncr.disposition &&
                      String(ncr.status ?? "open").toLowerCase() !== "closed";
                    const linkedEco =
                      ncrSpawnedEcos[ncrId] ||
                      (typeof ncr.linked_eco_id === "string" ? ncr.linked_eco_id.trim() : "");
                    const isBusy = busyNcrId === ncrId;
                    const isPdfBusy = downloadingNcrPdfId === ncrId;
                    const quarantineReleased = Boolean(ncr.quarantine_released);
                    const quarantined =
                      Boolean(ncr.quarantined_in_stock_ledger) && !quarantineReleased;
                    const notInShelfStock =
                      !quarantined &&
                      !quarantineReleased &&
                      (String(ncr.quarantine_status ?? "").toLowerCase() === "not_in_stock" ||
                        ncr.quarantined_in_stock_ledger === false);
                    const quarantinedVal =
                      ncr.quarantined_value !== undefined && ncr.quarantined_value !== null
                        ? parseDecimal(String(ncr.quarantined_value))
                        : 0;
                    const woStatus = ncr.work_order_id ? woStatusById.get(ncr.work_order_id) : undefined;
                    const woOnHold =
                      Boolean(ncr.work_order_quality_hold_placed) ||
                      (woStatus ?? "").toLowerCase() === "on_hold";
                    const defectCodes = Array.isArray(ncr.defect_codes) ? ncr.defect_codes : [];

                    const primary: RowActionItem | undefined =
                      isOpen && canManageQuality
                        ? {
                            label: "MRB Disposition",
                            testId: `ncr-disposition-btn-${ncrId}`,
                            onClick: () => openMrbDrawer(ncr),
                          }
                        : {
                            label: isPdfBusy ? "PDF…" : "NCR PDF",
                            disabled: isPdfBusy,
                            testId: `ncr-report-pdf-btn-${ncrId}`,
                            onClick: () => void handleDownloadNcrReportPdf(ncr),
                          };
                    const overflow: RowActionItem[] = [
                      ...(isOpen && canManageQuality
                        ? [
                            {
                              label: isPdfBusy ? "Exporting NCR PDF…" : "Download NCR Report PDF",
                              disabled: isPdfBusy,
                              testId: `ncr-report-pdf-btn-${ncrId}`,
                              onClick: () => void handleDownloadNcrReportPdf(ncr),
                            },
                          ]
                        : []),
                      ...(linkedEco
                        ? [
                            {
                              label: `Open Linked ${linkedEco}`,
                              testId: `ncr-linked-eco-${ncrId}`,
                              onClick: () => {
                                openRecord("eco", linkedEco);
                              },
                            },
                          ]
                        : canManageQuality
                          ? [
                              {
                                label: isBusy ? "Spawning ECO…" : "Spawn Engineering ECO",
                                disabled: isBusy,
                                testId: `ncr-spawn-eco-btn-${ncrId}`,
                                onClick: () => void handleSpawnEcoFromNcr(ncr),
                              },
                            ]
                          : []),
                      ...(canManageQuality
                        ? [
                            {
                              label: "Open CAPA for NCR",
                              onClick: () => openCapaDrawer(ncrId),
                            },
                          ]
                        : []),
                    ];
                    const ncrPlantCode = readRecordPlant(ncr);

                    return (
                      <tr
                        key={ncrId}
                        data-testid={`ncr-row-${ncrId}`}
                        style={{ cursor: "pointer" }}
                        onClick={() => setDetailNcrId(ncrId)}
                      >
                        <td style={{ whiteSpace: "nowrap" }}>
                          <div style={{ display: "flex", alignItems: "center", gap: 6, whiteSpace: "nowrap" }}>
                            <span className="mono nowrap" style={{ fontWeight: 700, whiteSpace: "nowrap" }}>
                              {ncrId}
                            </span>
                            {ncrPlantCode && (
                              <span
                                className="badge badge-neutral mono"
                                data-testid={`ncr-plant-badge-${ncrId}`}
                                style={{ fontSize: 10 }}
                                title={formatPlantTitle(ncrPlantCode)}
                              >
                                {ncrPlantCode}
                              </span>
                            )}
                          </div>
                          <div className="mono" style={{ fontSize: "var(--text-xs)", color: "var(--text-secondary)", whiteSpace: "nowrap" }}>
                            {ncr.part_id} {ncr.work_order_id ? `(${ncr.work_order_id})` : ""}
                          </div>
                          {linkedEco && (
                            <span className="badge badge-teal mono" style={{ marginTop: 4, fontSize: 10 }}>
                              {linkedEco}
                            </span>
                          )}
                        </td>
                        <td>
                          <div className="mono" style={{ fontSize: "var(--text-xs)", fontWeight: 600 }}>
                            Qty {formatAffectedQty(ncr.affected_qty)}
                            {ncr.lot_id ? ` · Lot ${ncr.lot_id}` : ""}
                            {ncr.serial_no ? ` · SN ${ncr.serial_no}` : ""}
                          </div>
                          <div style={{ display: "flex", gap: 4, flexWrap: "wrap", marginTop: 4 }}>
                            {quarantined ? (
                              <span
                                className={`badge badge-red${showSapCodes ? " mono" : ""}`}
                                data-testid={`ncr-quarantine-badge-${ncrId}`}
                                style={{ fontSize: 10 }}
                              >
                                {showSapCodes ? "SAP 322 · GL 1340" : "Quality Quarantine Hold"}
                                {quarantinedVal > 0 ? ` (${formatMoney(quarantinedVal, ncr.currency)})` : ""}
                              </span>
                            ) : quarantineReleased ? (
                              <span
                                className="badge badge-neutral"
                                data-testid={`ncr-quarantine-released-badge-${ncrId}`}
                                style={{ fontSize: 10 }}
                              >
                                Quarantine Released · Dispositioned
                              </span>
                            ) : notInShelfStock ? (
                              <span
                                className="badge badge-amber"
                                data-testid={`ncr-not-in-stock-badge-${ncrId}`}
                                style={{ fontSize: 10 }}
                              >
                                {showSapCodes
                                  ? "Not in shelf stock · No GL 1340"
                                  : "Not in shelf stock · No quarantine transfer"}
                              </span>
                            ) : null}
                            {woOnHold && (
                              <span
                                className="badge badge-amber"
                                data-testid={`ncr-wo-hold-badge-${ncrId}`}
                                style={{ fontSize: 10 }}
                              >
                                WO {formatStatusLabel("on_hold")}
                              </span>
                            )}
                          </div>
                        </td>
                        <td>
                          <div style={{ display: "flex", flexDirection: "column", gap: 4, alignItems: "flex-start" }}>
                            <span
                              className={`badge ${
                                ncr.severity === "critical"
                                  ? "badge-red"
                                  : ncr.severity === "major"
                                    ? "badge-orange"
                                    : "badge-amber"
                              }`}
                            >
                              {formatEnumLabel(ncr.severity)}
                            </span>
                            {ncr.disposition ? (
                              <span className="badge badge-teal" title={ncr.disposition.rationale}>
                                MRB: {formatMrbDispositionLabel(ncr.disposition.disposition)}
                              </span>
                            ) : (
                              <span className="badge badge-neutral">
                                {formatStatusLabel(ncr.status || "open")}
                              </span>
                            )}
                          </div>
                        </td>
                        <td style={{ fontSize: "var(--text-xs)" }}>
                          <div>{ncr.description}</div>
                          {defectCodes.length > 0 && (
                            <div style={{ display: "flex", gap: 4, flexWrap: "wrap", marginTop: 4 }}>
                              {defectCodes.map((code) => (
                                <span key={code} className="badge badge-neutral mono" style={{ fontSize: 10 }}>
                                  {code}
                                </span>
                              ))}
                            </div>
                          )}
                          {ncr.disposition?.rationale && (
                            <div style={{ color: "var(--text-muted)", marginTop: 3 }}>
                              Rationale: {ncr.disposition.rationale}
                            </div>
                          )}
                        </td>
                        <td className="align-right" onClick={(e) => e.stopPropagation()}>
                          <RowActionMenu
                            primary={primary}
                            overflow={overflow}
                            menuLabel={`Actions for ${ncrId}`}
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
        </div>
      )}

      {subtab === "capas" && (
        <div data-testid="quality-capa-card">
          {!isLiveServerConnected ? (
            <div
              style={{
                padding: "48px 16px",
                display: "flex",
                flexDirection: "column",
                alignItems: "center",
                textAlign: "center",
                gap: 8,
              }}
            >
              <div style={{ fontSize: "var(--text-md)", fontWeight: 550, color: "var(--ink-primary)" }}>
                No open corrective actions.
              </div>
              <div style={{ fontSize: "var(--text-sm)", color: "var(--ink-muted)", maxWidth: 420 }}>
                Connect to your workspace to manage 8D investigations, linked ECOs, and effectiveness verification.
              </div>
            </div>
          ) : liveCapas.length === 0 ? (
            <div
              style={{
                padding: "48px 16px",
                display: "flex",
                flexDirection: "column",
                alignItems: "center",
                textAlign: "center",
                gap: 8,
              }}
            >
              <div style={{ fontSize: "var(--text-md)", fontWeight: 550, color: "var(--ink-primary)" }}>
                No open corrective actions.
              </div>
              <div style={{ fontSize: "var(--text-sm)", color: "var(--ink-muted)", maxWidth: 420 }}>
                Track 8D root cause, containment, preventive actions, and engineering change links.
              </div>
              {canManageQuality && (
                <button
                  type="button"
                  className="btn"
                  style={{ marginTop: 6 }}
                  onClick={() => openCapaDrawer()}
                >
                  <Plus size={13} />
                  <span>New CAPA</span>
                </button>
              )}
            </div>
          ) : (
            <div style={{ display: "flex", flexDirection: "column", gap: 10 }}>
              {liveCapas.map((capa) => {
                const capaId = capa.capa_id || capa.id || "";
                const statusLower = String(capa.status ?? "open").toLowerCase();
                const isClosed = statusLower.includes("closed") || statusLower.includes("verified");
                const isBusy = busyCapaId === capaId;
                const isPdfBusy = downloadingCapaPdfId === capaId;
                const actions = capa.corrective_actions ?? [];
                const correctiveOnly = actions.filter(
                  (a) => (a.action_type ?? "corrective").toLowerCase() !== "preventive",
                );
                const preventiveStructured = actions.filter(
                  (a) => (a.action_type ?? "").toLowerCase() === "preventive",
                );
                const preventiveDescSet = new Set(
                  preventiveStructured.map((a) => a.description.trim().toLowerCase()),
                );
                const preventiveTextOnly = (capa.preventive_actions ?? []).filter(
                  (txt) => txt.trim() && !preventiveDescSet.has(txt.trim().toLowerCase()),
                );
                const linkedEco = capa.linked_eco_id || "";
                const linkedNcrs =
                  capa.ncr_ids && capa.ncr_ids.length > 0
                    ? capa.ncr_ids
                    : capa.ncr_id
                      ? [capa.ncr_id]
                      : [];
                const completed8d = countCompleted8d(capa);
                const capaPlantCode = readRecordPlant(capa);
                const isFocused = Boolean(
                  focusedCapaId && focusedCapaId.trim().toLowerCase() === capaId.trim().toLowerCase(),
                );

                return (
                  <div
                    key={capaId}
                    ref={(el) => {
                      if (el) capaCardRefs.current.set(capaId, el);
                      else capaCardRefs.current.delete(capaId);
                    }}
                    data-testid={`capa-row-${capaId}`}
                    data-focused={isFocused ? "true" : undefined}
                    style={{
                      border: isFocused
                        ? "1.5px solid var(--accent)"
                        : "1px solid var(--border-hairline)",
                      boxShadow: isFocused
                        ? "0 0 0 2px color-mix(in srgb, var(--accent) 18%, transparent)"
                        : undefined,
                      borderRadius: "var(--radius-sm)",
                      padding: 12,
                      background: "var(--bg-panel)",
                      display: "flex",
                      flexDirection: "column",
                      gap: 8,
                    }}
                  >
                    <div style={{ display: "flex", justifyContent: "space-between", alignItems: "flex-start", gap: 8, flexWrap: "wrap" }}>
                      <div style={{ display: "flex", alignItems: "center", gap: 6, flexWrap: "wrap" }}>
                        <strong className="mono">{capaId}</strong>
                        <span
                          className={`badge ${
                            isClosed ? "badge-green" : statusLower.includes("action") ? "badge-blue" : "badge-amber"
                          }`}
                        >
                          {formatStatusLabel(capa.status ?? "open")}
                        </span>
                        {capaPlantCode && (
                          <span
                            className="badge badge-neutral mono"
                            data-testid={`capa-plant-badge-${capaId}`}
                            title={formatPlantTitle(capaPlantCode)}
                          >
                            {capaPlantCode}
                          </span>
                        )}
                        <span className="badge badge-neutral mono" data-testid={`capa-8d-progress-${capaId}`}>
                          8D: {completed8d}/8
                        </span>
                        {linkedNcrs.map((nid) => (
                          <RecordLink key={nid} kind="ncr" id={nid} />
                        ))}
                        {linkedEco && (
                          <button
                            type="button"
                            className="badge badge-teal mono"
                            style={{ cursor: "pointer", border: "none" }}
                            onClick={() => {
                              openRecord("eco", linkedEco);
                            }}
                          >
                            {linkedEco} ↗
                          </button>
                        )}
                      </div>
                      <div style={{ display: "flex", alignItems: "center", gap: 6, flexWrap: "wrap" }}>
                        {!isClosed && canManageQuality && !canVerifyCloseCapa && (
                          <span
                            data-testid={`capa-qa-close-note-${capaId}`}
                            style={{ fontSize: "var(--text-xs)", color: "var(--text-muted)" }}
                          >
                            QA verification required to close
                          </span>
                        )}
                        {!isClosed && canManageQuality && (
                          <button
                            type="button"
                            className="btn"
                            style={{ padding: "3px 9px", fontSize: "var(--text-xs)" }}
                            data-testid={`capa-edit-8d-btn-${capaId}`}
                            onClick={() => openCapa8dDrawer(capa)}
                          >
                            Edit 8D
                          </button>
                        )}
                        {linkedEco ? (
                          <button
                            type="button"
                            className="btn"
                            style={{ padding: "3px 9px", fontSize: "var(--text-xs)" }}
                            data-testid={`capa-linked-eco-${capaId}`}
                            onClick={() => {
                              openRecord("eco", linkedEco);
                            }}
                          >
                            Open Linked {linkedEco}
                          </button>
                        ) : canManageQuality && !caps.is_agent ? (
                          <button
                            type="button"
                            className="btn"
                            style={{ padding: "3px 9px", fontSize: "var(--text-xs)" }}
                            disabled={isBusy}
                            data-testid={`capa-spawn-eco-btn-${capaId}`}
                            onClick={() => handleSpawnEcoFromCapa(capa)}
                          >
                            {isBusy ? "Spawning ECO…" : "Spawn Engineering ECO"}
                          </button>
                        ) : null}
                        <button
                          type="button"
                          className="btn"
                          style={{ padding: "3px 9px", fontSize: "var(--text-xs)" }}
                          disabled={isPdfBusy}
                          data-testid={`capa-8d-pdf-btn-${capaId}`}
                          onClick={() => void handleDownloadCapa8dPdf(capa)}
                        >
                          {isPdfBusy ? "Exporting 8D PDF…" : "Download 8D CAPA PDF"}
                        </button>
                        {!isClosed && canVerifyCloseCapa && (
                          <button
                            type="button"
                            className="btn"
                            style={{ padding: "3px 9px", fontSize: "var(--text-xs)" }}
                            disabled={isBusy}
                            data-testid={`capa-verify-close-btn-${capaId}`}
                            onClick={() => openVerifyCloseDrawer(capa)}
                          >
                            Verify &amp; Close
                          </button>
                        )}
                      </div>
                    </div>

                    <div style={{ fontSize: "var(--text-sm)" }}>
                      <strong>Root Cause:</strong> {capa.root_cause}
                    </div>
                    {capa.containment_action && (
                      <div style={{ fontSize: "var(--text-xs)", color: "var(--text-secondary)" }}>
                        <strong>Containment:</strong> {capa.containment_action}
                      </div>
                    )}

                    {/* Inline Corrective Actions */}
                    {correctiveOnly.length > 0 && (
                      <div style={{ display: "flex", flexDirection: "column", gap: 4, marginTop: 2 }}>
                        <div style={{ fontSize: "var(--text-xs)", fontWeight: 650, color: "var(--text-muted)" }}>
                          CORRECTIVE ACTIONS ({correctiveOnly.filter((a) => Boolean(a.completed_at)).length}/{correctiveOnly.length})
                        </div>
                        {correctiveOnly.map((act) => {
                          const done = Boolean(act.completed_at);
                          const actionOwnerLabel = formatQualityActor(
                            act.owner_name ??
                              (!act.owner || act.owner === capa.owner ? capa.owner_name : undefined),
                            act.owner || capa.owner,
                            memberDisplayById,
                          );
                          return (
                            <div
                              key={act.action_id}
                              style={{
                                display: "flex",
                                justifyContent: "space-between",
                                alignItems: "center",
                                gap: 8,
                                padding: "5px 8px",
                                borderRadius: "var(--radius-sm)",
                                background: "var(--bg-card)",
                                border: "1px solid var(--border-hairline)",
                                fontSize: "var(--text-xs)",
                              }}
                            >
                              <div>
                                <span className="mono" style={{ fontWeight: 650 }}>{act.action_id}</span>{" "}
                                <span style={{ textDecoration: done ? "line-through" : undefined }}>
                                  {act.description}
                                </span>
                                <span style={{ color: "var(--text-muted)", marginLeft: 8 }}>
                                  Owner: {actionOwnerLabel} · Due {act.due_date}
                                </span>
                              </div>
                              {done ? (
                                <span className="badge badge-green mono">Done {act.completed_at}</span>
                              ) : canManageQuality ? (
                                <button
                                  type="button"
                                  className="btn"
                                  style={{ padding: "2px 8px", fontSize: "var(--text-xs)" }}
                                  disabled={isBusy}
                                  data-testid={`capa-complete-action-btn-${capaId}-${act.action_id}`}
                                  onClick={() => void handleCompleteCapaAction(capaId, act.action_id)}
                                >
                                  <CheckCircle2 size={11} />
                                  <span>Complete Action</span>
                                </button>
                              ) : (
                                <span className="badge badge-neutral">Open</span>
                              )}
                            </div>
                          );
                        })}
                      </div>
                    )}

                    {/* Distinct Preventive Actions */}
                    {(preventiveStructured.length > 0 || preventiveTextOnly.length > 0) && (
                      <div
                        style={{ display: "flex", flexDirection: "column", gap: 4, marginTop: 2 }}
                        data-testid={`capa-preventive-actions-${capaId}`}
                      >
                        <div style={{ fontSize: "var(--text-xs)", fontWeight: 650, color: "var(--accent)" }}>
                          PREVENTIVE ACTIONS ({preventiveStructured.filter((a) => Boolean(a.completed_at)).length}/{preventiveStructured.length + preventiveTextOnly.length})
                        </div>
                        {preventiveStructured.map((act) => {
                          const done = Boolean(act.completed_at);
                          const actionOwnerLabel = formatQualityActor(
                            act.owner_name ??
                              (!act.owner || act.owner === capa.owner ? capa.owner_name : undefined),
                            act.owner || capa.owner,
                            memberDisplayById,
                          );
                          return (
                            <div
                              key={act.action_id}
                              style={{
                                display: "flex",
                                justifyContent: "space-between",
                                alignItems: "center",
                                gap: 8,
                                padding: "5px 8px",
                                borderRadius: "var(--radius-sm)",
                                background: "var(--bg-card)",
                                border: "1px solid var(--border-hairline)",
                                fontSize: "var(--text-xs)",
                              }}
                            >
                              <div>
                                <span className="badge badge-teal mono" style={{ marginRight: 6, fontSize: 10 }}>
                                  PREVENTIVE
                                </span>
                                <span className="mono" style={{ fontWeight: 650 }}>{act.action_id}</span>{" "}
                                <span style={{ textDecoration: done ? "line-through" : undefined }}>
                                  {act.description}
                                </span>
                                <span style={{ color: "var(--text-muted)", marginLeft: 8 }}>
                                  Owner: {actionOwnerLabel} · Due {act.due_date}
                                </span>
                              </div>
                              {done ? (
                                <span className="badge badge-green mono">Done {act.completed_at}</span>
                              ) : canManageQuality ? (
                                <button
                                  type="button"
                                  className="btn"
                                  style={{ padding: "2px 8px", fontSize: "var(--text-xs)" }}
                                  disabled={isBusy}
                                  data-testid={`capa-complete-action-btn-${capaId}-${act.action_id}`}
                                  onClick={() => void handleCompleteCapaAction(capaId, act.action_id)}
                                >
                                  <CheckCircle2 size={11} />
                                  <span>Complete Action</span>
                                </button>
                              ) : (
                                <span className="badge badge-neutral">Open</span>
                              )}
                            </div>
                          );
                        })}
                        {preventiveTextOnly.map((txt, idx) => (
                          <div
                            key={`pa-txt-${idx}`}
                            style={{
                              padding: "5px 8px",
                              borderRadius: "var(--radius-sm)",
                              background: "var(--bg-card)",
                              border: "1px solid var(--border-hairline)",
                              fontSize: "var(--text-xs)",
                            }}
                          >
                            <span className="badge badge-teal mono" style={{ marginRight: 6, fontSize: 10 }}>
                              PREVENTIVE
                            </span>
                            <span>{txt}</span>
                          </div>
                        ))}
                      </div>
                    )}

                    {capa.verification && (
                      <div className="banner banner-ok" style={{ padding: "6px 10px", fontSize: "var(--text-xs)" }}>
                        <span>
                          <strong>
                            Verified by{" "}
                            {formatQualityActor(
                              capa.verification.verified_by_name,
                              capa.verification.verified_by,
                              memberDisplayById,
                            )}
                          </strong>{" "}
                          on{" "}
                          <span className="mono">{capa.verification.verified_at}</span> · {capa.verification.method}
                          {capa.verification.notes ? ` — ${capa.verification.notes}` : ""}
                        </span>
                      </div>
                    )}
                  </div>
                );
              })}
            </div>
          )}
        </div>
      )}

      {/* ===================================================================== */}
      {/* TAB 3: WO CoCs & FAI                                                  */}
      {/* ===================================================================== */}
      {subtab === "certs" && (
        <div className="card">
          <div className="card-header">
            <h2 className="card-title">Certificate of Conformance, AS9102 FAI &amp; Merged Cert Packets</h2>
            {blockedCertCount > 0 ? (
              <span className="badge badge-red" data-status="COC_EVIDENCE_MISSING">
                {blockedCertCount} Locked · Inspection Required
              </span>
            ) : (
              <span className="badge badge-green">
                {certRows.length} Verified · All CoC Eligible
              </span>
            )}
          </div>
          <div
            data-testid="quality-certs-table-wrap"
            style={{ ["--cell-py" as string]: "5px", ["--cell-px" as string]: "6px" }}
          >
            <DataTable
              data={certRows}
              columns={certColumns}
              getRowId={(r) => r.id}
              selectedId={selectedId}
              onSelectRow={(cert) => {
                setSelectedId(cert.id);
                setSelectedWoId(cert.workOrderId);
                inspect({
                  id: cert.id,
                  kind: "Quality Certification",
                  area: "operations",
                  title: `${cert.workOrderId} · ${cert.partId}`,
                  status: {
                    label: cert.cocStatus === "PASS" ? "Verified" : "Inspection Required",
                    tone: cert.cocStatus === "PASS" ? "green" : "red",
                  },
                  deepLink: `bomcad://${activeTenant}/operations/quality/${cert.workOrderId}`,
                  sections: [
                    {
                      title: "Evidence & Traceability",
                      items: [
                        { label: "Customer", value: cert.customer },
                        { label: "Heat / Lot", value: cert.lotId, mono: true },
                        {
                          label: "Recorded Physical Measurements",
                          value: String(cert.measurementCount),
                          mono: true,
                          tone: cert.measurementCount === 0 ? "red" : "green",
                        },
                        { label: "AS9102 FAI", value: cert.faiStatus },
                        {
                          label: "Mill test reports",
                          value: cert.mtrCount > 0 ? `${cert.mtrCount} linked in vault` : "None uploaded",
                          tone: cert.mtrCount > 0 ? "green" : "neutral",
                        },
                      ],
                    },
                  ],
                });
              }}
            />
          </div>
        </div>
      )}

      {/* ===================================================================== */}
      {/* TAB 4: Inspection Plans & Gauges                                      */}
      {/* ===================================================================== */}
      {subtab === "plans_gauges" && (
        <div style={{ display: "flex", flexDirection: "column", gap: "var(--gap-md)" }}>
          {isLiveServerConnected && (
            <div className="card">
              <div className="card-header">
                <h2 className="card-title">
                  <ClipboardCheck size={14} />
                  <span>Ballooned Inspection Plans ({livePlans.length})</span>
                </h2>
              </div>
              {livePlans.length === 0 ? (
                <div className="card-body" style={{ color: "var(--text-muted)", fontSize: "var(--text-sm)" }}>
                  No inspection plans created yet. Click New Inspection Plan to define nominal dimensions and tolerances.
                </div>
              ) : (
                <div className="table-wrap">
                  <table className="data-table stack-on-phone">
                    <thead>
                      <tr>
                        <th>Plan ID</th>
                        <th>Part / Rev</th>
                        <th>Stage</th>
                        <th className="align-right">Balloons</th>
                        <th className="align-right">Actions</th>
                      </tr>
                    </thead>
                    <tbody>
                      {livePlans.map((p) => (
                        <tr key={p.plan_id}>
                          <td className="mono" style={{ fontWeight: 700 }}>{p.plan_id}</td>
                          <td className="mono" data-label="Part">
                            {p.part_id} Rev {p.revision}
                          </td>
                          <td data-label="Stage">
                            <span className="badge badge-teal">
                              {p.stage === "final_fat"
                                ? "Final FAT"
                                : p.stage === "in_process"
                                  ? "In-Process"
                                  : formatEnumLabel(p.stage ?? "final")}
                            </span>
                          </td>
                          <td className="align-right mono num" data-label="Balloons">
                            {p.characteristics.length}
                          </td>
                          <td className="align-right">
                            <RowActionMenu
                              primary={
                                canManageQuality
                                  ? {
                                      label: "Log Measurement",
                                      onClick: () => openInspectionDrawerForWo(undefined, p.part_id),
                                    }
                                  : undefined
                              }
                              menuLabel={`Actions for ${p.plan_id}`}
                            />
                          </td>
                        </tr>
                      ))}
                    </tbody>
                  </table>
                </div>
              )}
            </div>
          )}

          <div className="card">
            <div className="card-header">
              <h2 className="card-title">Gauge calibration</h2>
              <span className={`badge ${overdueGaugeCount > 0 ? "badge-red" : dueSoonGaugeCount > 0 ? "badge-orange" : "badge-green"}`}>
                {overdueGaugeCount} Overdue · {dueSoonGaugeCount} Due Soon
              </span>
            </div>
            <DataTable
              data={gaugeRows}
              columns={gaugeColumns}
              getRowId={(r) => r.id}
              selectedId={selectedId}
              onSelectRow={(g) => {
                setSelectedId(g.id);
                inspect({
                  id: g.id,
                  kind: "Inspection Gauge",
                  area: "operations",
                  title: g.name,
                  status: {
                    label: g.status,
                    tone: g.status === "Calibrated" ? "green" : g.status === "Due Soon" ? "orange" : "red",
                  },
                  deepLink: `bomcad://${activeTenant}/operations/quality/gauges/${g.id}`,
                  sections: [
                    {
                      title: "Calibration Window",
                      items: [
                        { label: "Serial #", value: g.serial, mono: true },
                        { label: "Last Calibrated", value: g.lastCalDate, mono: true },
                        {
                          label: "Next Cal Due",
                          value: g.nextCalDue,
                          mono: true,
                          tone: g.status === "Overdue" ? "red" : "green",
                        },
                      ],
                    },
                  ],
                });
              }}
            />
          </div>
        </div>
      )}

      {/* Drawer 1: Register / Recalibrate Gauge */}
      <DrawerModal
        open={gaugeDrawerOpen}
        onClose={() => {
          setGaugeDrawerOpen(false);
          setEditingGaugeId(null);
        }}
        title={editingGaugeId ? `Recalibrate Gauge ${editingGaugeId}` : "Register ISO 17025 Inspection Gauge"}
        subtitle="Calibrated gauges are required to log physical dimensional measurements and unlock CoCs."
        width="sm"
        testId="quality-gauge-drawer"
        footer={
          <div style={{ display: "flex", gap: 8, justifyContent: "flex-end" }}>
            <button type="button" className="btn" onClick={() => setGaugeDrawerOpen(false)}>
              Cancel
            </button>
            <button
              type="submit"
              form="quality-gauge-form"
              className="btn btn-primary"
              disabled={submittingGauge}
            >
              <Gauge size={13} />
              <span>{submittingGauge ? "Saving…" : editingGaugeId ? "Save Calibration" : "Register Gauge"}</span>
            </button>
          </div>
        }
      >
        <form id="quality-gauge-form" onSubmit={(e) => void handleSaveGauge(e)} className="form-grid">
          <div className="field" style={{ gridColumn: "1 / -1" }}>
            <label htmlFor="gauge-id">Gauge ID</label>
            <input
              id="gauge-id"
              className="input mono"
              required
              disabled={Boolean(editingGaugeId)}
              value={gaugeIdInput}
              onChange={(e) => setGaugeIdInput(e.target.value)}
            />
          </div>
          <div className="field" style={{ gridColumn: "1 / -1" }}>
            <label htmlFor="gauge-name">Instrument Name</label>
            <input
              id="gauge-name"
              className="input"
              required
              value={gaugeName}
              onChange={(e) => setGaugeName(e.target.value)}
              placeholder="e.g. Mitutoyo 0-1 in Micrometer / Zeiss CMM"
            />
          </div>
          <div className="field" style={{ gridColumn: "1 / -1" }}>
            <label htmlFor="gauge-serial">Serial Number</label>
            <input
              id="gauge-serial"
              className="input mono"
              required
              value={gaugeSerial}
              onChange={(e) => setGaugeSerial(e.target.value)}
            />
          </div>
          <div className="field">
            <label htmlFor="gauge-cal-on">Calibrated On</label>
            <input
              id="gauge-cal-on"
              type="date"
              className="input mono"
              required
              value={gaugeCalOn}
              onChange={(e) => setGaugeCalOn(e.target.value)}
            />
          </div>
          <div className="field">
            <label htmlFor="gauge-cal-due">Calibration Due</label>
            <input
              id="gauge-cal-due"
              type="date"
              className="input mono"
              required
              value={gaugeCalDue}
              onChange={(e) => setGaugeCalDue(e.target.value)}
            />
          </div>
          {gaugeCalDue < todayIsoDate() && (
            <div className="banner banner-error" style={{ gridColumn: "1 / -1" }}>
              Calibration due date is in the past — this gauge will be marked Overdue and blocked from inspection logging.
            </div>
          )}
        </form>
      </DrawerModal>

      {/* Drawer 2: Create Inspection Plan */}
      <DrawerModal
        open={planDrawerOpen}
        onClose={() => setPlanDrawerOpen(false)}
        title="Create Ballooned Inspection Plan"
        subtitle="Defines drawing characteristics, nominals, and bilateral tolerances for AS9102 Form 3."
        width="lg"
        testId="quality-plan-drawer"
        footer={
          <div style={{ display: "flex", gap: 8, justifyContent: "flex-end" }}>
            <button type="button" className="btn" onClick={() => setPlanDrawerOpen(false)}>
              Cancel
            </button>
            <button
              type="submit"
              form="quality-plan-form"
              className="btn btn-primary"
              disabled={submittingPlan}
            >
              <ClipboardCheck size={13} />
              <span>{submittingPlan ? "Creating…" : "Create Inspection Plan"}</span>
            </button>
          </div>
        }
      >
        <form id="quality-plan-form" onSubmit={(e) => void handleCreatePlan(e)} className="form-grid">
          <div className="field">
            <label htmlFor="plan-id">Plan ID</label>
            <input
              id="plan-id"
              className="input mono"
              required
              value={planIdInput}
              onChange={(e) => setPlanIdInput(e.target.value)}
            />
          </div>
          <div className="field">
            <label htmlFor="plan-part">Part ID</label>
            <input
              id="plan-part"
              className="input mono"
              required
              value={planPartId}
              onChange={(e) => setPlanPartId(e.target.value)}
              placeholder="e.g. PRT-MNT-401"
            />
          </div>
          <div className="field">
            <label htmlFor="plan-rev">Revision</label>
            <input
              id="plan-rev"
              className="input mono"
              required
              value={planRevision}
              onChange={(e) => setPlanRevision(e.target.value)}
            />
          </div>
          <div className="field">
            <label htmlFor="plan-stage">Inspection Stage</label>
            <select
              id="plan-stage"
              className="input"
              value={planStage}
              onChange={(e) => setPlanStage(e.target.value)}
            >
              <option value="receiving">Receiving</option>
              <option value="in_process">In-Process</option>
              <option value="final">Final / FAI</option>
            </select>
          </div>

          <div className="field" style={{ gridColumn: "1 / -1" }}>
            <label htmlFor="plan-import-drawing">Import Balloons from Drawing (optional)</label>
            <select
              id="plan-import-drawing"
              className="input mono"
              value={planImportDrawingFileId}
              onChange={(e) => {
                const fid = e.target.value;
                setPlanImportDrawingFileId(fid);
                const fileMeta = pdfDrawingFiles.find((f) => f.file_id === fid);
                if (fileMeta?.linked_entity_id && !planPartId.trim()) {
                  setPlanPartId(fileMeta.linked_entity_id);
                }
              }}
              data-testid="plan-import-drawing-select"
            >
              <option value="">None — enter characteristics manually</option>
              {pdfDrawingFiles.map((f) => (
                <option key={f.file_id} value={f.file_id}>
                  {f.doc_number ? `${f.doc_number} · ` : ""}
                  {f.filename}
                  {f.revision ? ` (Rev ${f.revision})` : ""}
                  {f.linked_entity_id ? ` — ${f.linked_entity_id}` : ""}
                </option>
              ))}
            </select>
            {planImportDrawingFileId && (
              <div style={{ fontSize: "var(--text-xs)", color: "var(--accent)", marginTop: 4 }}>
                {selectedDrawingBalloonsQuery.isLoading
                  ? "Reading the drawing's balloons…"
                  : `${selectedDrawingBalloonsQuery.data?.balloons?.length ?? 0} balloon(s) will be imported automatically into this inspection plan and AS9102 Form 3.`}
              </div>
            )}
          </div>

          <div style={{ gridColumn: "1 / -1", display: "flex", flexDirection: "column", gap: 8 }}>
            <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center" }}>
              <strong style={{ fontSize: "var(--text-sm)" }}>Drawing Characteristics (mm)</strong>
              <button
                type="button"
                className="btn"
                onClick={() =>
                  setPlanChars((prev) => [
                    ...prev,
                    {
                      id: `B${prev.length + 1}`,
                      label: `Feature ${prev.length + 1}`,
                      nominal_mm: "10.000",
                      tol_plus_mm: "0.025",
                      tol_minus_mm: "0.025",
                    },
                  ])
                }
              >
                <Plus size={12} />
                <span>Add Characteristic</span>
              </button>
            </div>
            {planChars.map((ch, idx) => (
              <div
                key={`char-${idx}`}
                style={{ display: "grid", gridTemplateColumns: "repeat(auto-fit, minmax(110px, 1fr))", gap: 6, alignItems: "center" }}
              >
                <input
                  className="input mono"
                  value={ch.id}
                  onChange={(e) =>
                    setPlanChars((prev) => prev.map((r, i) => (i === idx ? { ...r, id: e.target.value } : r)))
                  }
                  aria-label="Balloon ID"
                />
                <input
                  className="input"
                  value={ch.label}
                  onChange={(e) =>
                    setPlanChars((prev) => prev.map((r, i) => (i === idx ? { ...r, label: e.target.value } : r)))
                  }
                  aria-label="Characteristic label"
                />
                <input
                  className="input mono num"
                  value={String(ch.nominal_mm)}
                  onChange={(e) =>
                    setPlanChars((prev) => prev.map((r, i) => (i === idx ? { ...r, nominal_mm: e.target.value } : r)))
                  }
                  aria-label="Nominal mm"
                  title="Nominal (mm)"
                />
                <input
                  className="input mono num"
                  value={String(ch.tol_plus_mm)}
                  onChange={(e) =>
                    setPlanChars((prev) => prev.map((r, i) => (i === idx ? { ...r, tol_plus_mm: e.target.value } : r)))
                  }
                  aria-label="Plus tolerance mm"
                  title="+Tol (mm)"
                />
                <input
                  className="input mono num"
                  value={String(ch.tol_minus_mm)}
                  onChange={(e) =>
                    setPlanChars((prev) => prev.map((r, i) => (i === idx ? { ...r, tol_minus_mm: e.target.value } : r)))
                  }
                  aria-label="Minus tolerance mm"
                  title="-Tol (mm)"
                />
                <button
                  type="button"
                  className="btn-icon"
                  aria-label="Remove characteristic"
                  disabled={planChars.length <= 1}
                  onClick={() => setPlanChars((prev) => prev.filter((_, i) => i !== idx))}
                >
                  <Trash2 size={13} />
                </button>
              </div>
            ))}
          </div>
        </form>
      </DrawerModal>

      {/* Drawer 3: Record Physical Inspection Measurement */}
      <DrawerModal
        open={inspDrawerOpen}
        onClose={() => setInspDrawerOpen(false)}
        title="Record Physical QA Inspection Measurements"
        subtitle="Logs calibrated physical measurements linked to a Work Order. Required before issuing a Certificate of Conformance."
        width="lg"
        testId="quality-inspection-drawer"
        footer={
          <div style={{ display: "flex", gap: 8, justifyContent: "flex-end" }}>
            <button type="button" className="btn" onClick={() => setInspDrawerOpen(false)}>
              Cancel
            </button>
            <button
              type="submit"
              form="quality-inspection-form"
              className="btn btn-primary"
              disabled={submittingInsp}
            >
              <ShieldCheck size={13} />
              <span>{submittingInsp ? "Recording…" : "Record Physical Inspection"}</span>
            </button>
          </div>
        }
      >
        <form id="quality-inspection-form" onSubmit={(e) => void handleRecordInspection(e)} className="form-grid">
          <div className="field">
            <label htmlFor="insp-wo">Work Order ID</label>
            <input
              id="insp-wo"
              list="quality-wo-list"
              className="input mono"
              required
              value={inspWoId}
              onChange={(e) => {
                const val = e.target.value;
                setInspWoId(val);
                const found = liveWorkOrders.find((w) => w.id === val);
                if (found) {
                  setInspPartId(found.item_id);
                  if (found.plant_id?.trim()) setInspPlant(found.plant_id.trim());
                }
              }}
            />
            <datalist id="quality-wo-list">
              {liveWorkOrders.map((w) => (
                <option key={w.id} value={w.id} />
              ))}
            </datalist>
          </div>
          <div className="field">
            <label htmlFor="insp-part">Part ID</label>
            <input
              id="insp-part"
              className="input mono"
              required
              value={inspPartId}
              onChange={(e) => setInspPartId(e.target.value)}
            />
          </div>
          {renderPlantField({
            id: "insp-plant",
            testId: "insp-plant-select",
            value: inspPlant,
            onChange: setInspPlant,
          })}
          <div className="field">
            <label htmlFor="insp-plan">Inspection Plan</label>
            <select
              id="insp-plan"
              className="input mono"
              value={inspPlanId}
              onChange={(e) => {
                const pid = e.target.value;
                setInspPlanId(pid);
                const plan = livePlans.find((p) => p.plan_id === pid);
                const calGauge = gaugeRows.find((g) => g.status !== "Overdue") ?? gaugeRows[0];
                if (plan && plan.characteristics.length > 0) {
                  setInspPartId(plan.part_id);
                  setInspMeasurements(
                    plan.characteristics.map((c) => ({
                      characteristic_id: c.id,
                      label: c.label,
                      nominal: String(c.nominal_mm),
                      tolPlus: String(c.tol_plus_mm),
                      tolMinus: String(c.tol_minus_mm),
                      gauge_id: calGauge?.id ?? "",
                      measured_value: String(c.nominal_mm),
                      unit: "mm",
                    })),
                  );
                }
              }}
            >
              <option value="">Ad-Hoc Dimensional Check</option>
              {livePlans.map((p) => (
                <option key={p.plan_id} value={p.plan_id}>
                  {p.plan_id} ({p.part_id} Rev {p.revision})
                </option>
              ))}
            </select>
          </div>
          <div className="field">
            <label htmlFor="insp-serial">Serial / Sample #</label>
            <input
              id="insp-serial"
              className="input mono"
              value={inspSerialNo}
              onChange={(e) => setInspSerialNo(e.target.value)}
            />
          </div>
          <div className="field">
            <label htmlFor="insp-inspector">Inspector ID / Name</label>
            <input
              id="insp-inspector"
              className="input"
              required
              value={inspInspectorId}
              onChange={(e) => setInspInspectorId(e.target.value)}
            />
          </div>
          <div className="field">
            <label htmlFor="insp-date">Inspection Date</label>
            <input
              id="insp-date"
              type="date"
              className="input mono"
              value={inspDate}
              onChange={(e) => setInspDate(e.target.value)}
            />
          </div>

          <div style={{ gridColumn: "1 / -1", display: "flex", flexDirection: "column", gap: 8 }}>
            <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center" }}>
              <strong style={{ fontSize: "var(--text-sm)" }}>Physical Measurements</strong>
              <button
                type="button"
                className="btn"
                onClick={() => {
                  const calGauge = gaugeRows.find((g) => g.status !== "Overdue") ?? gaugeRows[0];
                  setInspMeasurements((prev) => [
                    ...prev,
                    {
                      characteristic_id: `B${prev.length + 1}`,
                      label: `Feature ${prev.length + 1}`,
                      nominal: "25.000",
                      tolPlus: "0.025",
                      tolMinus: "0.025",
                      gauge_id: calGauge?.id ?? "",
                      measured_value: "25.000",
                      unit: "mm",
                    },
                  ]);
                }}
              >
                <Plus size={12} />
                <span>Add Row</span>
              </button>
            </div>
            {inspMeasurements.map((m, idx) => {
              const nom = parseDecimal(m.nominal);
              const tp = Math.abs(parseDecimal(m.tolPlus));
              const tm = Math.abs(parseDecimal(m.tolMinus));
              const val = parseDecimal(m.measured_value);
              const inTol = val >= nom - tm && val <= nom + tp;
              const selectedGauge = gaugeRows.find((g) => g.id === m.gauge_id);
              const gaugeOverdue = selectedGauge?.status === "Overdue";
              return (
                <div
                  key={`meas-${idx}`}
                  style={{
                    display: "grid",
                    gridTemplateColumns: "repeat(auto-fit, minmax(110px, 1fr))",
                    gap: 6,
                    alignItems: "center",
                  }}
                >
                  <input
                    className="input mono"
                    value={m.characteristic_id}
                    onChange={(e) =>
                      setInspMeasurements((prev) =>
                        prev.map((r, i) => (i === idx ? { ...r, characteristic_id: e.target.value } : r)),
                      )
                    }
                    aria-label="Characteristic ID"
                  />
                  <span style={{ fontSize: "var(--text-xs)" }}>
                    {m.label} ({m.nominal} +{m.tolPlus}/-{m.tolMinus})
                  </span>
                  <select
                    className="input mono"
                    value={m.gauge_id}
                    onChange={(e) =>
                      setInspMeasurements((prev) =>
                        prev.map((r, i) => (i === idx ? { ...r, gauge_id: e.target.value } : r)),
                      )
                    }
                    aria-label={`Gauge for ${m.characteristic_id}`}
                  >
                    <option value="">Select Gauge…</option>
                    {gaugeRows.map((g) => (
                      <option key={g.id} value={g.id}>
                        {g.id} ({g.status})
                      </option>
                    ))}
                  </select>
                  <input
                    className="input mono num"
                    required
                    value={m.measured_value}
                    onChange={(e) =>
                      setInspMeasurements((prev) =>
                        prev.map((r, i) => (i === idx ? { ...r, measured_value: e.target.value } : r)),
                      )
                    }
                    aria-label={`Measured value for ${m.characteristic_id}`}
                  />
                  <input
                    className="input mono"
                    value={m.unit}
                    onChange={(e) =>
                      setInspMeasurements((prev) =>
                        prev.map((r, i) => (i === idx ? { ...r, unit: e.target.value } : r)),
                      )
                    }
                    aria-label="Measurement unit"
                  />
                  <span
                    className={`badge ${gaugeOverdue || !inTol ? "badge-red" : "badge-green"}`}
                  >
                    {gaugeOverdue ? "CAL DUE" : inTol ? "PASS" : "OOT"}
                  </span>
                </div>
              );
            })}
          </div>
        </form>
      </DrawerModal>

      {/* Drawer 4: Log NCR */}
      <DrawerModal
        open={ncrDrawerOpen}
        onClose={() => setNcrDrawerOpen(false)}
        title="Log Non-Conformance Report (NCR)"
        subtitle={
          showSapCodes
            ? "Quarantines affected stock (SAP 322 / GL 1340), places the linked Work Order on Quality Hold, and queues MRB review."
            : "Quarantines affected stock, places the linked Work Order on Quality Hold, and queues MRB review."
        }
        width="md"
        testId="quality-ncr-drawer"
        footer={
          <div style={{ display: "flex", gap: 8, justifyContent: "flex-end" }}>
            <button type="button" className="btn" onClick={() => setNcrDrawerOpen(false)}>
              Cancel
            </button>
            <button
              type="submit"
              form="quality-ncr-form"
              className="btn btn-primary"
              data-testid="ncr-create-submit-btn"
              disabled={submittingNcr}
            >
              <AlertOctagon size={13} />
              <span>{submittingNcr ? "Saving…" : "Log NCR & Quarantine"}</span>
            </button>
          </div>
        }
      >
        <form id="quality-ncr-form" onSubmit={(e) => void handleCreateNcr(e)} className="form-grid">
          <div className="field">
            <label htmlFor="ncr-wo">Work Order ID (optional)</label>
            <input
              id="ncr-wo"
              list="quality-wo-list"
              className="input mono"
              data-testid="ncr-wo-input"
              value={ncrWoId}
              onChange={(e) => {
                const val = e.target.value;
                setNcrWoId(val);
                const found = liveWorkOrders.find((w) => w.id === val);
                if (found) {
                  setNcrPartId(found.item_id);
                  if (found.plant_id?.trim()) setNcrPlant(found.plant_id.trim());
                }
              }}
            />
          </div>
          <div className="field">
            <label htmlFor="ncr-part">Part ID</label>
            <input
              id="ncr-part"
              className="input mono"
              data-testid="ncr-part-input"
              required
              value={ncrPartId}
              onChange={(e) => setNcrPartId(e.target.value)}
            />
          </div>
          {renderPlantField({
            id: "ncr-plant",
            testId: "ncr-plant-select",
            value: ncrPlant,
            onChange: setNcrPlant,
          })}
          <div className="field">
            <label htmlFor="ncr-severity">Severity</label>
            <select
              id="ncr-severity"
              className="input"
              data-testid="ncr-severity-select"
              value={ncrSeverity}
              onChange={(e) => setNcrSeverity(e.target.value as typeof ncrSeverity)}
            >
              <option value="minor">Minor</option>
              <option value="major">Major</option>
              <option value="critical">Critical</option>
            </select>
          </div>
          <div className="field">
            <label htmlFor="ncr-qty">Affected Quantity</label>
            <input
              id="ncr-qty"
              type="number"
              min={0.0001}
              step="any"
              className="input mono num"
              data-testid="ncr-affected-qty-input"
              required
              value={ncrAffectedQty}
              onChange={(e) => setNcrAffectedQty(e.target.value)}
            />
          </div>
          <div className="field">
            <label htmlFor="ncr-lot">Lot / Heat # (optional)</label>
            <input
              id="ncr-lot"
              className="input mono"
              data-testid="ncr-lot-input"
              placeholder="e.g. HT-6061-2026A"
              value={ncrLotId}
              onChange={(e) => setNcrLotId(e.target.value)}
            />
          </div>
          <div className="field">
            <label htmlFor="ncr-serial">Serial # (optional)</label>
            <input
              id="ncr-serial"
              className="input mono"
              data-testid="ncr-serial-input"
              placeholder="e.g. SN-0014"
              value={ncrSerialNo}
              onChange={(e) => setNcrSerialNo(e.target.value)}
            />
          </div>
          <div className="field">
            <label htmlFor="ncr-unit-cost">Unit Cost Override (optional)</label>
            <input
              id="ncr-unit-cost"
              className="input mono num"
              data-testid="ncr-unit-cost-input"
              placeholder="Auto from item master"
              value={ncrUnitCost}
              onChange={(e) => setNcrUnitCost(e.target.value)}
            />
          </div>
          <div className="field">
            <label htmlFor="ncr-defect-codes">Defect Codes (comma-separated)</label>
            <input
              id="ncr-defect-codes"
              className="input mono"
              data-testid="ncr-defect-codes-input"
              placeholder="e.g. DIM-OOT, SURF-FINISH"
              value={ncrDefectCodes}
              onChange={(e) => setNcrDefectCodes(e.target.value)}
            />
          </div>
          <div className="field" style={{ gridColumn: "1 / -1" }}>
            <label htmlFor="ncr-desc">Non-Conformance Description</label>
            <textarea
              id="ncr-desc"
              className="input"
              data-testid="ncr-description-input"
              rows={3}
              required
              value={ncrDescription}
              onChange={(e) => setNcrDescription(e.target.value)}
              placeholder="Describe out-of-tolerance feature, surface defect, or material discrepancy…"
            />
          </div>
        </form>
      </DrawerModal>

      {/* Drawer 5: MRB Disposition */}
      <DrawerModal
        open={Boolean(mrbNcr)}
        onClose={() => setMrbNcr(null)}
        title={mrbNcr ? `MRB Disposition · ${mrbNcr.ncr_id || mrbNcr.id}` : "MRB Disposition"}
        subtitle={
          mrbNcr
            ? `${mrbNcr.part_id}${mrbNcr.work_order_id ? ` (${mrbNcr.work_order_id})` : ""} · Record official Material Review Board disposition.`
            : undefined
        }
        width="sm"
        testId="mrb-disposition-drawer"
        footer={
          <div style={{ display: "flex", gap: 8, justifyContent: "flex-end" }}>
            <button type="button" className="btn" onClick={() => setMrbNcr(null)}>
              Cancel
            </button>
            <button
              type="submit"
              form="mrb-disposition-form"
              className="btn btn-primary"
              disabled={submittingMrb}
              data-testid="mrb-disposition-submit-btn"
            >
              <Wrench size={13} />
              <span>{submittingMrb ? "Saving…" : "Record MRB Disposition"}</span>
            </button>
          </div>
        }
      >
        <form
          id="mrb-disposition-form"
          onSubmit={(e) => void handleSubmitMrbDisposition(e)}
          className="form-grid"
        >
          {mrbNcr && readRecordPlant(mrbNcr) && (
            <div style={{ gridColumn: "1 / -1", display: "flex", alignItems: "center", gap: 6 }}>
              <span style={{ fontSize: "var(--text-xs)", color: "var(--text-muted)" }}>Plant</span>
              <span
                className="badge badge-neutral mono"
                data-testid="mrb-plant-badge"
                title={formatPlantTitle(readRecordPlant(mrbNcr))}
              >
                {readRecordPlant(mrbNcr)}
              </span>
            </div>
          )}
          <div className="field" style={{ gridColumn: "1 / -1" }}>
            <label htmlFor="mrb-disp-select">Disposition Decision</label>
            <select
              id="mrb-disp-select"
              className="input"
              value={mrbDisposition}
              onChange={(e) => setMrbDisposition(e.target.value as MrbDispositionKind)}
              data-testid="mrb-disposition-select"
            >
              <option value="use_as_is">Use As Is (Concession)</option>
              <option value="rework">Rework</option>
              <option value="scrap">Scrap &amp; Write-Off</option>
              <option value="return_to_vendor">Return to Vendor (RMA)</option>
            </select>
          </div>
          {mrbDisposition === "use_as_is" && (
            <div className="field" style={{ gridColumn: "1 / -1" }}>
              <label htmlFor="mrb-concession-approver">Concession Approver</label>
              <input
                id="mrb-concession-approver"
                className="input"
                value={mrbConcessionApprover}
                onChange={(e) => setMrbConcessionApprover(e.target.value)}
                placeholder="Engineering / Customer approver name"
              />
            </div>
          )}
          {mrbDisposition === "rework" && (
            <div className="field" style={{ gridColumn: "1 / -1" }}>
              <label htmlFor="mrb-rework-routing">Rework Routing ID (optional)</label>
              <input
                id="mrb-rework-routing"
                className="input mono"
                value={mrbReworkRouting}
                onChange={(e) => setMrbReworkRouting(e.target.value)}
                placeholder="RWK-OP-20"
              />
            </div>
          )}
          {mrbDisposition === "return_to_vendor" && (
            <div className="field" style={{ gridColumn: "1 / -1" }}>
              <label htmlFor="mrb-vendor-rma">Vendor RMA Reference (optional)</label>
              <input
                id="mrb-vendor-rma"
                className="input mono"
                value={mrbVendorRma}
                onChange={(e) => setMrbVendorRma(e.target.value)}
                placeholder="RMA-2026-0042"
              />
            </div>
          )}
          <div className="field" style={{ gridColumn: "1 / -1" }}>
            <label htmlFor="mrb-rationale">Engineering &amp; Quality Rationale</label>
            <textarea
              id="mrb-rationale"
              className="input"
              rows={3}
              required
              value={mrbRationale}
              onChange={(e) => setMrbRationale(e.target.value)}
              placeholder="Document technical justification, containment, and disposition impact…"
              data-testid="mrb-rationale-input"
            />
          </div>
        </form>
      </DrawerModal>

      {/* Drawer 6: Create CAPA */}
      <DrawerModal
        open={capaDrawerOpen}
        onClose={() => setCapaDrawerOpen(false)}
        title="Open Corrective & Preventive Action (CAPA)"
        subtitle="Track root cause analysis, containment, action items, effectiveness verification, and linked Engineering ECOs."
        width="lg"
        testId="quality-capa-drawer"
        footer={
          <div style={{ display: "flex", gap: 8, justifyContent: "flex-end" }}>
            <button type="button" className="btn" onClick={() => setCapaDrawerOpen(false)}>
              Cancel
            </button>
            <button
              type="submit"
              form="quality-capa-form"
              className="btn btn-primary"
              disabled={submittingCapa}
              data-testid="capa-create-submit-btn"
            >
              <ShieldCheck size={13} />
              <span>{submittingCapa ? "Opening…" : "Open CAPA"}</span>
            </button>
          </div>
        }
      >
        <form id="quality-capa-form" onSubmit={(e) => void handleCreateCapa(e)} className="form-grid">
          <div className="field">
            <label htmlFor="capa-ncr">Linked NCR (optional)</label>
            <select
              id="capa-ncr"
              className="input mono"
              value={capaNcrId}
              onChange={(e) => {
                const nid = e.target.value;
                setCapaNcrId(nid);
                const linked = nid ? liveNcrs.find((n) => (n.ncr_id || n.id || "") === nid) : undefined;
                const linkedPlant = readRecordPlant(linked);
                if (linkedPlant) {
                  setCapaPlant(linkedPlant);
                } else if (!nid && primaryPlantId) {
                  setCapaPlant(primaryPlantId);
                }
              }}
            >
              <option value="">Standalone CAPA</option>
              {liveNcrs.map((n) => {
                const nid = n.ncr_id || n.id || "";
                const nPlant = readRecordPlant(n);
                return (
                  <option key={nid} value={nid}>
                    {nid} ({n.part_id}{nPlant ? ` · ${nPlant}` : ""})
                  </option>
                );
              })}
            </select>
          </div>
          {renderPlantField({
            id: "capa-plant",
            testId: "capa-plant-select",
            value: capaPlant,
            onChange: setCapaPlant,
          })}
          <div className="field">
            <label htmlFor="capa-owner">CAPA Owner</label>
            <input
              id="capa-owner"
              className="input"
              value={capaOwner}
              onChange={(e) => setCapaOwner(e.target.value)}
            />
          </div>
          <div className="field">
            <label htmlFor="capa-due">Target Due Date</label>
            <input
              id="capa-due"
              type="date"
              className="input mono"
              value={capaDueDate}
              onChange={(e) => setCapaDueDate(e.target.value)}
            />
          </div>
          <div className="field" style={{ gridColumn: "1 / -1" }}>
            <label htmlFor="capa-root-cause">Root Cause Analysis</label>
            <textarea
              id="capa-root-cause"
              className="input"
              rows={2}
              required
              value={capaRootCause}
              onChange={(e) => setCapaRootCause(e.target.value)}
              placeholder="5-Why / Ishikawa root cause findings…"
              data-testid="capa-root-cause-input"
            />
          </div>
          <div className="field" style={{ gridColumn: "1 / -1" }}>
            <label htmlFor="capa-containment">Immediate Containment Action</label>
            <input
              id="capa-containment"
              className="input"
              value={capaContainment}
              onChange={(e) => setCapaContainment(e.target.value)}
              placeholder="Quarantine lot, 100% sort, and hold open work orders"
            />
          </div>
          <div style={{ gridColumn: "1 / -1", display: "flex", flexDirection: "column", gap: 8 }}>
            <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center" }}>
              <strong style={{ fontSize: "var(--text-sm)" }}>Corrective Actions ({capaActions.length})</strong>
              <button
                type="button"
                className="btn"
                onClick={() =>
                  setCapaActions((prev) => [
                    ...prev,
                    {
                      action_id: `CA-${prev.length + 1}`,
                      description: "",
                      owner: capaOwner || "Engineering",
                      due_date: capaDueDate,
                      action_type: "corrective",
                    },
                  ])
                }
              >
                <Plus size={12} />
                <span>Add Corrective Action</span>
              </button>
            </div>
            {capaActions.map((act, idx) => (
              <div
                key={idx}
                style={{ display: "grid", gridTemplateColumns: "82px 1.6fr 120px 128px auto", gap: 6, alignItems: "center" }}
              >
                <input
                  className="input mono"
                  value={act.action_id}
                  onChange={(e) =>
                    setCapaActions((prev) => prev.map((r, i) => (i === idx ? { ...r, action_id: e.target.value } : r)))
                  }
                />
                <input
                  className="input"
                  placeholder="Corrective action step"
                  value={act.description}
                  onChange={(e) =>
                    setCapaActions((prev) =>
                      prev.map((r, i) => (i === idx ? { ...r, description: e.target.value } : r)),
                    )
                  }
                />
                <input
                  className="input"
                  placeholder="Owner"
                  value={act.owner}
                  onChange={(e) =>
                    setCapaActions((prev) => prev.map((r, i) => (i === idx ? { ...r, owner: e.target.value } : r)))
                  }
                />
                <input
                  type="date"
                  className="input mono"
                  value={act.due_date}
                  onChange={(e) =>
                    setCapaActions((prev) => prev.map((r, i) => (i === idx ? { ...r, due_date: e.target.value } : r)))
                  }
                />
                <button
                  type="button"
                  className="btn-icon"
                  disabled={capaActions.length <= 1}
                  onClick={() => setCapaActions((prev) => prev.filter((_, i) => i !== idx))}
                >
                  <Trash2 size={12} />
                </button>
              </div>
            ))}
          </div>

          <div
            style={{
              gridColumn: "1 / -1",
              display: "flex",
              flexDirection: "column",
              gap: 8,
              borderTop: "1px solid var(--border-hairline)",
              paddingTop: 10,
            }}
            data-testid="capa-preventive-actions-section"
          >
            <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center" }}>
              <strong style={{ fontSize: "var(--text-sm)" }}>
                Preventive Actions ({capaPreventiveActions.length})
              </strong>
              <button
                type="button"
                className="btn"
                data-testid="capa-add-preventive-action-btn"
                onClick={() =>
                  setCapaPreventiveActions((prev) => [
                    ...prev,
                    {
                      action_id: `PA-${prev.length + 1}`,
                      description: "",
                      owner: capaOwner || "Quality Lead",
                      due_date: addDaysIso(todayIsoDate(), 21),
                      action_type: "preventive",
                    },
                  ])
                }
              >
                <Plus size={12} />
                <span>Add Preventive Action</span>
              </button>
            </div>
            {capaPreventiveActions.map((act, idx) => (
              <div
                key={`pa-${idx}`}
                style={{ display: "grid", gridTemplateColumns: "82px 1.6fr 120px 128px auto", gap: 6, alignItems: "center" }}
              >
                <input
                  className="input mono"
                  value={act.action_id}
                  onChange={(e) =>
                    setCapaPreventiveActions((prev) =>
                      prev.map((r, i) => (i === idx ? { ...r, action_id: e.target.value } : r)),
                    )
                  }
                />
                <input
                  className="input"
                  placeholder="Systemic preventive action (e.g. poka-yoke fixture, control plan update)"
                  data-testid={`capa-preventive-desc-${idx}`}
                  value={act.description}
                  onChange={(e) =>
                    setCapaPreventiveActions((prev) =>
                      prev.map((r, i) => (i === idx ? { ...r, description: e.target.value } : r)),
                    )
                  }
                />
                <input
                  className="input"
                  placeholder="Owner"
                  value={act.owner}
                  onChange={(e) =>
                    setCapaPreventiveActions((prev) =>
                      prev.map((r, i) => (i === idx ? { ...r, owner: e.target.value } : r)),
                    )
                  }
                />
                <input
                  type="date"
                  className="input mono"
                  value={act.due_date}
                  onChange={(e) =>
                    setCapaPreventiveActions((prev) =>
                      prev.map((r, i) => (i === idx ? { ...r, due_date: e.target.value } : r)),
                    )
                  }
                />
                <button
                  type="button"
                  className="btn-icon"
                  disabled={capaPreventiveActions.length <= 1}
                  onClick={() =>
                    setCapaPreventiveActions((prev) => prev.filter((_, i) => i !== idx))
                  }
                >
                  <Trash2 size={12} />
                </button>
              </div>
            ))}
          </div>
        </form>
      </DrawerModal>

      {/* Drawer 7: Verify & Close CAPA */}
      <DrawerModal
        open={Boolean(verifyCapaTarget)}
        onClose={() => {
          setVerifyCapaTarget(null);
          setVerifyCapaError(null);
        }}
        title={verifyCapaTarget ? `Verify Effectiveness & Close · ${verifyCapaTarget.capa_id || verifyCapaTarget.id}` : "Verify & Close CAPA"}
        subtitle="Record objective effectiveness verification evidence to close this CAPA and any linked NCRs."
        width="sm"
        testId="capa-verify-close-drawer"
        footer={
          <div style={{ display: "flex", gap: 8, justifyContent: "flex-end" }}>
            <button
              type="button"
              className="btn"
              onClick={() => {
                setVerifyCapaTarget(null);
                setVerifyCapaError(null);
              }}
            >
              Cancel
            </button>
            <button
              type="submit"
              form="capa-verify-close-form"
              className="btn btn-primary"
              disabled={submittingVerifyCapa || !canVerifyCloseCapa}
              data-testid="capa-verify-close-submit-btn"
            >
              <CheckCircle2 size={13} />
              <span>{submittingVerifyCapa ? "Verifying…" : "Verify & Close CAPA"}</span>
            </button>
          </div>
        }
      >
        <form id="capa-verify-close-form" onSubmit={(e) => void handleVerifyCloseCapa(e)} className="form-grid">
          {verifyCapaTarget && readRecordPlant(verifyCapaTarget) && (
            <div style={{ gridColumn: "1 / -1", display: "flex", alignItems: "center", gap: 6 }}>
              <span style={{ fontSize: "var(--text-xs)", color: "var(--text-muted)" }}>Plant</span>
              <span
                className="badge badge-neutral mono"
                data-testid="capa-verify-plant-badge"
                title={formatPlantTitle(readRecordPlant(verifyCapaTarget))}
              >
                {readRecordPlant(verifyCapaTarget)}
              </span>
            </div>
          )}
          {verifyCapaError && (
            <div
              className="banner banner-error"
              role="alert"
              data-testid="capa-eco-gate-error"
              style={{ gridColumn: "1 / -1", display: "flex", flexDirection: "column", gap: 8 }}
            >
              <div>
                <strong>Closure Blocked — Linked ECO Not Implemented</strong>
                <div style={{ fontSize: "var(--text-xs)", marginTop: 2 }}>{verifyCapaError}</div>
              </div>
              {verifyCapaTarget?.linked_eco_id && (
                <div>
                  <button
                    type="button"
                    className="btn"
                    onClick={() => {
                      const ecoId = verifyCapaTarget.linked_eco_id!;
                      setVerifyCapaTarget(null);
                      setVerifyCapaError(null);
                      openRecord("eco", ecoId);
                    }}
                  >
                    Open {verifyCapaTarget.linked_eco_id} in Engineering
                  </button>
                </div>
              )}
            </div>
          )}
          <div className="field" style={{ gridColumn: "1 / -1" }}>
            <label htmlFor="capa-verify-method">Verification Method</label>
            <input
              id="capa-verify-method"
              className="input"
              required
              value={verifyMethod}
              onChange={(e) => setVerifyMethod(e.target.value)}
            />
          </div>
          <div className="field" style={{ gridColumn: "1 / -1" }}>
            <label style={{ display: "inline-flex", alignItems: "center", gap: 6, cursor: "pointer" }}>
              <input
                type="checkbox"
                data-testid="capa-verify-effective-checkbox"
                checked={verifyEffective}
                onChange={(e) => setVerifyEffective(e.target.checked)}
              />
              <span>Corrective action verified effective (no recurrence observed)</span>
            </label>
          </div>
          <div className="field" style={{ gridColumn: "1 / -1" }}>
            <label htmlFor="capa-verify-notes">Verification Evidence Notes</label>
            <textarea
              id="capa-verify-notes"
              className="input"
              rows={3}
              value={verifyNotes}
              onChange={(e) => setVerifyNotes(e.target.value)}
              placeholder="Summarize audit results, inspection records, or follow-up measurements…"
              data-testid="capa-verify-notes-input"
            />
          </div>
        </form>
      </DrawerModal>

      {/* Drawer 8: 8D CAPA Disciplines (D1–D8 + Linked ECO) */}
      <DrawerModal
        open={Boolean(capa8dTarget)}
        onClose={() => setCapa8dTarget(null)}
        title={capa8dTarget ? `8D Disciplines · ${capa8dTarget.capa_id || capa8dTarget.id}` : "8D CAPA Disciplines"}
        subtitle="Document D1–D8 problem-solving disciplines and Engineering ECO linkage for 8D PDF sign-off."
        width="lg"
        testId="capa-8d-drawer"
        footer={
          <div style={{ display: "flex", gap: 8, justifyContent: "flex-end" }}>
            <button type="button" className="btn" onClick={() => setCapa8dTarget(null)}>
              Cancel
            </button>
            <button
              type="submit"
              form="capa-8d-form"
              className="btn btn-primary"
              data-testid="capa-8d-save-btn"
              disabled={submittingCapa8d}
            >
              <ShieldCheck size={13} />
              <span>{submittingCapa8d ? "Saving…" : "Save 8D Disciplines"}</span>
            </button>
          </div>
        }
      >
        {capa8dTarget && (
          <div style={{ marginBottom: 14 }}>
            <LinkedIssues
              kind="capa"
              id={capa8dTarget.capa_id || capa8dTarget.id || ""}
              label={capa8dTarget.root_cause}
              onOpenIssue={() => setCapa8dTarget(null)}
              testId="capa-linked-issues"
            />
          </div>
        )}
        <form id="capa-8d-form" onSubmit={(e) => void handleSaveCapa8d(e)} className="form-grid">
          {capa8dTarget && readRecordPlant(capa8dTarget) && (
            <div style={{ gridColumn: "1 / -1", display: "flex", alignItems: "center", gap: 6 }}>
              <span style={{ fontSize: "var(--text-xs)", color: "var(--text-muted)" }}>Plant</span>
              <span
                className="badge badge-neutral mono"
                data-testid="capa-8d-plant-badge"
                title={formatPlantTitle(readRecordPlant(capa8dTarget))}
              >
                {readRecordPlant(capa8dTarget)}
              </span>
            </div>
          )}
          <div className="field" style={{ gridColumn: "1 / -1" }}>
            <label htmlFor="capa-8d-eco">Linked Engineering ECO ID (optional)</label>
            <input
              id="capa-8d-eco"
              className="input mono"
              data-testid="capa-8d-eco-input"
              placeholder="e.g. ECO-2026-0012"
              value={capa8dDraft.linked_eco_id}
              onChange={(e) => setCapa8dDraft((d) => ({ ...d, linked_eco_id: e.target.value }))}
            />
          </div>
          <div className="field" style={{ gridColumn: "1 / -1" }}>
            <label htmlFor="capa-8d-d1">D1 — Cross-Functional Team</label>
            <input
              id="capa-8d-d1"
              className="input"
              data-testid="capa-8d-d1-input"
              placeholder="Quality Lead, Manufacturing Engineer, CNC Lead"
              value={capa8dDraft.d1_team}
              onChange={(e) => setCapa8dDraft((d) => ({ ...d, d1_team: e.target.value }))}
            />
          </div>
          <div className="field" style={{ gridColumn: "1 / -1" }}>
            <label htmlFor="capa-8d-d2">D2 — Problem Statement</label>
            <textarea
              id="capa-8d-d2"
              className="input"
              data-testid="capa-8d-d2-input"
              rows={2}
              value={capa8dDraft.d2_problem_statement}
              onChange={(e) => setCapa8dDraft((d) => ({ ...d, d2_problem_statement: e.target.value }))}
            />
          </div>
          <div className="field" style={{ gridColumn: "1 / -1" }}>
            <label htmlFor="capa-8d-d3">D3 — Interim Containment Action</label>
            <textarea
              id="capa-8d-d3"
              className="input"
              data-testid="capa-8d-d3-input"
              rows={2}
              value={capa8dDraft.d3_containment}
              onChange={(e) => setCapa8dDraft((d) => ({ ...d, d3_containment: e.target.value }))}
            />
          </div>
          <div className="field" style={{ gridColumn: "1 / -1" }}>
            <label htmlFor="capa-8d-d4">D4 — Root Cause Analysis (5-Why / Ishikawa)</label>
            <textarea
              id="capa-8d-d4"
              className="input"
              data-testid="capa-8d-d4-input"
              rows={2}
              value={capa8dDraft.d4_root_cause_method}
              onChange={(e) => setCapa8dDraft((d) => ({ ...d, d4_root_cause_method: e.target.value }))}
            />
          </div>
          <div className="field" style={{ gridColumn: "1 / -1" }}>
            <label htmlFor="capa-8d-d5">D5 — Chosen Permanent Corrective Action</label>
            <textarea
              id="capa-8d-d5"
              className="input"
              data-testid="capa-8d-d5-input"
              rows={2}
              value={capa8dDraft.d5_chosen_corrective_action}
              onChange={(e) =>
                setCapa8dDraft((d) => ({ ...d, d5_chosen_corrective_action: e.target.value }))
              }
            />
          </div>
          <div className="field" style={{ gridColumn: "1 / -1" }}>
            <label htmlFor="capa-8d-d6">D6 — Implementation &amp; Validation Notes</label>
            <textarea
              id="capa-8d-d6"
              className="input"
              data-testid="capa-8d-d6-input"
              rows={2}
              value={capa8dDraft.d6_implementation_notes}
              onChange={(e) =>
                setCapa8dDraft((d) => ({ ...d, d6_implementation_notes: e.target.value }))
              }
            />
          </div>
          <div className="field" style={{ gridColumn: "1 / -1" }}>
            <label htmlFor="capa-8d-d7">D7 — Systemic Preventive Measures</label>
            <textarea
              id="capa-8d-d7"
              className="input"
              data-testid="capa-8d-d7-input"
              rows={2}
              value={capa8dDraft.d7_preventive_measures}
              onChange={(e) =>
                setCapa8dDraft((d) => ({ ...d, d7_preventive_measures: e.target.value }))
              }
            />
          </div>
          <div className="field" style={{ gridColumn: "1 / -1" }}>
            <label htmlFor="capa-8d-d8">D8 — Team Recognition &amp; Closure</label>
            <textarea
              id="capa-8d-d8"
              className="input"
              data-testid="capa-8d-d8-input"
              rows={2}
              value={capa8dDraft.d8_team_recognition}
              onChange={(e) => setCapa8dDraft((d) => ({ ...d, d8_team_recognition: e.target.value }))}
            />
          </div>
        </form>
      </DrawerModal>

      {/* NCR Detail Drawer */}
      <DrawerModal
        open={Boolean(detailNcr)}
        onClose={() => setDetailNcrId(null)}
        title={detailNcr ? `${detailNcr.ncr_id || detailNcr.id} · Non-Conformance Report` : "NCR Detail"}
        subtitle={
          detailNcr
            ? `${detailNcr.part_id}${detailNcr.work_order_id ? ` · WO ${detailNcr.work_order_id}` : ""}${detailNcr.lot_id ? ` · Lot ${detailNcr.lot_id}` : ""}`
            : undefined
        }
        variant="drawer"
        width="md"
        testId="ncr-detail-drawer"
        footer={
          detailNcr ? (
            <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", width: "100%", flexWrap: "wrap", gap: 8 }}>
              <button
                type="button"
                className="btn"
                disabled={downloadingNcrPdfId === (detailNcr.ncr_id || detailNcr.id || "")}
                onClick={() => void handleDownloadNcrReportPdf(detailNcr)}
              >
                <FileCheck2 size={13} />
                <span>Download NCR PDF</span>
              </button>
              <div style={{ display: "flex", gap: 6, flexWrap: "wrap" }}>
                {canManageQuality && !detailNcr.disposition && String(detailNcr.status ?? "open").toLowerCase() !== "closed" && (
                  <button
                    type="button"
                    className="btn btn-primary"
                    onClick={() => {
                      const target = detailNcr;
                      setDetailNcrId(null);
                      openMrbDrawer(target);
                    }}
                  >
                    <span>MRB Disposition</span>
                  </button>
                )}
                <button type="button" className="btn" onClick={() => setDetailNcrId(null)}>
                  Close
                </button>
              </div>
            </div>
          ) : undefined
        }
      >
        {detailNcr && (() => {
          const ncrId = detailNcr.ncr_id || detailNcr.id || "";
          const linkedEco =
            ncrSpawnedEcos[ncrId] ||
            (typeof detailNcr.linked_eco_id === "string" ? detailNcr.linked_eco_id.trim() : "");
          const linkedCapas = liveCapas.filter(
            (c) => c.ncr_id === ncrId || (Array.isArray(c.ncr_ids) && c.ncr_ids.includes(ncrId)),
          );
          const defectCodes = Array.isArray(detailNcr.defect_codes) ? detailNcr.defect_codes : [];
          const quarantineReleased = Boolean(detailNcr.quarantine_released);
          const quarantined =
            Boolean(detailNcr.quarantined_in_stock_ledger) && !quarantineReleased;
          const notInShelfStock =
            !quarantined &&
            !quarantineReleased &&
            (String(detailNcr.quarantine_status ?? "").toLowerCase() === "not_in_stock" ||
              detailNcr.quarantined_in_stock_ledger === false);
          const quarantinedVal =
            detailNcr.quarantined_value !== undefined && detailNcr.quarantined_value !== null
              ? parseDecimal(String(detailNcr.quarantined_value))
              : 0;
          const woStatus = detailNcr.work_order_id ? woStatusById.get(detailNcr.work_order_id) : undefined;
          const woOnHold =
            Boolean(detailNcr.work_order_quality_hold_placed) ||
            (woStatus ?? "").toLowerCase() === "on_hold";
          const detailNcrPlant = readRecordPlant(detailNcr);

          return (
            <div style={{ display: "flex", flexDirection: "column", gap: 14 }}>
              <div style={{ display: "flex", flexWrap: "wrap", gap: 6, alignItems: "center" }}>
                <span
                  className={`badge ${
                    detailNcr.severity === "critical"
                      ? "badge-red"
                      : detailNcr.severity === "major"
                        ? "badge-orange"
                        : "badge-amber"
                  }`}
                >
                  {formatEnumLabel(detailNcr.severity)}
                </span>
                <span className="badge badge-neutral">
                  {detailNcr.disposition
                    ? `MRB: ${formatMrbDispositionLabel(detailNcr.disposition.disposition)}`
                    : formatStatusLabel(detailNcr.status || "open")}
                </span>
                {detailNcrPlant && (
                  <span
                    className="badge badge-neutral mono"
                    data-testid="ncr-detail-plant-badge"
                    title={formatPlantTitle(detailNcrPlant)}
                  >
                    {detailNcrPlant}
                  </span>
                )}
                {quarantined ? (
                  <span className={`badge badge-red${showSapCodes ? " mono" : ""}`}>
                    {showSapCodes ? "SAP 322 · GL 1340" : "Quality Quarantine Hold"}
                    {quarantinedVal > 0 ? ` (${formatMoney(quarantinedVal, detailNcr.currency)})` : ""}
                  </span>
                ) : quarantineReleased ? (
                  <span
                    className="badge badge-neutral"
                    data-testid="ncr-detail-quarantine-released-badge"
                  >
                    Quarantine Released · Dispositioned
                  </span>
                ) : notInShelfStock ? (
                  <span className="badge badge-amber" data-testid="ncr-detail-not-in-stock-badge">
                    {showSapCodes
                      ? "Not in shelf stock · No GL 1340"
                      : "Not in shelf stock · No quarantine transfer"}
                  </span>
                ) : null}
                {woOnHold && <span className="badge badge-amber">WO On Hold</span>}
              </div>

              <div
                style={{
                  display: "grid",
                  gridTemplateColumns: "repeat(2, minmax(0, 1fr))",
                  gap: 10,
                  padding: 10,
                  borderRadius: "var(--radius-sm)",
                  border: "1px solid var(--border-hairline)",
                  background: "var(--bg-panel)",
                  fontSize: "var(--text-xs)",
                }}
              >
                <div>
                  <div style={{ color: "var(--text-muted)" }}>Part ID</div>
                  <RecordLink kind="part" id={detailNcr.part_id} onOpen={() => setDetailNcrId(null)} />
                </div>
                <div>
                  <div style={{ color: "var(--text-muted)" }}>Work Order</div>
                  {detailNcr.work_order_id ? (
                    <RecordLink
                      kind="work_order"
                      id={detailNcr.work_order_id}
                      onOpen={() => setDetailNcrId(null)}
                    />
                  ) : (
                    <div className="mono">—</div>
                  )}
                </div>
                {detailNcrPlant && (
                  <div>
                    <div style={{ color: "var(--text-muted)" }}>Plant</div>
                    <div className="mono">{formatPlantTitle(detailNcrPlant)}</div>
                  </div>
                )}
                <div>
                  <div style={{ color: "var(--text-muted)" }}>Affected Qty</div>
                  <div className="mono">{formatAffectedQty(detailNcr.affected_qty)}</div>
                </div>
                <div>
                  <div style={{ color: "var(--text-muted)" }}>Lot / Serial</div>
                  <div className="mono">
                    {detailNcr.lot_id || "—"}
                    {detailNcr.serial_no ? ` · SN ${detailNcr.serial_no}` : ""}
                  </div>
                </div>
                <div>
                  <div style={{ color: "var(--text-muted)" }}>Opened</div>
                  <div className="mono">
                    {String(detailNcr.opened_at ?? detailNcr.created_at ?? "—").slice(0, 16).replace("T", " ")}
                  </div>
                </div>
                <div>
                  <div style={{ color: "var(--text-muted)" }}>Opened By</div>
                  <div>
                    {formatQualityActor(detailNcr.opened_by_name, detailNcr.opened_by, memberDisplayById)}
                  </div>
                </div>
              </div>

              <div style={{ display: "flex", flexDirection: "column", gap: 6 }}>
                <strong style={{ fontSize: "var(--text-xs)", color: "var(--text-muted)" }}>
                  DESCRIPTION &amp; DEFECT CODES
                </strong>
                <div style={{ fontSize: "var(--text-sm)" }}>{detailNcr.description}</div>
                {defectCodes.length > 0 && (
                  <div style={{ display: "flex", gap: 6, flexWrap: "wrap" }}>
                    {defectCodes.map((code) => (
                      <span key={code} className="badge badge-neutral mono">
                        {code}
                      </span>
                    ))}
                  </div>
                )}
              </div>

              {detailNcr.disposition && (
                <div
                  style={{
                    padding: 10,
                    borderRadius: "var(--radius-sm)",
                    border: "1px solid var(--border-hairline)",
                    background: "var(--bg-panel)",
                    display: "flex",
                    flexDirection: "column",
                    gap: 4,
                    fontSize: "var(--text-xs)",
                  }}
                >
                  <strong>MRB Disposition · {formatMrbDispositionLabel(detailNcr.disposition.disposition)}</strong>
                  {detailNcr.disposition.rationale && (
                    <div style={{ color: "var(--text-secondary)" }}>{detailNcr.disposition.rationale}</div>
                  )}
                </div>
              )}

              <div style={{ display: "flex", flexDirection: "column", gap: 6 }}>
                <strong style={{ fontSize: "var(--text-xs)", color: "var(--text-muted)" }}>
                  ENGINEERING &amp; CAPA LINKS
                </strong>
                <div style={{ display: "flex", gap: 10, flexWrap: "wrap", alignItems: "center" }}>
                  {linkedEco ? (
                    <RecordLink kind="eco" id={linkedEco} onOpen={() => setDetailNcrId(null)} />
                  ) : canManageQuality ? (
                    <button
                      type="button"
                      className="btn"
                      disabled={busyNcrId === ncrId}
                      onClick={() => void handleSpawnEcoFromNcr(detailNcr)}
                    >
                      <span>{busyNcrId === ncrId ? "Spawning ECO…" : "Spawn Engineering ECO"}</span>
                    </button>
                  ) : null}
                  {linkedCapas.map((c) => {
                    const cid = c.capa_id || c.id || "";
                    return <RecordLink key={cid} kind="capa" id={cid} onOpen={() => setDetailNcrId(null)} />;
                  })}
                  {canManageQuality && (
                    <button
                      type="button"
                      className="btn"
                      onClick={() => {
                        setDetailNcrId(null);
                        openCapaDrawer(ncrId);
                      }}
                    >
                      <Plus size={12} />
                      <span>Open CAPA</span>
                    </button>
                  )}
                </div>
              </div>

              <LinkedIssues
                kind="ncr"
                id={ncrId}
                label={detailNcr.description}
                onOpenIssue={() => setDetailNcrId(null)}
                testId="ncr-linked-issues"
              />
            </div>
          );
        })()}
      </DrawerModal>
      {/* Standalone CAPA -> Spawn Engineering ECO Part ID Modal */}
      <DrawerModal
        open={Boolean(spawnEcoCapaTarget)}
        onClose={() => {
          setSpawnEcoCapaTarget(null);
          setSpawnEcoPartId("");
        }}
        title={
          spawnEcoCapaTarget
            ? `Spawn Engineering ECO · ${spawnEcoCapaTarget.capa_id || spawnEcoCapaTarget.id || "CAPA"}`
            : "Spawn Engineering ECO"
        }
        subtitle="This CAPA has no linked NCR part. Enter the target part ID for the new Engineering ECO."
        variant="modal"
        width="sm"
        testId="capa-spawn-eco-part-modal"
        footer={
          <div style={{ display: "flex", justifyContent: "flex-end", gap: 8 }}>
            <button
              type="button"
              className="btn"
              onClick={() => {
                setSpawnEcoCapaTarget(null);
                setSpawnEcoPartId("");
              }}
            >
              Cancel
            </button>
            <button
              type="submit"
              form="capa-spawn-eco-part-form"
              className="btn btn-primary"
              disabled={
                !spawnEcoPartId.trim() ||
                busyCapaId === (spawnEcoCapaTarget?.capa_id || spawnEcoCapaTarget?.id || "")
              }
              data-testid="capa-spawn-eco-submit-btn"
            >
              <span>
                {busyCapaId === (spawnEcoCapaTarget?.capa_id || spawnEcoCapaTarget?.id || "")
                  ? "Spawning ECO…"
                  : "Spawn Engineering ECO"}
              </span>
            </button>
          </div>
        }
      >
        <form
          id="capa-spawn-eco-part-form"
          onSubmit={(e) => void handleSubmitSpawnEcoPartModal(e)}
          style={{ display: "flex", flexDirection: "column", gap: 10 }}
        >
          <div className="field">
            <label htmlFor="capa-spawn-eco-part-input">Target Part ID</label>
            <input
              id="capa-spawn-eco-part-input"
              className="input mono"
              required
              autoFocus
              list="capa-spawn-eco-part-options"
              placeholder="e.g. PRT-HOUSING-01"
              value={spawnEcoPartId}
              onChange={(e) => setSpawnEcoPartId(e.target.value)}
              data-testid="capa-spawn-eco-part-input"
            />
            <datalist id="capa-spawn-eco-part-options">
              {spawnEcoPartOptions.map((pid) => (
                <option key={pid} value={pid} />
              ))}
            </datalist>
          </div>
        </form>
      </DrawerModal>
    </>
  );
}
