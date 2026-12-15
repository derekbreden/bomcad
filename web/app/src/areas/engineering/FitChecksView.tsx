import { useEffect, useMemo, useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import {
  CheckCircle2,
  History,
  Play,
  Plus,
  Ruler,
  ScanSearch,
  ShieldAlert,
  ShieldCheck,
  Upload,
} from "lucide-react";
import { bomcadApi } from "../../api/client";
import { useQueryErrorToast } from "../../api/useQueryErrorToast";
import { isLocalDirectCadFormat, requiresServerCadConversion } from "../../components/BomcadViewer3D";
import { DrawerModal } from "../../components/DrawerModal";
import { RecordLink } from "../../components/RecordLink";
import { RowActionMenu } from "../../components/RowActionMenu";
import { DEMO_ENGINEERING_PARTS } from "../../data/demoWorkspace";
import { arrayBufferToBase64, countOf, formatDualLength } from "../../lib/format";
import { useAppState, useCapabilities } from "../../state/AppStateContext";
import type {
  CadClashPairDto,
  CadClashScanResponse,
  CadFitRuleDto,
  CadFitRunDto,
  ItemRecord,
  RunCadFitRulesResponse,
  TenantFileMeta,
} from "../../types/domain";

function extractSolidNamesFromMeshBuffer(buffer: ArrayBuffer): string[] {
  if (buffer.byteLength < 6) return [];
  const bytes = new Uint8Array(buffer);
  const view = new DataView(buffer);
  const headLen = view.getUint32(0, true);
  if (headLen < 2 || 4 + headLen > bytes.byteLength || bytes[4] !== 0x7b) return [];
  try {
    const jsonText = new TextDecoder("utf-8").decode(bytes.subarray(4, 4 + headLen));
    const head = JSON.parse(jsonText) as { meshes?: Array<{ name?: unknown }> };
    if (!Array.isArray(head.meshes)) return [];
    const seen = new Set<string>();
    const names: string[] = [];
    for (const m of head.meshes) {
      const name = typeof m?.name === "string" ? m.name.trim() : "";
      if (name && !seen.has(name)) {
        seen.add(name);
        names.push(name);
      }
    }
    return names;
  } catch {
    return [];
  }
}

interface FitCheckPair {
  id: string;
  movingPart: string;
  fixedPart: string;
  status: "interference" | "tight" | "in_range" | "unmeasured";
  seatedGapMm: number;
  apartGapMm: number;
  interferenceMm3?: number;
  targetRangeMm: [number, number];
  pullFrees?: boolean;
  pullClearMm?: number;
  fileId?: string;
  sentence: string;
  rawVerdict?: string;
}

const OFFLINE_FIT_PAIRS: FitCheckPair[] = [
  {
    id: "FIT-001",
    movingPart: "PRT-SHF-405 (Drive Spindle Shaft)",
    fixedPart: "PRT-MNT-401 (Pump Housing Manifold)",
    status: "interference",
    seatedGapMm: -0.04,
    apartGapMm: 0.42,
    interferenceMm3: 14.2,
    targetRangeMm: [0.05, 0.15],
    sentence: "The shaft shoulder overlaps the housing bore by 0.04 mm when seated (ECO-2026-09 pending).",
  },
  {
    id: "FIT-002",
    movingPart: "PRT-CVR-402 (Bearing Seal Cover)",
    fixedPart: "PRT-MNT-401 (Pump Housing Manifold)",
    status: "tight",
    seatedGapMm: 0.12,
    apartGapMm: 1.85,
    interferenceMm3: 0,
    targetRangeMm: [0.2, 0.5],
    sentence: "The seal cover pilot edge sits 0.08 mm closer than the gasket needs.",
  },
  {
    id: "FIT-003",
    movingPart: "PRT-BRG-6004 (Deep-Groove Bearing)",
    fixedPart: "PRT-MNT-401 (Pump Housing Manifold)",
    status: "in_range",
    seatedGapMm: 0.08,
    apartGapMm: 2.1,
    interferenceMm3: 0,
    targetRangeMm: [0.03, 0.12],
    sentence: "The bearing slides into its bore with an H7/g6 slip fit.",
  },
];

function statusPriority(s: FitCheckPair["status"]): number {
  if (s === "interference") return 0;
  if (s === "tight") return 1;
  if (s === "unmeasured") return 2;
  return 3;
}

const FIT_STATUS: Record<FitCheckPair["status"], { cls: string; label: string }> = {
  interference: { cls: "err", label: "Overlap" },
  tight: { cls: "warn", label: "Tight" },
  in_range: { cls: "ok", label: "Clear" },
  unmeasured: { cls: "neutral", label: "Not measured" },
};

/** Clashes first, then tight pairs, then the ones that clear. */
function clashRank(pair: CadClashPairDto): number {
  if (pair.clash || pair.status === "clash") return 0;
  return pair.status === "tight" ? 1 : 2;
}

function parseLiveFitResponse(
  res: Record<string, unknown>,
  req: { partA: string; partB: string; minClearanceMm: number; fileId?: string },
  index: number,
): FitCheckPair {
  const report = (
    res.report && typeof res.report === "object"
      ? res.report
      : res.fit && typeof res.fit === "object"
        ? res.fit
        : res
  ) as Record<string, unknown>;

  const leastObj =
    report.least && typeof report.least === "object"
      ? (report.least as Record<string, unknown>)
      : null;
  const pullObj =
    report.pull && typeof report.pull === "object"
      ? (report.pull as Record<string, unknown>)
      : null;

  const rawGap =
    leastObj?.mm ??
    report.least_clearance_mm ??
    report.min_clearance_measured_mm ??
    report.clearance_mm ??
    report.gap_mm ??
    res.clearance_mm ??
    res.gap_mm;
  const gapMm = typeof rawGap === "number" && Number.isFinite(rawGap) ? rawGap : Number(rawGap ?? 0);

  const rawOverlap =
    report.interference_mm3 ?? report.overlap_mm3 ?? res.interference_mm3 ?? res.overlap_mm3;
  const interferenceMm3 =
    typeof rawOverlap === "number" && Number.isFinite(rawOverlap)
      ? rawOverlap
      : rawOverlap !== undefined && rawOverlap !== null
        ? Number(rawOverlap)
        : undefined;

  const rawState = String(
    report.state ?? report.verdict ?? report.status ?? res.state ?? res.status ?? "",
  )
    .trim()
    .toLowerCase();
  const passedFlag =
    typeof report.passed === "boolean"
      ? report.passed
      : typeof res.passed === "boolean"
        ? res.passed
        : undefined;

  let status: FitCheckPair["status"];
  if (
    rawState === "cuts" ||
    rawState === "interference" ||
    rawState === "overlap" ||
    rawState === "fail" ||
    gapMm < 0 ||
    (interferenceMm3 !== undefined && interferenceMm3 > 0.001)
  ) {
    status = "interference";
  } else if (rawState === "tight" || (passedFlag === false && gapMm >= 0)) {
    status = "tight";
  } else if (rawState === "unmeasured") {
    status = "unmeasured";
  } else if (
    rawState === "fits" ||
    rawState === "in_range" ||
    rawState === "pass" ||
    rawState === "clear" ||
    rawState === "loose" ||
    passedFlag === true
  ) {
    status = gapMm < req.minClearanceMm ? "tight" : "in_range";
  } else {
    status = gapMm < 0 ? "interference" : gapMm < req.minClearanceMm ? "tight" : "in_range";
  }

  const meantArr = Array.isArray(report.meant) ? (report.meant as number[]) : null;
  const targetLo =
    meantArr && Number.isFinite(Number(meantArr[0])) ? Number(meantArr[0]) : req.minClearanceMm;
  const targetHi =
    meantArr && Number.isFinite(Number(meantArr[1]))
      ? Number(meantArr[1])
      : Math.max(req.minClearanceMm * 3, req.minClearanceMm + 0.5);

  const pullClear =
    pullObj && typeof pullObj.clear_mm === "number" && Number.isFinite(pullObj.clear_mm)
      ? pullObj.clear_mm
      : undefined;
  const apartGapMm = pullClear !== undefined ? Math.max(gapMm + pullClear, pullClear) : gapMm + 2.0;

  const reasons = Array.isArray(report.reasons)
    ? (report.reasons as unknown[]).map(String).filter((s) => s.trim().length > 0)
    : [];
  const summaryText =
    typeof report.summary === "string" && report.summary.trim().length > 0
      ? report.summary.trim()
      : typeof res.summary === "string" && res.summary.trim().length > 0
        ? res.summary.trim()
        : reasons.length > 0
          ? reasons.join(" ")
          : status === "interference"
            ? `${req.partA} overlaps ${req.partB}${
                interferenceMm3 !== undefined && interferenceMm3 > 0 ? ` by ${interferenceMm3.toFixed(2)} mm³` : ""
              }.`
            : status === "tight"
              ? `${req.partA} sits ${gapMm.toFixed(3)} mm from ${req.partB}; it needs ${targetLo.toFixed(2)} mm.`
              : `${req.partA} clears ${req.partB} by ${gapMm.toFixed(3)} mm.`;

  return {
    id: `FIT-LIVE-${String(index).padStart(3, "0")}`,
    movingPart: req.partA,
    fixedPart: req.partB,
    status,
    seatedGapMm: Number.isFinite(gapMm) ? gapMm : 0,
    apartGapMm: Number.isFinite(apartGapMm) ? apartGapMm : 0,
    interferenceMm3,
    targetRangeMm: [targetLo, targetHi],
    pullFrees: pullObj && typeof pullObj.frees === "boolean" ? pullObj.frees : undefined,
    pullClearMm: pullClear,
    fileId: req.fileId,
    sentence: summaryText,
    rawVerdict: rawState || undefined,
  };
}

export function FitChecksView() {
  const queryClient = useQueryClient();
  const caps = useCapabilities();
  const {
    activeTenant,
    activeTenantObj,
    isLiveServerConnected,
    liveAuthenticated,
    selectedPartId: ctxSelectedPartId,
    selectedCadFileId: ctxSelectedCadFileId,
    setSelectedCadFileId: setCtxSelectedCadFileId,
    unitDisplay,
    inspect,
    pushToast,
    reportApiError,
  } = useAppState();
  const canEditEng = !isLiveServerConnected || caps.can_edit_engineering_master;
  const canRunChecks =
    !isLiveServerConnected ||
    caps.can_edit_engineering_master ||
    caps.can_manage_quality ||
    caps.can_write_draft;
  const activeCompany = activeTenantObj?.companies?.[0] ?? "US01";
  const [pose, setPose] = useState<"seated" | "apart">("seated");
  const [selectedId, setSelectedId] = useState<string>(OFFLINE_FIT_PAIRS[0].id);

  // Live clearance fit check form & results
  const [partA, setPartA] = useState("");
  const [partB, setPartB] = useState("");
  const [minClearanceMm, setMinClearanceMm] = useState("0.15");
  const [selectedFileId, setSelectedFileId] = useState("");
  const [targetPartId, setTargetPartId] = useState(() => ctxSelectedPartId || "");
  const [runningFit, setRunningFit] = useState(false);
  const [runningClashScan, setRunningClashScan] = useState(false);
  const [runningFitRules, setRunningFitRules] = useState(false);
  const [uploadingModel, setUploadingModel] = useState(false);
  const [runnerOpen, setRunnerOpen] = useState(false);
  const [showClearPairs, setShowClearPairs] = useState(false);
  const [liveResults, setLiveResults] = useState<FitCheckPair[]>([]);
  const [clashScanResult, setClashScanResult] = useState<CadClashScanResponse | null>(null);
  const [rulesRunResult, setRulesRunResult] = useState<RunCadFitRulesResponse | null>(null);

  // Saved Fit Rule Drawer state
  const [ruleDrawerOpen, setRuleDrawerOpen] = useState(false);
  const [editingRuleId, setEditingRuleId] = useState<string | null>(null);
  const [ruleName, setRuleName] = useState("");
  const [rulePartId, setRulePartId] = useState("");
  const [ruleSolidA, setRuleSolidA] = useState("");
  const [ruleSolidB, setRuleSolidB] = useState("");
  const [ruleMinMm, setRuleMinMm] = useState("0.15");
  const [ruleMaxMm, setRuleMaxMm] = useState("");
  const [ruleGateEco, setRuleGateEco] = useState(true);
  const [savingRule, setSavingRule] = useState(false);
  const [deletingRuleId, setDeletingRuleId] = useState<string | null>(null);

  const itemsQuery = useQuery({
    queryKey: ["master", activeTenant, "items"],
    queryFn: () => bomcadApi.listMaster<ItemRecord>(activeTenant, "items", { include_archived: false }),
    enabled: liveAuthenticated,
    retry: false,
  });
  useQueryErrorToast("parts", itemsQuery.error, liveAuthenticated);

  const filesQuery = useQuery({
    queryKey: ["tenant-files", activeTenant],
    queryFn: () => bomcadApi.listTenantFiles(activeTenant),
    enabled: liveAuthenticated,
    retry: false,
  });

  const fitRulesQuery = useQuery({
    queryKey: ["cad-fit-rules", activeTenant],
    queryFn: () => bomcadApi.listCadFitRules(activeTenant, { company: activeCompany }),
    enabled: liveAuthenticated,
    retry: false,
  });

  const fitRunsQuery = useQuery({
    queryKey: ["cad-fit-runs", activeTenant],
    queryFn: () => bomcadApi.listCadFitRuns(activeTenant, { company: activeCompany }),
    enabled: liveAuthenticated,
    retry: false,
  });

  const membersQuery = useQuery({
    queryKey: ["tenant-members", activeTenant],
    queryFn: () => bomcadApi.listTenantMembers(activeTenant),
    enabled: liveAuthenticated && (fitRunsQuery.data?.runs?.length ?? 0) > 0,
    retry: false,
  });
  const memberName = (id: string | null | undefined): string => {
    const key = (id ?? "").trim().toLowerCase();
    if (!key) return "—";
    const m = (membersQuery.data?.members ?? []).find(
      (x) => x.user_id?.trim().toLowerCase() === key || x.email?.trim().toLowerCase() === key,
    );
    return (m?.display_name || m?.email || id || "—").trim();
  };

  const savedFitRules: CadFitRuleDto[] = fitRulesQuery.data?.rules ?? [];
  const fitRunHistory: CadFitRunDto[] = fitRunsQuery.data?.runs ?? [];

  const liveItems = useMemo<ItemRecord[]>(
    () => (itemsQuery.data?.items ?? []).filter((i) => !i.archived).map((i) => i.data),
    [itemsQuery.data],
  );
  const vaultFiles = useMemo<TenantFileMeta[]>(
    () =>
      (filesQuery.data?.files ?? []).filter(
        (f) => (f.linked_entity_kind ?? "").trim().toLowerCase() !== "configurator_quote",
      ),
    [filesQuery.data],
  );
  const liveCadFiles = useMemo<TenantFileMeta[]>(
    () =>
      vaultFiles.filter(
        (f) => isLocalDirectCadFormat(f.filename) || requiresServerCadConversion(f.filename),
      ),
    [vaultFiles],
  );

  const normalizeDigest = (raw: unknown): string => {
    if (typeof raw !== "string") return "";
    return raw.trim().toLowerCase().replace(/^sha256:/, "");
  };

  const findVerifiedVaultFileForItem = (it: ItemRecord): TenantFileMeta | null => {
    const digest = normalizeDigest(it.cad_digest);
    if (!digest) return null;
    const partLower = it.id.trim().toLowerCase();
    const cadFileRef = typeof it.cad_file === "string" ? it.cad_file.trim().toLowerCase() : "";
    for (const f of vaultFiles) {
      const fDigest = normalizeDigest(
        f.sha256 || (f as TenantFileMeta & { digest?: string }).digest,
      );
      if (!fDigest || fDigest !== digest) continue;
      const linked = (f.linked_entity_id ?? "").trim().toLowerCase();
      if (
        !linked ||
        linked === partLower ||
        (cadFileRef &&
          (f.file_id.trim().toLowerCase() === cadFileRef ||
            f.filename.trim().toLowerCase() === cadFileRef))
      ) {
        return f;
      }
    }
    return null;
  };

  // Extract actual solid names from the selected CAD model's converted `.mesh` header
  const solidsQuery = useQuery({
    queryKey: ["cad-model-solids", activeTenant, selectedFileId],
    queryFn: async () => {
      const buf = await bomcadApi.fetchBinary(bomcadApi.getCadModelUrl(activeTenant, selectedFileId));
      return extractSolidNamesFromMeshBuffer(buf);
    },
    enabled: liveAuthenticated && Boolean(selectedFileId),
    retry: false,
    staleTime: 5 * 60_000,
  });

  const solidNames = useMemo<string[]>(() => solidsQuery.data ?? [], [solidsQuery.data]);

  // Reset live results when switching tenants
  useEffect(() => {
    setLiveResults([]);
    setClashScanResult(null);
    setRulesRunResult(null);
    setSelectedFileId("");
    setPartA("");
    setPartB("");
    setTargetPartId(ctxSelectedPartId || "");
  }, [activeTenant, ctxSelectedPartId]);

  useEffect(() => {
    if (!targetPartId && liveItems.length > 0) {
      setTargetPartId(ctxSelectedPartId || liveItems[0].id);
    }
  }, [ctxSelectedPartId, liveItems, targetPartId]);

  // Auto-select uploaded CAD file (preferring context selectedCadFileId) to prevent empty-scene 422s
  useEffect(() => {
    if (!liveAuthenticated || liveCadFiles.length === 0) return;
    if (selectedFileId && liveCadFiles.some((f) => f.file_id === selectedFileId)) return;
    const preferred =
      (ctxSelectedCadFileId ? liveCadFiles.find((f) => f.file_id === ctxSelectedCadFileId) : undefined) ??
      liveCadFiles[0];
    if (preferred) {
      setSelectedFileId(preferred.file_id);
      if (ctxSelectedCadFileId !== preferred.file_id) {
        setCtxSelectedCadFileId(preferred.file_id);
      }
    }
  }, [ctxSelectedCadFileId, liveAuthenticated, liveCadFiles, selectedFileId, setCtxSelectedCadFileId]);

  // Auto-fill real solid names whenever a CAD model's solids load
  useEffect(() => {
    if (!liveAuthenticated) return;
    if (solidNames.length >= 2) {
      setPartA((prev) => (solidNames.includes(prev) ? prev : solidNames[0]));
      setPartB((prev) =>
        solidNames.includes(prev) && prev !== solidNames[0] ? prev : solidNames[1],
      );
      return;
    }
    if (solidNames.length === 1) {
      setPartA((prev) => (prev && solidNames.includes(prev) ? prev : solidNames[0]));
      return;
    }
    if (!partA && liveItems.length > 0) {
      setPartA(liveItems[0].id);
    }
    if (!partB && liveItems.length > 1) {
      setPartB(liveItems[1].id);
    }
  }, [liveAuthenticated, liveItems, partA, partB, solidNames]);

  const scanPartId =
    (liveCadFiles.find((f) => f.file_id === selectedFileId)?.linked_entity_id ?? "").trim() || targetPartId.trim();

  const displayedPairs = useMemo<FitCheckPair[]>(() => {
    if (!isLiveServerConnected) return OFFLINE_FIT_PAIRS;
    return [...liveResults].sort((a, b) => statusPriority(a.status) - statusPriority(b.status));
  }, [isLiveServerConnected, liveResults]);

  const selectPair = (pair: FitCheckPair) => {
    setSelectedId(pair.id);
    const gap = pose === "seated" ? pair.seatedGapMm : pair.apartGapMm;
    inspect({
      id: pair.id,
      kind: "Fit Clearance Check",
      area: "engineering",
      title: `${pair.movingPart.split(" ")[0]} ↔ ${pair.fixedPart.split(" ")[0]}`,
      status: {
        label:
          pair.status === "in_range"
            ? "In Range"
            : pair.status === "tight"
              ? "Tight"
              : pair.status === "unmeasured"
                ? "Unmeasured"
                : "Interference",
        tone:
          pair.status === "in_range"
            ? "green"
            : pair.status === "tight"
              ? "orange"
              : pair.status === "unmeasured"
                ? "neutral"
                : "red",
      },
      deepLink: `bomcad://${activeTenant}/engineering/fit/${pair.id}`,
      sections: [
        {
          title: "Clearance Readout",
          items: [
            { label: "Moving Side (Part A)", value: pair.movingPart },
            { label: "Fixed Side (Part B)", value: pair.fixedPart },
            {
              label: `Gap (${pose})`,
              value: formatDualLength(gap, unitDisplay),
              mono: true,
              tone: gap < 0 ? "red" : "green",
            },
            {
              label: "Target Window",
              value: `${pair.targetRangeMm[0].toFixed(2)} – ${pair.targetRangeMm[1].toFixed(2)} mm`,
              mono: true,
            },
            ...(pair.interferenceMm3 !== undefined
              ? [
                  {
                    label: "Overlap Volume",
                    value: `${pair.interferenceMm3.toFixed(3)} mm³`,
                    mono: true,
                    tone: pair.interferenceMm3 > 0 ? ("red" as const) : ("green" as const),
                  },
                ]
              : []),
            ...(pair.pullClearMm !== undefined
              ? [
                  {
                    label: "Pull Disassembly",
                    value: `${pair.pullClearMm.toFixed(2)} mm (${pair.pullFrees ? "Frees cleanly" : "Captive"})`,
                    mono: true,
                  },
                ]
              : []),
            ...(pair.fileId ? [{ label: "Source Model", value: pair.fileId, mono: true }] : []),
          ],
        },
      ],
    });
  };

  const handleUploadAssembly = async (file: File | null) => {
    if (!file) return;
    if (isLiveServerConnected && !liveAuthenticated) {
      pushToast({
        tone: "info",
        title: "Sign in required",
        detail: "Sign in to upload a 3D assembly for clearance checking.",
      });
      return;
    }
    setUploadingModel(true);
    try {
      const buffer = await file.arrayBuffer();
      const uploaded = await bomcadApi.uploadTenantFile(activeTenant, {
        filename: file.name,
        mime_type: file.type || "application/octet-stream",
        content_base64: arrayBufferToBase64(buffer),
      });
      await queryClient.invalidateQueries({ queryKey: ["tenant-files", activeTenant] });
      setSelectedFileId(uploaded.file_id);
      setCtxSelectedCadFileId(uploaded.file_id);
      pushToast({ tone: "ok", title: `Uploaded ${uploaded.filename}` });
    } catch (err) {
      reportApiError(`Upload ${file.name}`, err);
    } finally {
      setUploadingModel(false);
    }
  };

  const handleRunLiveFit = async () => {
    if (isLiveServerConnected && !liveAuthenticated) {
      pushToast({
        tone: "info",
        title: "Sign in required",
        detail: "Sign in to run 3D clearance fit checks.",
      });
      return;
    }
    const a = partA.trim();
    const b = partB.trim();
    if (!selectedFileId || !a || !b) return;
    const minCl = Number(minClearanceMm);
    const minClSafe = Number.isFinite(minCl) ? minCl : 0.15;

    setRunningFit(true);
    try {
      const res = await bomcadApi.postCadFit(activeTenant, {
        file_id: selectedFileId,
        part_a: a,
        part_b: b,
        min_clearance_mm: minClSafe,
      });
      const parsed = parseLiveFitResponse(
        res,
        {
          partA: a,
          partB: b,
          minClearanceMm: minClSafe,
          fileId: selectedFileId || undefined,
        },
        liveResults.length + 1,
      );
      setLiveResults((prev) => [parsed, ...prev]);
      selectPair(parsed);
    } catch (err) {
      reportApiError("Check pair", err);
    } finally {
      setRunningFit(false);
    }
  };

  const handleRunClashScan = async () => {
    if (isLiveServerConnected && !liveAuthenticated) {
      pushToast({
        tone: "info",
        title: "Sign in required",
        detail: "Sign in to run an all-pairs assembly clash scan.",
      });
      return;
    }
    if (!selectedFileId) return;
    const threshold = Number(minClearanceMm);
    const thresholdSafe = Number.isFinite(threshold) && threshold >= 0 ? threshold : 0.15;
    setRunningClashScan(true);
    try {
      const res = await bomcadApi.runCadClashScan(activeTenant, {
        company: activeCompany,
        file_id: selectedFileId,
        part_id: scanPartId || undefined,
        clearance_threshold_mm: thresholdSafe,
      });
      setClashScanResult(res);
      setShowClearPairs(false);
      await queryClient.invalidateQueries({ queryKey: ["cad-fit-runs", activeTenant] });
    } catch (err) {
      reportApiError("Scan for clashes", err);
    } finally {
      setRunningClashScan(false);
    }
  };

  const openSaveRuleDrawer = (prefill?: {
    rule?: CadFitRuleDto;
    solidA?: string;
    solidB?: string;
  }) => {
    if (prefill?.rule) {
      const r = prefill.rule;
      setEditingRuleId(r.rule_id);
      setRuleName(r.name);
      setRulePartId(r.part_id);
      setRuleSolidA(r.solid_a);
      setRuleSolidB(r.solid_b);
      setRuleMinMm(String(r.min_clearance_mm));
      setRuleMaxMm(r.max_clearance_mm !== null && r.max_clearance_mm !== undefined ? String(r.max_clearance_mm) : "");
      setRuleGateEco(Boolean(r.gate_eco));
    } else {
      const sA = prefill?.solidA ?? partA ?? solidNames[0] ?? "";
      const sB = prefill?.solidB ?? partB ?? solidNames[1] ?? "";
      setEditingRuleId(null);
      setRuleName(sA && sB ? `${sA} ↔ ${sB} Clearance` : "");
      setRulePartId(targetPartId || liveItems[0]?.id || "");
      setRuleSolidA(sA);
      setRuleSolidB(sB);
      setRuleMinMm(minClearanceMm || "0.15");
      setRuleMaxMm("");
      setRuleGateEco(true);
    }
    setRuleDrawerOpen(true);
  };

  const handleSaveFitRule = async (e: React.FormEvent) => {
    e.preventDefault();
    const minVal = Number(ruleMinMm);
    const maxVal = ruleMaxMm.trim() ? Number(ruleMaxMm) : null;
    if (!ruleName.trim() || !rulePartId.trim() || !ruleSolidA.trim() || !ruleSolidB.trim()) {
      pushToast({ tone: "warn", title: "Give the rule a name, a part and two solids" });
      return;
    }
    if (!Number.isFinite(minVal)) {
      pushToast({ tone: "warn", title: "Enter the smallest gap in mm" });
      return;
    }
    setSavingRule(true);
    try {
      await bomcadApi.upsertCadFitRule(activeTenant, {
        company: activeCompany,
        rule_id: editingRuleId || undefined,
        part_id: rulePartId.trim(),
        name: ruleName.trim(),
        solid_a: ruleSolidA.trim(),
        solid_b: ruleSolidB.trim(),
        min_clearance_mm: minVal,
        max_clearance_mm: maxVal !== null && Number.isFinite(maxVal) ? maxVal : null,
        gate_eco: ruleGateEco,
      });
      await queryClient.invalidateQueries({ queryKey: ["cad-fit-rules", activeTenant] });
      setRuleDrawerOpen(false);
      pushToast({ tone: "ok", title: `Saved fit rule ${ruleName.trim()}` });
    } catch (err) {
      reportApiError("Save fit rule", err);
    } finally {
      setSavingRule(false);
    }
  };

  const handleDeleteFitRule = async (rule: CadFitRuleDto) => {
    setDeletingRuleId(rule.rule_id);
    try {
      await bomcadApi.deleteCadFitRule(activeTenant, rule.rule_id, activeCompany);
      await queryClient.invalidateQueries({ queryKey: ["cad-fit-rules", activeTenant] });
      pushToast({ tone: "ok", title: `Deleted fit rule ${rule.name}` });
    } catch (err) {
      reportApiError("Delete fit rule", err);
    } finally {
      setDeletingRuleId(null);
    }
  };

  const handleRunAllFitRules = async () => {
    if (!selectedFileId || savedFitRules.length === 0) return;
    setRunningFitRules(true);
    try {
      const res = await bomcadApi.runCadFitRules(activeTenant, {
        company: activeCompany,
        file_id: selectedFileId,
        rule_ids: savedFitRules.map((r) => r.rule_id),
      });
      setRulesRunResult(res);
      await queryClient.invalidateQueries({ queryKey: ["cad-fit-runs", activeTenant] });
    } catch (err) {
      reportApiError("Check all rules", err);
    } finally {
      setRunningFitRules(false);
    }
  };

  const inspectClashPair = (pair: CadClashPairDto) => {
    const isClash = pair.clash || pair.status === "clash";
    const isTight = !isClash && pair.status === "tight";
    inspect({
      id: `CLASH:${pair.solid_a}:${pair.solid_b}`,
      kind: "All-Pairs Clash Check",
      area: "engineering",
      title: `${pair.solid_a} ↔ ${pair.solid_b}`,
      status: {
        label: isClash ? "Clash" : isTight ? "Tight" : "Pass",
        tone: isClash ? "red" : isTight ? "orange" : "green",
      },
      deepLink: `bomcad://${activeTenant}/engineering/fit/pair/${encodeURIComponent(pair.solid_a)}`,
      sections: [
        {
          title: "Pairwise Geometry Measurement",
          items: [
            { label: "Solid A", value: pair.solid_a, mono: true },
            { label: "Solid B", value: pair.solid_b, mono: true },
            {
              label: "Clearance",
              value: pair.clearance_mm !== null ? formatDualLength(pair.clearance_mm, unitDisplay) : "—",
              mono: true,
              tone: isClash ? "red" : isTight ? "orange" : "green",
            },
            {
              label: "Intersection Volume",
              value:
                pair.intersection_volume_mm3 !== null
                  ? `${pair.intersection_volume_mm3.toFixed(3)} mm³`
                  : "0.000 mm³",
              mono: true,
              tone: (pair.intersection_volume_mm3 ?? 0) > 0 ? "red" : "green",
            },
            ...(pair.error ? [{ label: "Diagnostic", value: pair.error }] : []),
          ],
        },
      ],
    });
  };

  const inspectRun = (run: CadFitRunDto) => {
    const v = (run.verdict || "").toLowerCase();
    const label = v === "pass" ? "Clear" : v === "warn" || v === "tight" ? "Tight" : "Clash";
    inspect({
      id: run.run_id,
      kind: "Fit check",
      area: "engineering",
      title: `${run.part_id || run.file_id} · ${label}`,
      status: { label, tone: v === "pass" ? "green" : v === "warn" || v === "tight" ? "orange" : "red" },
      deepLink: `bomcad://${activeTenant}/engineering/fit/runs/${run.run_id}`,
      sections: [
        {
          title: "Check",
          items: [
            { label: "Part", value: run.part_id || "—", mono: true },
            { label: "Model", value: liveCadFiles.find((f) => f.file_id === run.file_id)?.filename ?? (run.file_id || "—"), mono: true },
            { label: "By", value: memberName(run.actor_id) },
            { label: "When", value: run.created_at.slice(0, 16).replace("T", " "), mono: true },
          ],
        },
      ],
    });
  };

  // The most recent recorded result for a saved rule.
  const lastRuleResult = (ruleId: string) => {
    for (const run of fitRunHistory) {
      const arr =
        run.results && Array.isArray((run.results as Record<string, unknown>).results)
          ? ((run.results as Record<string, unknown>).results as Array<Record<string, unknown>>)
          : null;
      const hit = arr?.find((item) => item.rule_id === ruleId);
      if (hit) {
        return {
          passed: Boolean(hit.passed),
          least_clearance_mm: typeof hit.least_clearance_mm === "number" ? hit.least_clearance_mm : null,
          summary: typeof hit.summary === "string" ? hit.summary : undefined,
          error: typeof hit.error === "string" ? hit.error : undefined,
        };
      }
    }
    return undefined;
  };

  // Each part's model is the vault file whose contents match the part's recorded model.
  const modelByPart = new Map<string, TenantFileMeta | null>();
  for (const it of liveItems) modelByPart.set(it.id, findVerifiedVaultFileForItem(it));
  const partsWithModel = liveItems.filter((it) => modelByPart.get(it.id)).length;
  const claimedFileIds = new Set(
    Array.from(modelByPart.values()).flatMap((f) => (f ? [f.file_id] : [])),
  );
  const unclaimedModels = liveCadFiles.filter((f) => {
    if (claimedFileIds.has(f.file_id)) return false;
    const linked = (f.linked_entity_id ?? "").trim().toLowerCase();
    return !linked || !liveItems.some((it) => it.id.trim().toLowerCase() === linked);
  });

  const selectedFile = liveCadFiles.find((f) => f.file_id === selectedFileId) ?? null;
  const scanPairs = clashScanResult ? [...clashScanResult.pairs].sort((a, b) => clashRank(a) - clashRank(b)) : [];
  const clearPairCount = scanPairs.filter((p) => clashRank(p) === 2).length;
  const shownScanPairs = showClearPairs ? scanPairs : scanPairs.filter((p) => clashRank(p) < 2);
  const partsInVaultMissing = liveItems.filter((it) => !modelByPart.get(it.id) && normalizeDigest(it.cad_digest)).length;
  const modelCount = isLiveServerConnected ? liveItems.length : DEMO_ENGINEERING_PARTS.length;
  const modelsOnFile = isLiveServerConnected ? partsWithModel : DEMO_ENGINEERING_PARTS.length;
  const uploadButton = (primary: boolean) => (
    <label className={`btn${primary ? " btn-primary" : ""}`} style={{ cursor: uploadingModel ? "wait" : "pointer" }}>
      <Upload size={13} />
      <span>{uploadingModel ? "Uploading…" : "Upload assembly"}</span>
      <input
        type="file"
        accept=".mesh,.glb,.stl,.step,.stp,.3mf"
        hidden
        disabled={uploadingModel}
        onChange={(e) => {
          void handleUploadAssembly(e.target.files?.[0] ?? null);
          e.currentTarget.value = "";
        }}
      />
    </label>
  );
  const solidPicker = (value: string, onChange: (v: string) => void, label: string) =>
    solidNames.length >= 2 ? (
      <select className="select mono" title={value} value={value} onChange={(e) => onChange(e.target.value)} aria-label={label}>
        {solidNames.map((name) => (
          <option key={name} value={name}>
            {name}
          </option>
        ))}
      </select>
    ) : (
      <input className="input mono" list="fit-part-options" value={value} onChange={(e) => onChange(e.target.value)} aria-label={label} />
    );

  return (
    <>
      <div className="view-header">
        <h1 className="view-title">Fit &amp; Checks</h1>
        {isLiveServerConnected && canEditEng && liveCadFiles.length > 0 && (
          <div className="view-actions">
            <button type="button" className="btn" data-testid="header-new-fit-rule-btn" onClick={() => openSaveRuleDrawer()}>
              <Plus size={13} />
              <span>New fit rule</span>
            </button>
          </div>
        )}
      </div>

      {isLiveServerConnected && (
        <div className="card" data-testid="live-cad-fit-runner">
          {liveCadFiles.length === 0 ? (
            <div className="card-body fit-empty">
              <span>Upload a 3D assembly to check how its parts fit together.</span>
              {canEditEng && uploadButton(true)}
            </div>
          ) : (
            <>
              <div className="card-body fit-check-line">
                <label className="fit-field">
                  <span>Assembly</span>
                  <select
                    className="select mono"
                    value={selectedFileId}
                    onChange={(e) => {
                      setSelectedFileId(e.target.value);
                      setCtxSelectedCadFileId(e.target.value || null);
                    }}
                  >
                    {liveCadFiles.map((f) => (
                      <option key={f.file_id} value={f.file_id}>
                        {f.filename}
                      </option>
                    ))}
                  </select>
                </label>
                <span className="fit-note">
                  {solidsQuery.isLoading ? "Reading its solids…" : countOf(solidNames.length, "solid")}
                </span>
                <label className="fit-field">
                  <span>Smallest gap</span>
                  <input
                    type="number"
                    step="0.01"
                    min={0}
                    className="input mono num fit-gap-input"
                    value={minClearanceMm}
                    onChange={(e) => setMinClearanceMm(e.target.value)}
                    aria-label="Smallest gap in mm"
                  />
                  <span>mm</span>
                </label>
                <div className="fit-check-actions">
                  {canEditEng && uploadButton(false)}
                  {canRunChecks && solidNames.length >= 2 && (
                    <button type="button" className={`btn${runnerOpen ? " active" : ""}`} aria-expanded={runnerOpen} onClick={() => setRunnerOpen((v) => !v)}>
                      <Ruler size={13} />
                      <span>Check one pair</span>
                    </button>
                  )}
                  {canRunChecks && (
                    <button
                      type="button"
                      className="btn btn-primary"
                      data-testid="run-clash-scan-btn"
                      disabled={runningClashScan || !selectedFileId || solidNames.length < 2}
                      onClick={() => void handleRunClashScan()}
                    >
                      <ScanSearch size={13} />
                      <span>{runningClashScan ? "Scanning…" : "Scan for clashes"}</span>
                    </button>
                  )}
                </div>
              </div>
              {runnerOpen && solidNames.length >= 2 && (
                <div className="card-body fit-pair-line">
                  {solidPicker(partA, setPartA, "First solid")}
                  <span className="fit-note">to</span>
                  {solidPicker(partB, setPartB, "Second solid")}
                  <button
                    type="button"
                    className="btn"
                    data-testid="run-cad-fit-btn"
                    disabled={runningFit || !partA.trim() || !partB.trim()}
                    onClick={() => void handleRunLiveFit()}
                  >
                    <Play size={13} />
                    <span>{runningFit ? "Measuring…" : "Check pair"}</span>
                  </button>
                </div>
              )}
              {selectedFileId && !solidsQuery.isLoading && solidNames.length === 1 && (
                <div className="card-body fit-note">
                  {selectedFile?.filename ?? "This model"} holds one solid, <span className="mono">{solidNames[0]}</span>. An assembly
                  with two or more solids shows how they fit.
                </div>
              )}
            </>
          )}
        </div>
      )}

      {isLiveServerConnected && clashScanResult && (
        <div className="card" data-testid="clash-scan-results-card">
          <div className="card-header">
            <h2 className="card-title">
              <ScanSearch size={14} />
              <span data-testid="clash-scan-verdict">
                {clashScanResult.clash_count > 0
                  ? countOf(clashScanResult.clash_count, "clash", "clashes")
                  : clashScanResult.tight_count > 0
                    ? `${countOf(clashScanResult.tight_count, "tight fit")}, no clashes`
                    : "No clashes"}
                {clashScanResult.clash_count > 0 && clashScanResult.tight_count > 0
                  ? ` · ${countOf(clashScanResult.tight_count, "tight fit")}`
                  : ""}
              </span>
            </h2>
            <span className="fit-note">
              {countOf(clashScanResult.solid_count, "solid")}
              {clashScanResult.min_clearance_mm !== null
                ? ` · smallest gap ${formatDualLength(clashScanResult.min_clearance_mm, unitDisplay)}`
                : ""}
            </span>
          </div>
          {scanPairs.length === 0 ? (
            <div className="card-body fit-note">This model has fewer than two solids to compare.</div>
          ) : (
            <div className="table-wrap" data-testid="clash-scan-pairs-table">
              <table className="data-table stack-on-phone fit-table">
                <thead>
                  <tr>
                    <th>Solids</th>
                    <th>Result</th>
                    <th className="align-right">Gap (mm)</th>
                    <th className="align-right">Overlap (mm³)</th>
                    {canEditEng && <th />}
                  </tr>
                </thead>
                <tbody>
                  {shownScanPairs.map((pair, idx) => {
                    const rank = clashRank(pair);
                    return (
                      <tr key={`${pair.solid_a}-${pair.solid_b}-${idx}`} onClick={() => inspectClashPair(pair)}>
                        <td className="mono lead-on-phone fit-pair-cell" title={`${pair.solid_a} to ${pair.solid_b}`}>
                          {pair.solid_a} <span className="fit-pair-sep">↔</span> {pair.solid_b}
                        </td>
                        <td className="nowrap" data-label="Result">
                          <span className={`status-signal ${rank === 0 ? "err" : rank === 1 ? "warn" : "ok"}`}>
                            <span className="dot" />
                            <span>{rank === 0 ? "Clash" : rank === 1 ? "Tight" : "Clear"}</span>
                          </span>
                        </td>
                        <td className="align-right mono num nowrap" data-label="Gap (mm)">
                          {pair.clearance_mm !== null ? pair.clearance_mm.toFixed(3) : "—"}
                        </td>
                        <td className="align-right mono num nowrap" data-label="Overlap (mm³)">
                          {(pair.intersection_volume_mm3 ?? 0) > 0 ? pair.intersection_volume_mm3?.toFixed(3) : "—"}
                        </td>
                        {canEditEng && (
                          <td className="align-right nowrap row-actions" onClick={(e) => e.stopPropagation()}>
                            <RowActionMenu
                              menuLabel={`Actions for ${pair.solid_a} and ${pair.solid_b}`}
                              primary={{ label: "Save as rule", onClick: () => openSaveRuleDrawer({ solidA: pair.solid_a, solidB: pair.solid_b }) }}
                            />
                          </td>
                        )}
                      </tr>
                    );
                  })}
                </tbody>
              </table>
              {clearPairCount > 0 && (
                <button type="button" className="fit-more-pairs" onClick={() => setShowClearPairs((v) => !v)}>
                  {showClearPairs
                    ? "Hide the pairs that clear"
                    : `${countOf(clearPairCount, "pair")} clear by ${clashScanResult.clearance_threshold_mm.toFixed(2)} mm or more`}
                </button>
              )}
            </div>
          )}
        </div>
      )}

      {displayedPairs.length > 0 && (
        <div className="card" data-testid="fit-results-card">
          <div className="card-header">
            <h2 className="card-title">
              <Ruler size={14} />
              <span>Pairs checked</span>
            </h2>
            <div className="segmented" role="group" aria-label="Assembly pose">
              <button type="button" className={pose === "seated" ? "active" : ""} onClick={() => setPose("seated")}>
                Seated
              </button>
              <button type="button" className={pose === "apart" ? "active" : ""} onClick={() => setPose("apart")}>
                Apart
              </button>
            </div>
          </div>
          <div className="table-wrap">
            <table className="data-table stack-on-phone fit-table" data-testid="fit-results-table">
              <thead>
                <tr>
                  <th>Pair</th>
                  <th>Result</th>
                  <th className="align-right">Gap</th>
                  <th className="align-right">Needs</th>
                  {isLiveServerConnected && canEditEng && <th />}
                </tr>
              </thead>
              <tbody>
                {displayedPairs.map((pair) => {
                  const gap = pose === "seated" ? pair.seatedGapMm : pair.apartGapMm;
                  const signal = FIT_STATUS[pair.status];
                  return (
                    <tr
                      key={pair.id}
                      data-testid={`fit-result-${pair.id}`}
                      className={pair.id === selectedId ? "selected" : undefined}
                      onClick={() => selectPair(pair)}
                    >
                      <td className="lead-on-phone">
                        <div className="fit-pair-cell">
                          {pair.movingPart} <span className="fit-pair-sep">↔</span> {pair.fixedPart}
                        </div>
                        <div className="fit-pair-sentence">{pair.sentence}</div>
                      </td>
                      <td className="nowrap" data-label="Result">
                        <span className={`status-signal ${signal.cls}`}>
                          <span className="dot" />
                          <span>{signal.label}</span>
                        </span>
                      </td>
                      <td className="align-right mono num nowrap" data-label="Gap">
                        {formatDualLength(gap, unitDisplay)}
                        {pair.interferenceMm3 !== undefined && pair.interferenceMm3 > 0 && (
                          <div className="fit-overlap">{pair.interferenceMm3.toFixed(2)} mm³ overlap</div>
                        )}
                      </td>
                      <td className="align-right mono num nowrap" data-label="Needs">
                        {pair.targetRangeMm[0].toFixed(2)}–{pair.targetRangeMm[1].toFixed(2)} mm
                      </td>
                      {isLiveServerConnected && canEditEng && (
                        <td className="align-right nowrap row-actions" onClick={(e) => e.stopPropagation()}>
                          <RowActionMenu
                            menuLabel={`Actions for ${pair.movingPart} and ${pair.fixedPart}`}
                            primary={{ label: "Save as rule", onClick: () => openSaveRuleDrawer({ solidA: pair.movingPart, solidB: pair.fixedPart }) }}
                          />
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

      {isLiveServerConnected && (savedFitRules.length > 0 || rulesRunResult) && (
        <div className="card" data-testid="saved-fit-rules-card">
          <div className="card-header">
            <h2 className="card-title">
              <ShieldCheck size={14} />
              <span>Fit rules</span>
            </h2>
            {canRunChecks && savedFitRules.length > 0 && (
              <button
                type="button"
                className="btn"
                data-testid="run-all-fit-rules-btn"
                disabled={runningFitRules || !selectedFileId}
                onClick={() => void handleRunAllFitRules()}
              >
                <Play size={12} />
                <span>{runningFitRules ? "Checking…" : "Check all rules"}</span>
              </button>
            )}
          </div>
          {rulesRunResult && (
            <div className={`banner ${rulesRunResult.passed ? "banner-ok" : "banner-error"} fit-rules-banner`} data-testid="fit-rules-run-results">
              {rulesRunResult.passed ? (
                <CheckCircle2 size={15} style={{ color: "var(--status-green)", flexShrink: 0 }} />
              ) : (
                <ShieldAlert size={15} style={{ color: "var(--status-red)", flexShrink: 0 }} />
              )}
              <span>
                {rulesRunResult.failed_count > 0
                  ? `${rulesRunResult.failed_count} of ${countOf(rulesRunResult.rules_evaluated, "rule")} fail on ${selectedFile?.filename ?? "this assembly"}.`
                  : rulesRunResult.rules_evaluated === 1
                    ? `The rule holds on ${selectedFile?.filename ?? "this assembly"}.`
                    : `All ${rulesRunResult.rules_evaluated} rules hold on ${selectedFile?.filename ?? "this assembly"}.`}
              </span>
            </div>
          )}
          {savedFitRules.length > 0 && (
            <div className="table-wrap">
              <table className="data-table stack-on-phone fit-table">
                <thead>
                  <tr>
                    <th>Rule</th>
                    <th>Part</th>
                    <th>Solids</th>
                    <th className="align-right">Gap (mm)</th>
                    <th>On change orders</th>
                    <th>Last check</th>
                    {canEditEng && <th />}
                  </tr>
                </thead>
                <tbody>
                  {savedFitRules.map((rule) => {
                    const latest = rulesRunResult?.results.find((r) => r.rule_id === rule.rule_id) ?? lastRuleResult(rule.rule_id);
                    return (
                      <tr key={rule.rule_id} data-testid={`fit-rule-row-${rule.rule_id}`}>
                        <td className="lead-on-phone" style={{ fontWeight: 600 }}>{rule.name}</td>
                        <td data-label="Part">
                          <RecordLink kind="part" id={rule.part_id} />
                        </td>
                        <td className="mono fit-pair-cell" data-label="Solids">
                          {rule.solid_a} <span className="fit-pair-sep">↔</span> {rule.solid_b}
                        </td>
                        <td className="align-right mono num" data-label="Gap (mm)">
                          {rule.min_clearance_mm.toFixed(2)}
                          {rule.max_clearance_mm !== null && rule.max_clearance_mm !== undefined ? `–${rule.max_clearance_mm.toFixed(2)}` : " or more"}
                        </td>
                        <td className="cell-secondary" data-label="On change orders">{rule.gate_eco ? "Must pass" : "Advisory"}</td>
                        <td data-label="Last check">
                          {latest ? (
                            <span className={`status-signal ${latest.passed ? "ok" : "err"}`} title={latest.summary || latest.error}>
                              <span className="dot" />
                              <span>
                                {latest.passed ? "Holds" : "Fails"}
                                {latest.least_clearance_mm !== null && latest.least_clearance_mm !== undefined
                                  ? ` at ${latest.least_clearance_mm.toFixed(2)} mm`
                                  : ""}
                              </span>
                            </span>
                          ) : (
                            <span className="status-signal neutral">
                              <span className="dot" />
                              <span>Not checked yet</span>
                            </span>
                          )}
                        </td>
                        {canEditEng && (
                          <td className="align-right nowrap row-actions">
                            <RowActionMenu
                              menuLabel={`Actions for rule ${rule.name}`}
                              primary={{ label: "Edit", onClick: () => openSaveRuleDrawer({ rule }) }}
                              overflow={[
                                {
                                  label: "Delete rule",
                                  tone: "danger",
                                  disabled: deletingRuleId === rule.rule_id,
                                  testId: `delete-fit-rule-btn-${rule.rule_id}`,
                                  onClick: () => void handleDeleteFitRule(rule),
                                },
                              ]}
                            />
                          </td>
                        )}
                      </tr>
                    );
                  })}
                </tbody>
              </table>
            </div>
          )}
        </div>
      )}

      {isLiveServerConnected && fitRunHistory.length > 0 && (
        <div className="card" data-testid="fit-run-history-card">
          <div className="card-header">
            <h2 className="card-title">
              <History size={14} />
              <span>Earlier checks</span>
            </h2>
          </div>
          <div className="table-wrap">
            <table className="data-table stack-on-phone fit-table">
              <thead>
                <tr>
                  <th>When</th>
                  <th>Part</th>
                  <th>Result</th>
                  <th>By</th>
                </tr>
              </thead>
              <tbody>
                {fitRunHistory.slice(0, 10).map((run) => {
                  const v = (run.verdict || "").toLowerCase();
                  return (
                    <tr key={run.run_id} onClick={() => inspectRun(run)}>
                      <td className="mono lead-on-phone nowrap">{run.created_at.slice(0, 16).replace("T", " ")}</td>
                      <td data-label="Part">{run.part_id ? <RecordLink kind="part" id={run.part_id} /> : "—"}</td>
                      <td data-label="Result">
                        <span className={`status-signal ${v === "pass" ? "ok" : v === "warn" || v === "tight" ? "warn" : "err"}`}>
                          <span className="dot" />
                          <span>{v === "pass" ? "Clear" : v === "warn" || v === "tight" ? "Tight" : "Clash"}</span>
                        </span>
                      </td>
                      <td className="cell-secondary" data-label="By">{memberName(run.actor_id)}</td>
                    </tr>
                  );
                })}
              </tbody>
            </table>
          </div>
        </div>
      )}

      {modelCount + unclaimedModels.length > 0 && (
      <details className="card fit-models" data-testid="cad-digest-registry">
        <summary className="fit-models-summary">
          <span className={`status-signal ${modelsOnFile === modelCount && modelCount > 0 ? "ok" : partsInVaultMissing > 0 ? "warn" : "neutral"}`}>
            <span className="dot" />
            <span>
              {modelCount === 0
                ? "No parts yet"
                : modelsOnFile === modelCount
                  ? `${modelCount === 1 ? "The part has" : `All ${countOf(modelCount, "part")} have`} a model on file`
                  : `${modelsOnFile} of ${countOf(modelCount, "part")} have a model on file`}
            </span>
          </span>
          {partsInVaultMissing > 0 && <span className="fit-note">{partsInVaultMissing} released with a model that isn't in the vault</span>}
          {unclaimedModels.length > 0 && <span className="fit-note">{countOf(unclaimedModels.length, "model")} not linked to a part</span>}
        </summary>
        <div className="table-wrap">
          <table className="data-table stack-on-phone fit-table">
            <thead>
              <tr>
                <th>Part</th>
                <th>Model</th>
                <th>On file</th>
              </tr>
            </thead>
            <tbody>
              {!isLiveServerConnected
                ? DEMO_ENGINEERING_PARTS.map((p) => (
                    <tr key={p.id}>
                      <td className="lead-on-phone">
                        <span className="mono">{p.id}</span> · {p.name}
                      </td>
                      <td className="mono" data-label="Model">Rev {p.revision}</td>
                      <td data-label="On file">
                        <span className="status-signal ok">
                          <span className="dot" />
                          <span>On file</span>
                        </span>
                      </td>
                    </tr>
                  ))
                : liveItems.map((it) => {
                    const model = modelByPart.get(it.id) ?? null;
                    const signal = model
                      ? { cls: "ok", label: "On file" }
                      : normalizeDigest(it.cad_digest)
                        ? { cls: "warn", label: "Not in vault" }
                        : { cls: "neutral", label: "No model" };
                    return (
                      <tr key={it.id} data-testid={`cad-digest-row-${it.id}`}>
                        <td className="lead-on-phone">
                          <RecordLink kind="part" id={it.id} /> · {it.name}
                        </td>
                        <td className="mono fit-model-file" data-label="Model">{model ? model.filename : "—"}</td>
                        <td data-label="On file">
                          <span className={`status-signal ${signal.cls}`}>
                            <span className="dot" />
                            <span>{signal.label}</span>
                          </span>
                        </td>
                      </tr>
                    );
                  })}
              {isLiveServerConnected &&
                unclaimedModels.map((f) => (
                  <tr key={f.file_id} data-testid={`cad-model-unlinked-${f.file_id}`}>
                    <td className="lead-on-phone cell-secondary">Not linked to a part</td>
                    <td className="mono fit-model-file" data-label="Model">{f.filename}</td>
                    <td />
                  </tr>
                ))}
            </tbody>
          </table>
        </div>
      </details>
      )}

      <datalist id="fit-part-options">
        {solidNames.map((name) => (
          <option key={`solid-${name}`} value={name}>
            {name}
          </option>
        ))}
        {liveItems.map((it) => (
          <option key={`item-${it.id}`} value={it.id}>
            {it.name}
          </option>
        ))}
      </datalist>
      {/* Save / Edit Fit Rule Drawer */}
      <DrawerModal
        open={ruleDrawerOpen}
        onClose={() => setRuleDrawerOpen(false)}
        title={editingRuleId ? "Edit fit rule" : "New fit rule"}
        subtitle="A clearance two solids must keep. It can hold an ECO's approval while it fails."
        variant="drawer"
        width="sm"
        testId="fit-rule-drawer"
        footer={
          <div style={{ display: "flex", justifyContent: "flex-end", gap: 8 }}>
            <button type="button" className="btn" onClick={() => setRuleDrawerOpen(false)}>
              Cancel
            </button>
            <button
              type="submit"
              form="fit-rule-form"
              className="btn btn-primary"
              disabled={savingRule}
              data-testid="fit-rule-save-submit-btn"
            >
              <ShieldCheck size={13} />
              <span>{savingRule ? "Saving…" : "Save rule"}</span>
            </button>
          </div>
        }
      >
        <form
          id="fit-rule-form"
          onSubmit={(e) => void handleSaveFitRule(e)}
          style={{ display: "flex", flexDirection: "column", gap: 12 }}
        >
          <label className="form-field">
            <span>Name</span>
            <input
              className="input"
              required
              placeholder="Shaft to Housing Bore Clearance"
              value={ruleName}
              onChange={(e) => setRuleName(e.target.value)}
              data-testid="fit-rule-name-input"
            />
          </label>
          <label className="form-field">
            <span>Part</span>
            <input
              className="input mono"
              required
              list="fit-part-options"
              value={rulePartId}
              onChange={(e) => setRulePartId(e.target.value)}
              data-testid="fit-rule-part-input"
            />
          </label>
          <div style={{ display: "grid", gridTemplateColumns: "1fr 1fr", gap: 8 }}>
            <label className="form-field">
              <span>First solid</span>
              <input
                className="input mono"
                required
                list="fit-part-options"
                value={ruleSolidA}
                onChange={(e) => setRuleSolidA(e.target.value)}
                data-testid="fit-rule-solid-a-input"
              />
            </label>
            <label className="form-field">
              <span>Second solid</span>
              <input
                className="input mono"
                required
                list="fit-part-options"
                value={ruleSolidB}
                onChange={(e) => setRuleSolidB(e.target.value)}
                data-testid="fit-rule-solid-b-input"
              />
            </label>
          </div>
          <div style={{ display: "grid", gridTemplateColumns: "1fr 1fr", gap: 8 }}>
            <label className="form-field">
              <span>Smallest gap (mm)</span>
              <input
                type="number"
                step="0.01"
                required
                className="input mono num"
                value={ruleMinMm}
                onChange={(e) => setRuleMinMm(e.target.value)}
                data-testid="fit-rule-min-mm-input"
              />
            </label>
            <label className="form-field">
              <span>Largest gap (mm)</span>
              <input
                type="number"
                step="0.01"
                className="input mono num"
                placeholder="No limit"
                value={ruleMaxMm}
                onChange={(e) => setRuleMaxMm(e.target.value)}
              />
            </label>
          </div>
          <label style={{ display: "inline-flex", alignItems: "center", gap: 8, fontSize: "var(--text-sm)", cursor: "pointer" }}>
            <input
              type="checkbox"
              checked={ruleGateEco}
              onChange={(e) => setRuleGateEco(e.target.checked)}
              data-testid="fit-rule-gate-eco-checkbox"
            />
            <span>Hold a change order's approval while this rule fails</span>
          </label>
        </form>
      </DrawerModal>
    </>
  );
}
