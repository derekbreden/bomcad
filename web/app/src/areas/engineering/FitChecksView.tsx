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
import { RowActionMenu } from "../../components/RowActionMenu";
import { DEMO_ENGINEERING_PARTS } from "../../data/demoWorkspace";
import { arrayBufferToBase64, formatDualLength } from "../../lib/format";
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
    sentence: "Shaft shoulder interferes with housing bore by 0.04 mm when seated (ECO-2026-09 staged).",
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
    sentence: "Seal cover pilot edge is 0.08 mm tighter than nominal gasket clearance window.",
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
    sentence: "Bearing bore clearance sits squarely inside H7/g6 slip-fit envelope.",
  },
];

function statusPriority(s: FitCheckPair["status"]): number {
  if (s === "interference") return 0;
  if (s === "tight") return 1;
  if (s === "unmeasured") return 2;
  return 3;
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
            ? `${req.partA} interferes with ${req.partB} (measured ${gapMm.toFixed(3)} mm${
                interferenceMm3 !== undefined ? `, ${interferenceMm3.toFixed(2)} mm³ overlap` : ""
              }).`
            : status === "tight"
              ? `${req.partA} vs ${req.partB} clearance (${gapMm.toFixed(3)} mm) is below minimum target ${targetLo.toFixed(2)} mm.`
              : `${req.partA} vs ${req.partB} passed clearance check (${gapMm.toFixed(3)} mm >= ${targetLo.toFixed(2)} mm target).`;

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
  useQueryErrorToast("Master items query", itemsQuery.error, liveAuthenticated);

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
      pushToast({
        tone: "ok",
        title: `Uploaded ${uploaded.filename}`,
        detail: "Detecting assembly solids for fit and clearance checks.",
      });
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
    if (!selectedFileId) {
      pushToast({
        tone: "warn",
        title: "Upload or select a 3D assembly first",
        detail: "Choose an uploaded .step, .3mf, .glb, or .mesh assembly to measure clearance between solids.",
      });
      return;
    }
    const a = partA.trim();
    const b = partB.trim();
    if (!a || !b) {
      pushToast({
        tone: "warn",
        title: "Select both Solid A and Solid B",
        detail: "Choose solid names for both sides of the clearance check.",
      });
      return;
    }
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
      pushToast({
        tone: parsed.status === "in_range" ? "ok" : parsed.status === "interference" ? "error" : "warn",
        title: `Fit Check ${parsed.id}: ${parsed.status === "in_range" ? "PASS" : parsed.status.toUpperCase()}`,
        detail: parsed.sentence,
      });
    } catch (err) {
      reportApiError("Clearance fit check", err);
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
    if (!selectedFileId) {
      pushToast({
        tone: "warn",
        title: "Upload or select a 3D assembly first",
        detail: "Choose a multi-solid .step, .3mf, .glb, or .mesh model to scan all solid pairs for clashes.",
      });
      return;
    }
    const threshold = Number(minClearanceMm);
    const thresholdSafe = Number.isFinite(threshold) && threshold >= 0 ? threshold : 0.15;
    setRunningClashScan(true);
    try {
      const res = await bomcadApi.runCadClashScan(activeTenant, {
        company: activeCompany,
        file_id: selectedFileId,
        part_id: targetPartId.trim() || undefined,
        clearance_threshold_mm: thresholdSafe,
      });
      setClashScanResult(res);
      await queryClient.invalidateQueries({ queryKey: ["cad-fit-runs", activeTenant] });
      pushToast({
        tone: res.clash_count > 0 ? "error" : res.tight_count > 0 ? "warn" : "ok",
        title: `All-Pairs Clash Scan: ${res.verdict.toUpperCase()}`,
        detail: `Checked ${res.pairs_checked} pair(s) across ${res.solid_count} solid(s) · ${res.clash_count} clash(es), ${res.tight_count} tight.`,
      });
      inspect({
        id: res.run_id,
        kind: "All-Pairs Clash Scan",
        area: "engineering",
        title: `${res.part_id || selectedFileId} (${res.solid_count} solids)`,
        status: {
          label: res.clash_count > 0 ? `${res.clash_count} Clashes` : res.tight_count > 0 ? `${res.tight_count} Tight` : "All Clear",
          tone: res.clash_count > 0 ? "red" : res.tight_count > 0 ? "orange" : "green",
        },
        deepLink: `bomcad://${activeTenant}/engineering/fit/clash/${res.run_id}`,
        sections: [
          {
            title: "Scan Summary",
            items: [
              { label: "Solids Analyzed", value: String(res.solid_count), mono: true },
              { label: "Pairs Checked", value: String(res.pairs_checked), mono: true },
              { label: "Clashes", value: String(res.clash_count), mono: true, tone: res.clash_count > 0 ? "red" : "green" },
              { label: "Tight Pairs", value: String(res.tight_count), mono: true, tone: res.tight_count > 0 ? "orange" : "green" },
              {
                label: "Min Clearance",
                value: res.min_clearance_mm !== null ? formatDualLength(res.min_clearance_mm, unitDisplay) : "—",
                mono: true,
              },
              { label: "Threshold", value: `${res.clearance_threshold_mm.toFixed(2)} mm`, mono: true },
            ],
          },
        ],
      });
    } catch (err) {
      reportApiError("All-pairs clash scan", err);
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
      pushToast({ tone: "warn", title: "Rule name, part ID, Solid A, and Solid B are required" });
      return;
    }
    if (!Number.isFinite(minVal)) {
      pushToast({ tone: "warn", title: "Enter a valid minimum clearance in mm" });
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
      pushToast({
        tone: "ok",
        title: editingRuleId ? `Updated fit rule "${ruleName.trim()}"` : `Saved fit rule "${ruleName.trim()}"`,
        detail: `${ruleSolidA.trim()} ↔ ${ruleSolidB.trim()} ≥ ${minVal.toFixed(2)} mm${ruleGateEco ? " · ECO gate enabled" : ""}.`,
      });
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
      pushToast({ tone: "ok", title: `Deleted fit rule "${rule.name}"` });
    } catch (err) {
      reportApiError("Delete fit rule", err);
    } finally {
      setDeletingRuleId(null);
    }
  };

  const handleRunAllFitRules = async () => {
    if (!selectedFileId) {
      pushToast({
        tone: "warn",
        title: "Upload or select a 3D assembly first",
        detail: "Choose a 3D CAD file above to evaluate saved clearance rules.",
      });
      return;
    }
    if (savedFitRules.length === 0) {
      pushToast({ tone: "warn", title: "Save at least one fit rule first" });
      return;
    }
    setRunningFitRules(true);
    try {
      const res = await bomcadApi.runCadFitRules(activeTenant, {
        company: activeCompany,
        file_id: selectedFileId,
        rule_ids: savedFitRules.map((r) => r.rule_id),
      });
      setRulesRunResult(res);
      await queryClient.invalidateQueries({ queryKey: ["cad-fit-runs", activeTenant] });
      pushToast({
        tone: res.passed ? "ok" : "error",
        title: `Fit Rules Run: ${res.passed_count}/${res.rules_evaluated} Passed`,
        detail:
          res.failed_count > 0
            ? `${res.failed_count} rule(s) failed clearance checks.`
            : `All ${res.rules_evaluated} saved fit rule(s) passed.`,
      });
    } catch (err) {
      reportApiError("Run saved fit rules", err);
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

  const liveDigestVerifiedCount = liveItems.filter(
    (it) => findVerifiedVaultFileForItem(it) !== null,
  ).length;
  const liveCadTrackedCount = liveCadFiles.filter((f) => Boolean(f.sha256)).length;
  const totalRegistryRows = liveItems.length + liveCadFiles.length;
  const totalRegistryVerified = liveDigestVerifiedCount + liveCadTrackedCount;

  return (
    <>
      <div className="view-header">
        <div>
          <h1 className="view-title">Fit &amp; Verification Checks</h1>
        </div>
        <div className="view-actions">
          {isLiveServerConnected && canRunChecks && (
            <button
              type="button"
              className={`btn${runnerOpen ? " btn-primary" : ""}`}
              data-testid="toggle-fit-runner-btn"
              onClick={() => setRunnerOpen((v) => !v)}
            >
              <Ruler size={13} />
              <span>{runnerOpen ? "Hide Runner" : "Run Clearance Check"}</span>
            </button>
          )}
          {isLiveServerConnected && canEditEng && (
            <button
              type="button"
              className="btn btn-primary"
              data-testid="header-new-fit-rule-btn"
              onClick={() => openSaveRuleDrawer()}
            >
              <Plus size={13} />
              <span>New Fit Rule</span>
            </button>
          )}
          <div className="segmented" role="group" aria-label="Assembly pose">
            <button type="button" className={pose === "seated" ? "active" : ""} onClick={() => setPose("seated")}>
              Seated
            </button>
            <button type="button" className={pose === "apart" ? "active" : ""} onClick={() => setPose("apart")}>
              Apart
            </button>
          </div>
        </div>
      </div>

      {/* Live Clearance Fit Check Runner (collapsed by default to keep tables above the fold) */}
      {isLiveServerConnected && (
        !runnerOpen ? (
          <div
            className="card"
            data-testid="live-cad-fit-runner"
            style={{
              padding: "7px 12px",
              display: "flex",
              alignItems: "center",
              justifyContent: "space-between",
              gap: 10,
              flexWrap: "wrap",
            }}
          >
            <div style={{ display: "inline-flex", alignItems: "center", gap: 8, fontSize: "var(--text-xs)" }}>
              <Ruler size={14} style={{ color: "var(--text-muted)" }} />
              <strong style={{ color: "var(--text-primary)" }}>Clearance &amp; Clash Runner</strong>
              <span className="badge badge-teal mono">
                {solidsQuery.isLoading
                  ? "Reading solids…"
                  : solidNames.length > 0
                    ? `${solidNames.length} ${solidNames.length === 1 ? "solid" : "solids"}`
                    : `${liveCadFiles.length} ${liveCadFiles.length === 1 ? "model" : "models"}`}
              </span>
            </div>
            <div style={{ display: "flex", gap: 6, flexWrap: "wrap", alignItems: "center" }}>
              <button
                type="button"
                className="btn"
                style={{ padding: "3px 8px", fontSize: "var(--text-xs)" }}
                data-testid="run-clash-scan-btn"
                disabled={!canRunChecks || runningClashScan || !selectedFileId}
                onClick={() => void handleRunClashScan()}
              >
                <ScanSearch size={12} />
                <span>{runningClashScan ? "Scanning…" : "Scan All Pairs"}</span>
              </button>
              {canRunChecks && (
                <button
                  type="button"
                  className="btn"
                  style={{ padding: "3px 8px", fontSize: "var(--text-xs)" }}
                  onClick={() => setRunnerOpen(true)}
                >
                  <span>Configure</span>
                </button>
              )}
            </div>
          </div>
        ) : (
        <div className="card" data-testid="live-cad-fit-runner">
          <div className="card-header">
            <h2 className="card-title">
              <Ruler size={14} />
              <span>Run Clearance Fit Check</span>
            </h2>
            <div style={{ display: "flex", alignItems: "center", gap: 8 }}>
              <span className="badge badge-teal mono">
                {solidsQuery.isLoading
                  ? "Reading solids…"
                  : solidNames.length > 0
                    ? `${solidNames.length} ${solidNames.length === 1 ? "solid" : "solids"}`
                    : `${liveCadFiles.length} ${liveCadFiles.length === 1 ? "model" : "models"}`}
              </span>
              {canEditEng && (
                <label className="btn" style={{ cursor: uploadingModel ? "wait" : "pointer" }}>
                  <Upload size={13} />
                  <span>{uploadingModel ? "Uploading…" : "Upload Assembly"}</span>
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
              )}
              <button type="button" className="btn" onClick={() => setRunnerOpen(false)}>
                Collapse
              </button>
            </div>
          </div>
          <div
            className="card-body"
            style={{
              display: "grid",
              gridTemplateColumns: "minmax(210px, 1fr) minmax(240px, 1.25fr) minmax(240px, 1.25fr) 128px",
              gap: 8,
              padding: "10px 12px",
              alignItems: "end",
            }}
          >
            <label className="form-field">
              <span>Uploaded 3D Assembly</span>
              <select
                className="select mono"
                value={selectedFileId}
                onChange={(e) => {
                  const nextId = e.target.value;
                  setSelectedFileId(nextId);
                  setCtxSelectedCadFileId(nextId || null);
                }}
                aria-label="Uploaded 3D model file"
              >
                {liveCadFiles.length === 0 ? (
                  <option value="">No 3D models uploaded yet</option>
                ) : (
                  liveCadFiles.map((f) => (
                    <option key={f.file_id} value={f.file_id}>
                      {f.filename}
                    </option>
                  ))
                )}
              </select>
            </label>
            <label className="form-field" style={{ minWidth: 0 }}>
              <span>Solid A (Moving)</span>
              {solidNames.length >= 2 ? (
                <select
                  className="select mono"
                  style={{ width: "100%" }}
                  title={partA}
                  value={partA}
                  onChange={(e) => setPartA(e.target.value)}
                  aria-label="Part A moving side"
                >
                  {solidNames.map((name) => (
                    <option key={name} value={name}>
                      {name}
                    </option>
                  ))}
                </select>
              ) : (
                <input
                  className="input mono"
                  list="fit-part-options"
                  value={partA}
                  onChange={(e) => setPartA(e.target.value)}
                  placeholder="Select or enter solid A"
                  aria-label="Part A moving side"
                />
              )}
            </label>
            <label className="form-field" style={{ minWidth: 0 }}>
              <span>Solid B (Fixed)</span>
              {solidNames.length >= 2 ? (
                <select
                  className="select mono"
                  style={{ width: "100%" }}
                  title={partB}
                  value={partB}
                  onChange={(e) => setPartB(e.target.value)}
                  aria-label="Part B fixed side"
                >
                  {solidNames.map((name) => (
                    <option key={name} value={name}>
                      {name}
                    </option>
                  ))}
                </select>
              ) : (
                <input
                  className="input mono"
                  list="fit-part-options"
                  value={partB}
                  onChange={(e) => setPartB(e.target.value)}
                  placeholder="Select or enter solid B"
                  aria-label="Part B fixed side"
                />
              )}
            </label>
            <label className="form-field">
              <span>Min Clearance (mm)</span>
              <input
                type="number"
                step="0.01"
                className="input mono num"
                value={minClearanceMm}
                onChange={(e) => setMinClearanceMm(e.target.value)}
                aria-label="Minimum clearance mm"
              />
            </label>
            <div style={{ display: "flex", gap: 6, flexWrap: "wrap", gridColumn: "1 / -1", justifyContent: "space-between", alignItems: "center", paddingTop: 4 }}>
              <div style={{ display: "flex", alignItems: "center", gap: 8, flexWrap: "wrap" }}>
                <span style={{ fontSize: "var(--text-xs)", color: "var(--text-secondary)" }}>Linked Part ID:</span>
                <input
                  className="input mono"
                  style={{ width: 170 }}
                  list="fit-part-options"
                  value={targetPartId}
                  onChange={(e) => setTargetPartId(e.target.value)}
                  placeholder="Optional part ID"
                  aria-label="Part ID for fit rules and clash scan"
                />
              </div>
              <div style={{ display: "flex", gap: 8, flexWrap: "wrap" }}>
                <button
                  type="button"
                  className="btn"
                  data-testid="run-cad-fit-btn"
                  disabled={!canRunChecks || runningFit || !selectedFileId}
                  onClick={() => void handleRunLiveFit()}
                >
                  <Play size={13} />
                  <span>{runningFit ? "Measuring…" : "Run Clearance Fit Check"}</span>
                </button>
                <button
                  type="button"
                  className="btn btn-primary"
                  data-testid="run-clash-scan-btn"
                  disabled={!canRunChecks || runningClashScan || !selectedFileId}
                  onClick={() => void handleRunClashScan()}
                >
                  <ScanSearch size={13} />
                  <span>{runningClashScan ? "Scanning All Pairs…" : "Scan All Pairs for Clashes"}</span>
                </button>
              </div>
            </div>
          </div>
          {liveCadFiles.length === 0 && (
            <div className="card-body" style={{ paddingTop: 0, fontSize: "var(--text-xs)", color: "var(--text-secondary)" }}>
              Upload a multi-solid 3D assembly (<span className="mono">.step</span>, <span className="mono">.3mf</span>, <span className="mono">.glb</span>, or <span className="mono">.mesh</span>) to run automated clearance and interference checks.
            </div>
          )}
          {selectedFileId && !solidsQuery.isLoading && solidNames.length === 1 && (
            <div className="card-body" style={{ paddingTop: 0, fontSize: "var(--text-xs)", color: "var(--text-secondary)" }}>
              This model contains 1 solid (<span className="mono">{solidNames[0]}</span>). Upload a multi-solid assembly to measure clearance between two distinct parts.
            </div>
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
        </div>
        )
      )}

      {/* All-Pairs Clash Scan Results Table */}
      {isLiveServerConnected && clashScanResult && (
        <div className="card" data-testid="clash-scan-results-card">
          <div className="card-header" style={{ flexWrap: "wrap", gap: 8 }}>
            <h2 className="card-title">
              <ScanSearch size={14} />
              <span>
                All-Pairs Clash Scan Results · {clashScanResult.solid_count} solids ({clashScanResult.pairs_checked} pairs)
              </span>
            </h2>
            <div style={{ display: "flex", gap: 6, flexWrap: "wrap" }}>
              <span
                className={`badge ${
                  clashScanResult.clash_count > 0
                    ? "badge-red"
                    : clashScanResult.tight_count > 0
                      ? "badge-orange"
                      : "badge-green"
                }`}
                data-testid="clash-scan-verdict-badge"
              >
                {clashScanResult.clash_count > 0
                  ? `${clashScanResult.clash_count} Clash(es)`
                  : clashScanResult.tight_count > 0
                    ? `${clashScanResult.tight_count} Tight`
                    : "All Pairs Clear"}
              </span>
              {clashScanResult.min_clearance_mm !== null && (
                <span className="badge badge-neutral mono">
                  Min Gap: {formatDualLength(clashScanResult.min_clearance_mm, unitDisplay)}
                </span>
              )}
            </div>
          </div>
          {clashScanResult.pairs.length === 0 ? (
            <div className="card-body" style={{ fontSize: "var(--text-sm)", color: "var(--text-secondary)" }}>
              No solid pairs found in this model (at least 2 solids are needed for pairwise clash scanning).
            </div>
          ) : (
            <div
              className="table-wrap"
              data-testid="clash-scan-pairs-table"
              style={{ ["--cell-py" as string]: "5px", ["--cell-px" as string]: "6px" }}
            >
              <table className="data-table">
                <thead>
                  <tr>
                    <th>Solid A</th>
                    <th>Solid B</th>
                    <th>Verdict</th>
                    <th className="align-right">Gap (mm)</th>
                    <th className="align-right">Overlap (mm³)</th>
                    <th className="align-right">Rule</th>
                  </tr>
                </thead>
                <tbody>
                  {clashScanResult.pairs.map((pair, idx) => {
                    const isClash = pair.clash || pair.status === "clash";
                    const isTight = !isClash && pair.status === "tight";
                    return (
                      <tr
                        key={`${pair.solid_a}-${pair.solid_b}-${idx}`}
                        onClick={() => inspectClashPair(pair)}
                        style={{ cursor: "pointer" }}
                      >
                        <td
                          className="mono"
                          style={{
                            fontWeight: 650,
                            maxWidth: 165,
                            overflow: "hidden",
                            textOverflow: "ellipsis",
                            whiteSpace: "nowrap",
                          }}
                          title={pair.solid_a}
                        >
                          {pair.solid_a}
                        </td>
                        <td
                          className="mono"
                          style={{
                            fontWeight: 650,
                            maxWidth: 165,
                            overflow: "hidden",
                            textOverflow: "ellipsis",
                            whiteSpace: "nowrap",
                          }}
                          title={pair.solid_b}
                        >
                          {pair.solid_b}
                        </td>
                        <td>
                          <span
                            className={`status-signal ${
                              isClash
                                ? "err"
                                : isTight
                                  ? "warn"
                                  : "ok"
                            }`}
                          >
                            <span className="dot" />
                            <span>{isClash ? "Clash" : isTight ? "Tight" : "Pass"}</span>
                          </span>
                        </td>
                        <td className="align-right mono num nowrap">
                          {pair.clearance_mm !== null ? pair.clearance_mm.toFixed(3) : "—"}
                        </td>
                        <td className="align-right mono num nowrap">
                          {pair.intersection_volume_mm3 !== null
                            ? pair.intersection_volume_mm3.toFixed(3)
                            : "0.000"}
                        </td>
                        <td className="align-right nowrap" onClick={(e) => e.stopPropagation()}>
                          <RowActionMenu
                            menuLabel={`Actions for ${pair.solid_a} vs ${pair.solid_b}`}
                            primary={
                              canEditEng
                                ? {
                                    label: "Save rule",
                                    onClick: () =>
                                      openSaveRuleDrawer({ solidA: pair.solid_a, solidB: pair.solid_b }),
                                  }
                                : {
                                    label: "Inspect",
                                    onClick: () => inspectClashPair(pair),
                                  }
                            }
                            overflow={
                              canEditEng
                                ? [
                                    {
                                      label: "Inspect measurement",
                                      onClick: () => inspectClashPair(pair),
                                    },
                                  ]
                                : []
                            }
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

      {/* Populated Saved Fit Rules Table */}
      {isLiveServerConnected && (savedFitRules.length > 0 || rulesRunResult) && (
        <div className="card" data-testid="saved-fit-rules-card">
          <div className="card-header" style={{ flexWrap: "wrap", gap: 8 }}>
            <h2 className="card-title">
              <ShieldCheck size={14} />
              <span>Saved Fit Rules ({savedFitRules.length})</span>
            </h2>
            <div style={{ display: "flex", gap: 6, flexWrap: "wrap" }}>
              {canEditEng && (
                <button
                  type="button"
                  className="btn"
                  data-testid="add-fit-rule-btn"
                  onClick={() => openSaveRuleDrawer()}
                >
                  <Plus size={12} />
                  <span>Save Fit Rule</span>
                </button>
              )}
              <button
                type="button"
                className="btn btn-primary"
                data-testid="run-all-fit-rules-btn"
                disabled={!canRunChecks || runningFitRules || !selectedFileId || savedFitRules.length === 0}
                onClick={() => void handleRunAllFitRules()}
              >
                <Play size={12} />
                <span>{runningFitRules ? "Running Rules…" : "Run All Rules"}</span>
              </button>
            </div>
          </div>

          {rulesRunResult && (
            <div
              className={`banner ${rulesRunResult.passed ? "banner-ok" : "banner-error"}`}
              style={{ margin: "10px 12px 0" }}
              data-testid="fit-rules-run-results"
            >
              {rulesRunResult.passed ? (
                <CheckCircle2 size={15} style={{ color: "var(--status-green)", flexShrink: 0 }} />
              ) : (
                <ShieldAlert size={15} style={{ color: "var(--status-red)", flexShrink: 0 }} />
              )}
              <span>
                Latest Run ({rulesRunResult.run_id}): <strong>{rulesRunResult.passed_count} passed</strong>,{" "}
                <strong>{rulesRunResult.failed_count} failed</strong> across {rulesRunResult.rules_evaluated} rule(s).
              </span>
            </div>
          )}

          {savedFitRules.length > 0 && (
            <div
              className="table-wrap"
              style={{ ["--cell-py" as string]: "5px", ["--cell-px" as string]: "6px" }}
            >
              <table className="data-table">
                <thead>
                  <tr>
                    <th>Rule</th>
                    <th>Part</th>
                    <th>Solids</th>
                    <th className="align-right">Window (mm)</th>
                    <th>ECO Gate</th>
                    <th>Last Verdict</th>
                    <th className="align-right">Actions</th>
                  </tr>
                </thead>
                <tbody>
                  {savedFitRules.map((rule) => {
                    const persistedResult = (() => {
                      for (const run of fitRunHistory) {
                        const arr =
                          run.results && Array.isArray((run.results as Record<string, unknown>).results)
                            ? ((run.results as Record<string, unknown>).results as Array<Record<string, unknown>>)
                            : null;
                        const hit = arr?.find((item) => item.rule_id === rule.rule_id);
                        if (hit) {
                          return {
                            passed: Boolean(hit.passed),
                            least_clearance_mm:
                              typeof hit.least_clearance_mm === "number" ? hit.least_clearance_mm : null,
                            summary: typeof hit.summary === "string" ? hit.summary : undefined,
                            error: typeof hit.error === "string" ? hit.error : undefined,
                          };
                        }
                      }
                      return undefined;
                    })();
                    const latest =
                      rulesRunResult?.results.find((r) => r.rule_id === rule.rule_id) ?? persistedResult;
                    return (
                      <tr key={rule.rule_id} data-testid={`fit-rule-row-${rule.rule_id}`}>
                        <td style={{ fontWeight: 650 }}>{rule.name}</td>
                        <td className="mono">{rule.part_id}</td>
                        <td className="mono" style={{ fontSize: "var(--text-xs)" }}>
                          {rule.solid_a} ↔ {rule.solid_b}
                        </td>
                        <td className="align-right mono num">
                          {rule.min_clearance_mm.toFixed(2)}
                          {rule.max_clearance_mm !== null && rule.max_clearance_mm !== undefined
                            ? ` – ${rule.max_clearance_mm.toFixed(2)}`
                            : "+"}
                        </td>
                        <td>
                          <span className={`badge ${rule.gate_eco ? "badge-amber" : "badge-neutral"}`}>
                            {rule.gate_eco ? "Gates ECO" : "Advisory"}
                          </span>
                        </td>
                        <td>
                          {latest ? (
                            <span
                              className={`status-signal ${
                                latest.passed ? "ok" : "err"
                              } mono`}
                              title={latest.summary || latest.error}
                            >
                              <span className="dot" />
                              <span>
                                {latest.passed ? "Pass" : "Fail"}
                                {latest.least_clearance_mm !== null && latest.least_clearance_mm !== undefined
                                  ? ` (${latest.least_clearance_mm.toFixed(2)} mm)`
                                  : ""}
                              </span>
                            </span>
                          ) : (
                            <span className="status-signal neutral">
                              <span className="dot" />
                              <span>Not run</span>
                            </span>
                          )}
                        </td>
                        <td className="align-right nowrap">
                          {canEditEng ? (
                            <RowActionMenu
                              menuLabel={`Actions for rule ${rule.name}`}
                              primary={{
                                label: "Edit",
                                onClick: () => openSaveRuleDrawer({ rule }),
                              }}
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
                          ) : (
                            <span style={{ fontSize: "var(--text-xs)", color: "var(--text-muted)" }}>
                              View only
                            </span>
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
      )}

      {/* Fit Check Results Table (shown above registry when populated) */}
      {displayedPairs.length > 0 && (
      <div className="card" data-testid="fit-results-card">
        <div className="card-header">
          <h2 className="card-title">
            <Ruler size={14} />
            <span>Clearance Results ({displayedPairs.length})</span>
          </h2>
          <span className="badge badge-neutral mono">Pose: {pose === "seated" ? "Seated" : "Apart"}</span>
        </div>
          <div className="table-wrap">
            <table className="data-table" data-testid="fit-results-table">
              <thead>
                <tr>
                  <th>Check</th>
                  <th>Pair</th>
                  <th>Verdict</th>
                  <th className="align-right">Measured Gap</th>
                  <th className="align-right">Target Window</th>
                  <th className="align-right">Actions</th>
                </tr>
              </thead>
              <tbody>
                {displayedPairs.map((pair) => {
                  const gap = pose === "seated" ? pair.seatedGapMm : pair.apartGapMm;
                  const isSelected = pair.id === selectedId;
                  const signalClass =
                    pair.status === "in_range"
                      ? "ok"
                      : pair.status === "interference"
                        ? "err"
                        : pair.status === "tight"
                          ? "warn"
                          : "neutral";
                  const statusText =
                    pair.status === "in_range"
                      ? "Pass"
                      : pair.status === "interference"
                        ? "Interference"
                        : pair.status === "tight"
                          ? "Tight"
                          : "Unmeasured";
                  return (
                    <tr
                      key={pair.id}
                      data-testid={`fit-result-${pair.id}`}
                      className={isSelected ? "selected" : undefined}
                      style={{ cursor: "pointer" }}
                      onClick={() => selectPair(pair)}
                    >
                      <td className="mono nowrap" style={{ fontWeight: 650 }}>
                        {pair.id}
                      </td>
                      <td>
                        <div style={{ fontWeight: 600 }}>
                          {pair.movingPart} <span style={{ color: "var(--text-muted)" }}>↔</span> {pair.fixedPart}
                        </div>
                        <div style={{ fontSize: "var(--text-xs)", color: "var(--text-secondary)" }}>
                          {pair.sentence}
                        </div>
                      </td>
                      <td className="nowrap">
                        <span className={`status-signal ${signalClass}`}>
                          <span className="dot" />
                          <span>{statusText}</span>
                        </span>
                      </td>
                      <td className="align-right mono num nowrap" style={{ fontWeight: 650 }}>
                        {formatDualLength(gap, unitDisplay)}
                        {pair.interferenceMm3 !== undefined && pair.interferenceMm3 > 0 && (
                          <div style={{ fontSize: "var(--text-xs)", color: "var(--status-red)", fontWeight: 500 }}>
                            {pair.interferenceMm3.toFixed(2)} mm³ overlap
                          </div>
                        )}
                      </td>
                      <td className="align-right mono num nowrap" style={{ color: "var(--text-secondary)" }}>
                        {pair.targetRangeMm[0].toFixed(2)}–{pair.targetRangeMm[1].toFixed(2)} mm
                      </td>
                      <td className="align-right nowrap" onClick={(e) => e.stopPropagation()}>
                        <RowActionMenu
                          menuLabel={`Actions for ${pair.id}`}
                          primary={{
                            label: "Inspect",
                            onClick: () => selectPair(pair),
                          }}
                          overflow={
                            isLiveServerConnected && canEditEng
                              ? [
                                  {
                                    label: "Save as Fit Rule",
                                    onClick: () =>
                                      openSaveRuleDrawer({
                                        solidA: pair.movingPart,
                                        solidB: pair.fixedPart,
                                      }),
                                  },
                                ]
                              : []
                          }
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

      {/* CAD Digest Integrity Registry */}
      <div className="card" data-testid="cad-digest-registry">
        <div className="card-header">
          <h2 className="card-title">CAD Digest Integrity Registry</h2>
          {isLiveServerConnected ? (
            <span
              className={`badge ${
                totalRegistryRows > 0 && totalRegistryVerified === totalRegistryRows
                  ? "badge-green"
                  : totalRegistryVerified > 0
                    ? "badge-teal"
                    : "badge-neutral"
              }`}
            >
              {totalRegistryRows > 0
                ? `${totalRegistryVerified} / ${totalRegistryRows} Verified`
                : "0 / 0 Verified"}
            </span>
          ) : (
            <span className="badge badge-green">
              {DEMO_ENGINEERING_PARTS.length} / {DEMO_ENGINEERING_PARTS.length} Verified
            </span>
          )}
        </div>
        {!isLiveServerConnected ? (
          <div className="table-wrap">
            <table className="data-table">
              <thead>
                <tr>
                  <th>Part</th>
                  <th>Revision</th>
                  <th>Integrity</th>
                </tr>
              </thead>
              <tbody>
                {DEMO_ENGINEERING_PARTS.map((p) => (
                  <tr key={p.id}>
                    <td>
                      <span className="mono" style={{ fontWeight: 650 }}>{p.id}</span> · {p.name}
                    </td>
                    <td className="mono">Rev {p.revision}</td>
                    <td title={`SHA-256: ${p.cadSha256}`}>
                      <span className="status-signal ok">
                        <span className="dot" />
                        <span>Digest verified</span>
                      </span>
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        ) : liveItems.length === 0 && liveCadFiles.length === 0 ? (
          <div className="card-body" style={{ fontSize: "var(--text-sm)", color: "var(--text-secondary)" }}>
            No CAD items or uploaded 3D files found in <strong className="mono">{activeTenant}</strong> yet.
          </div>
        ) : (
          <div className="table-wrap">
            <table className="data-table">
              <thead>
                <tr>
                  <th>Part / Vault File</th>
                  <th>Kind</th>
                  <th>Integrity</th>
                </tr>
              </thead>
              <tbody>
                {liveItems.map((it) => {
                  const digest = it.cad_digest?.trim() ?? "";
                  const matchedFile = findVerifiedVaultFileForItem(it);
                  return (
                    <tr key={it.id} data-testid={`cad-digest-row-${it.id}`}>
                      <td>
                        <span className="mono" style={{ fontWeight: 650 }}>{it.id}</span> · {it.name}
                      </td>
                      <td>
                        <span className="badge badge-neutral">Part</span>
                      </td>
                      <td
                        title={
                          matchedFile
                            ? `Verified against ${matchedFile.filename} (SHA-256: ${matchedFile.sha256})`
                            : digest
                              ? `Unverified digest (${digest}) — no matching tenant vault SHA-256`
                              : "No CAD digest linked"
                        }
                      >
                        {matchedFile ? (
                          <span className="status-signal ok">
                            <span className="dot" />
                            <span>Digest verified</span>
                          </span>
                        ) : digest ? (
                          <span className="status-signal warn">
                            <span className="dot" />
                            <span>Unverified</span>
                          </span>
                        ) : (
                          <span className="status-signal neutral">
                            <span className="dot" />
                            <span>No CAD digest</span>
                          </span>
                        )}
                      </td>
                    </tr>
                  );
                })}
                {liveCadFiles.map((f) => (
                  <tr key={f.file_id}>
                    <td className="mono" style={{ fontWeight: 650 }}>{f.filename}</td>
                    <td>
                      <span className="badge badge-teal">Vault File</span>
                    </td>
                    <td title={f.sha256 ? `SHA-256: ${f.sha256}` : "Missing file SHA-256"}>
                      {f.sha256 ? (
                        <span className="status-signal ok">
                          <span className="dot" />
                          <span>SHA-256 tracked</span>
                        </span>
                      ) : (
                        <span className="status-signal warn">
                          <span className="dot" />
                          <span>Unverified</span>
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

      {/* Empty Saved Fit Rules & Clearance Results summaries (kept below primary table) */}
      {isLiveServerConnected && savedFitRules.length === 0 && !rulesRunResult && (
        <div
          className="card"
          data-testid="saved-fit-rules-card"
          style={{
            padding: "7px 12px",
            display: "flex",
            alignItems: "center",
            justifyContent: "space-between",
            gap: 10,
            flexWrap: "wrap",
          }}
        >
          <div style={{ display: "inline-flex", alignItems: "center", gap: 8, fontSize: "var(--text-xs)" }}>
            <ShieldCheck size={14} style={{ color: "var(--text-muted)" }} />
            <strong style={{ color: "var(--text-primary)" }}>Saved Fit Rules (0)</strong>
            <span style={{ color: "var(--text-secondary)" }}>
              No clearance rules saved yet.
            </span>
          </div>
          <div style={{ display: "flex", gap: 6, flexWrap: "wrap" }}>
            {canEditEng && (
              <button
                type="button"
                className="btn"
                style={{ padding: "3px 8px", fontSize: "var(--text-xs)" }}
                data-testid="add-fit-rule-btn"
                onClick={() => openSaveRuleDrawer()}
              >
                <Plus size={12} />
                <span>Save Fit Rule</span>
              </button>
            )}
            <button
              type="button"
              className="btn"
              style={{ padding: "3px 8px", fontSize: "var(--text-xs)" }}
              data-testid="run-all-fit-rules-btn"
              disabled
              onClick={() => void handleRunAllFitRules()}
            >
              <Play size={12} />
              <span>Run All Rules</span>
            </button>
          </div>
        </div>
      )}
      {displayedPairs.length === 0 && (
        <div
          className="card"
          data-testid="fit-results-card"
          style={{
            padding: "7px 12px",
            display: "flex",
            alignItems: "center",
            justifyContent: "space-between",
            gap: 10,
            flexWrap: "wrap",
          }}
        >
          <div style={{ display: "inline-flex", alignItems: "center", gap: 8, fontSize: "var(--text-xs)" }}>
            <Ruler size={14} style={{ color: "var(--text-muted)" }} />
            <strong style={{ color: "var(--text-primary)" }}>Clearance Results (0)</strong>
            <span style={{ color: "var(--text-secondary)" }}>
              Run a clearance check above to measure solid-to-solid gaps.
            </span>
          </div>
          <span className="badge badge-neutral mono">Pose: {pose === "seated" ? "Seated" : "Apart"}</span>
        </div>
      )}

      {/* Persisted Fit Run History */}
      {isLiveServerConnected && (
        <div className="card" data-testid="fit-run-history-card">
          <div className="card-header">
            <h2 className="card-title">
              <History size={14} />
              <span>Fit &amp; Clash Run History</span>
            </h2>
            <span className="badge badge-neutral mono">{fitRunHistory.length} runs</span>
          </div>
          {fitRunHistory.length === 0 ? (
            <div className="card-body" style={{ fontSize: "var(--text-sm)", color: "var(--text-secondary)" }}>
              No persisted clash scans or fit-rule runs recorded yet. Run an all-pairs clash scan or saved fit rules above.
            </div>
          ) : (
            <div className="table-wrap">
              <table className="data-table">
                <thead>
                  <tr>
                    <th>Run ID</th>
                    <th>Part</th>
                    <th>Verdict</th>
                    <th>Run By</th>
                    <th>Recorded</th>
                    <th className="align-right">Actions</th>
                  </tr>
                </thead>
                <tbody>
                  {fitRunHistory.slice(0, 20).map((run) => {
                    const v = (run.verdict || "").toLowerCase();
                    const signalClass =
                      v === "pass"
                        ? "ok"
                        : v === "warn" || v === "tight"
                          ? "warn"
                          : "err";
                    const inspectRun = () =>
                      inspect({
                        id: run.run_id,
                        kind: "Persisted Fit Run",
                        area: "engineering",
                        title: `${run.part_id || run.file_id} · ${run.verdict.toUpperCase()}`,
                        status: {
                          label: run.verdict.toUpperCase(),
                          tone: v === "pass" ? "green" : v === "warn" ? "orange" : "red",
                        },
                        deepLink: `bomcad://${activeTenant}/engineering/fit/runs/${run.run_id}`,
                        sections: [
                          {
                            title: "Run Metadata",
                            items: [
                              { label: "Run ID", value: run.run_id, mono: true },
                              { label: "Part ID", value: run.part_id || "—", mono: true },
                              { label: "Model File", value: run.file_id || "—", mono: true },
                              { label: "Actor", value: run.actor_id || "—" },
                              { label: "Recorded", value: run.created_at.slice(0, 19).replace("T", " "), mono: true },
                            ],
                          },
                        ],
                      });
                    return (
                      <tr key={run.run_id} style={{ cursor: "pointer" }} onClick={inspectRun}>
                        <td className="mono" style={{ fontWeight: 650 }}>{run.run_id}</td>
                        <td className="mono">{run.part_id || "—"}</td>
                        <td>
                          <span className={`status-signal ${signalClass}`}>
                            <span className="dot" />
                            <span>{v === "pass" ? "Pass" : v === "warn" ? "Tight" : "Fail"}</span>
                          </span>
                        </td>
                        <td>{run.actor_id || "—"}</td>
                        <td className="mono" style={{ fontSize: "var(--text-xs)" }}>
                          {run.created_at.slice(0, 16).replace("T", " ")}
                        </td>
                        <td className="align-right nowrap" onClick={(e) => e.stopPropagation()}>
                          <RowActionMenu
                            menuLabel={`Actions for run ${run.run_id}`}
                            primary={{
                              label: "Inspect",
                              onClick: inspectRun,
                            }}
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

      {/* Save / Edit Fit Rule Drawer */}
      <DrawerModal
        open={ruleDrawerOpen}
        onClose={() => setRuleDrawerOpen(false)}
        title={editingRuleId ? "Edit Saved Fit Rule" : "Save Clearance Fit Rule"}
        subtitle="Persist a reusable solid-to-solid clearance requirement that can automatically gate ECO approval."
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
              <span>{savingRule ? "Saving…" : "Save Fit Rule"}</span>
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
            <span>Rule Name</span>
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
            <span>Part ID</span>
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
              <span>Solid A</span>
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
              <span>Solid B</span>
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
              <span>Min Clearance (mm)</span>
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
              <span>Max Clearance (mm, opt.)</span>
              <input
                type="number"
                step="0.01"
                className="input mono num"
                placeholder="No upper limit"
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
            <span>Gate ECO approval if this clearance rule fails</span>
          </label>
        </form>
      </DrawerModal>
    </>
  );
}
