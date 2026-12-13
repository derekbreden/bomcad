import { useEffect, useMemo, useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { CheckCircle2, Play, Ruler, TriangleAlert, Upload, XCircle } from "lucide-react";
import { bomcadApi } from "../../api/client";
import { useQueryErrorToast } from "../../api/useQueryErrorToast";
import { isLocalDirectCadFormat, requiresServerCadConversion } from "../../components/BomcadViewer3D";
import { DEMO_ENGINEERING_PARTS } from "../../data/demoWorkspace";
import { arrayBufferToBase64, formatDualLength } from "../../lib/format";
import { useAppState } from "../../state/AppStateContext";
import type { ItemRecord, TenantFileMeta } from "../../types/domain";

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
  const {
    activeTenant,
    isLiveServerConnected,
    liveAuthenticated,
    selectedCadFileId: ctxSelectedCadFileId,
    setSelectedCadFileId: setCtxSelectedCadFileId,
    unitDisplay,
    inspect,
    pushToast,
    reportApiError,
  } = useAppState();
  const [pose, setPose] = useState<"seated" | "apart">("seated");
  const [selectedId, setSelectedId] = useState<string>(OFFLINE_FIT_PAIRS[0].id);

  // Live clearance fit check form & results
  const [partA, setPartA] = useState("");
  const [partB, setPartB] = useState("");
  const [minClearanceMm, setMinClearanceMm] = useState("0.15");
  const [selectedFileId, setSelectedFileId] = useState("");
  const [runningFit, setRunningFit] = useState(false);
  const [uploadingModel, setUploadingModel] = useState(false);
  const [liveResults, setLiveResults] = useState<FitCheckPair[]>([]);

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

  const liveItems = useMemo<ItemRecord[]>(
    () => (itemsQuery.data?.items ?? []).filter((i) => !i.archived).map((i) => i.data),
    [itemsQuery.data],
  );
  const liveCadFiles = useMemo<TenantFileMeta[]>(
    () =>
      (filesQuery.data?.files ?? []).filter(
        (f) => isLocalDirectCadFormat(f.filename) || requiresServerCadConversion(f.filename),
      ),
    [filesQuery.data],
  );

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
    setSelectedFileId("");
    setPartA("");
    setPartB("");
  }, [activeTenant]);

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

  const liveDigestVerifiedCount = liveItems.filter(
    (it) => typeof it.cad_digest === "string" && it.cad_digest.trim().length > 0,
  ).length;

  return (
    <>
      <div className="view-header">
        <div>
          <h1 className="view-title">Fit & Verification Checks</h1>
          <p className="view-subtitle">
            Failures listed first in plain sentences — automated 3D interference, tight, and in-range clearance checks across assembly solids.
          </p>
        </div>
        <div className="view-actions">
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

      {/* Live Clearance Fit Check Runner */}
      {isLiveServerConnected && (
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
            </div>
          </div>
          <div
            className="card-body"
            style={{
              display: "grid",
              gridTemplateColumns: "repeat(auto-fit, minmax(175px, 1fr))",
              gap: 10,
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
            <label className="form-field">
              <span>Solid A (Moving)</span>
              {solidNames.length >= 2 ? (
                <select
                  className="select mono"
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
            <label className="form-field">
              <span>Solid B (Fixed)</span>
              {solidNames.length >= 2 ? (
                <select
                  className="select mono"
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
            <div>
              <button
                type="button"
                className="btn btn-primary"
                data-testid="run-cad-fit-btn"
                style={{ width: "100%" }}
                disabled={runningFit || !selectedFileId}
                onClick={() => void handleRunLiveFit()}
              >
                <Play size={13} />
                <span>{runningFit ? "Measuring…" : "Run Clearance Fit Check"}</span>
              </button>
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
      )}

      {/* Fit Check Results List */}
      <div style={{ display: "flex", flexDirection: "column", gap: "var(--gap-sm)" }}>
        {displayedPairs.length === 0 ? (
          <div className="card">
            <div className="card-body" style={{ fontSize: "var(--text-sm)", color: "var(--text-secondary)" }}>
              No clearance fit checks recorded in this session yet. Choose Part A, Part B, minimum clearance (mm), and an optional uploaded 3D model above, then click <strong>Run Clearance Fit Check</strong>.
            </div>
          </div>
        ) : (
          displayedPairs.map((pair) => {
            const gap = pose === "seated" ? pair.seatedGapMm : pair.apartGapMm;
            const isSelected = pair.id === selectedId;
            const color =
              pair.status === "interference"
                ? "var(--status-red)"
                : pair.status === "tight"
                  ? "var(--status-orange)"
                  : pair.status === "unmeasured"
                    ? "var(--text-muted)"
                    : "var(--status-green)";
            return (
              <div
                key={pair.id}
                className="card"
                data-testid={`fit-result-${pair.id}`}
                onClick={() => selectPair(pair)}
                style={{
                  cursor: "pointer",
                  borderColor: isSelected ? "var(--selection-amber)" : undefined,
                  boxShadow: isSelected ? "0 0 0 1px var(--selection-amber)" : undefined,
                }}
              >
                <div
                  className="card-body"
                  style={{
                    display: "flex",
                    alignItems: "center",
                    justifyContent: "space-between",
                    gap: 16,
                    flexWrap: "wrap",
                  }}
                >
                  <div style={{ display: "flex", alignItems: "flex-start", gap: 10, minWidth: 0, flex: 1 }}>
                    {pair.status === "interference" ? (
                      <XCircle size={18} style={{ color, flexShrink: 0, marginTop: 2 }} />
                    ) : pair.status === "tight" || pair.status === "unmeasured" ? (
                      <TriangleAlert size={18} style={{ color, flexShrink: 0, marginTop: 2 }} />
                    ) : (
                      <CheckCircle2 size={18} style={{ color, flexShrink: 0, marginTop: 2 }} />
                    )}
                    <div>
                      <div style={{ display: "flex", alignItems: "center", gap: 8, flexWrap: "wrap" }}>
                        <span className="mono" style={{ fontWeight: 700 }}>{pair.id}</span>
                        <span style={{ fontWeight: 600 }}>{pair.movingPart}</span>
                        <span style={{ color: "var(--text-muted)" }}>vs</span>
                        <span>{pair.fixedPart}</span>
                        <span
                          className={`badge ${
                            pair.status === "in_range"
                              ? "badge-green"
                              : pair.status === "interference"
                                ? "badge-red"
                                : pair.status === "tight"
                                  ? "badge-orange"
                                  : "badge-neutral"
                          }`}
                        >
                          {pair.status === "in_range"
                            ? "PASS"
                            : pair.status === "interference"
                              ? "INTERFERENCE"
                              : pair.status === "tight"
                                ? "TIGHT"
                                : "UNMEASURED"}
                        </span>
                      </div>
                      <div style={{ fontSize: "var(--text-sm)", color: "var(--text-secondary)", marginTop: 3 }}>
                        {pair.sentence}
                      </div>
                    </div>
                  </div>

                  <div style={{ textAlign: "right", minWidth: 190 }}>
                    <div className="mono num" style={{ fontSize: "var(--text-md)", fontWeight: 700, color }}>
                      <Ruler size={12} style={{ verticalAlign: "middle", marginRight: 4 }} />
                      {formatDualLength(gap, unitDisplay)}
                    </div>
                    <div className="mono" style={{ fontSize: "var(--text-xs)", color: "var(--text-muted)" }}>
                      Target {pair.targetRangeMm[0].toFixed(2)}–{pair.targetRangeMm[1].toFixed(2)} mm
                      {pair.interferenceMm3 !== undefined && pair.interferenceMm3 > 0
                        ? ` · Overlap ${pair.interferenceMm3.toFixed(2)} mm³`
                        : ""}
                    </div>
                  </div>
                </div>
              </div>
            );
          })
        )}
      </div>

      {/* CAD Digest Integrity Registry */}
      <div className="card" data-testid="cad-digest-registry">
        <div className="card-header">
          <h2 className="card-title">CAD Digest Integrity Registry</h2>
          {isLiveServerConnected ? (
            <span
              className={`badge ${
                liveItems.length > 0 && liveDigestVerifiedCount === liveItems.length
                  ? "badge-green"
                  : liveDigestVerifiedCount > 0 || liveCadFiles.length > 0
                    ? "badge-teal"
                    : "badge-neutral"
              }`}
            >
              {liveItems.length > 0
                ? `${liveDigestVerifiedCount} / ${liveItems.length} Items SHA-256 Verified`
                : `${liveCadFiles.length} Vault Files Tracked`}
            </span>
          ) : (
            <span className="badge badge-green">4 / 4 SHA-256 Verified</span>
          )}
        </div>
        <div className="card-body" style={{ display: "grid", gap: 8 }}>
          {!isLiveServerConnected ? (
            DEMO_ENGINEERING_PARTS.map((p) => (
              <div
                key={p.id}
                style={{
                  display: "flex",
                  justifyContent: "space-between",
                  alignItems: "center",
                  borderBottom: "1px solid var(--border-hairline)",
                  paddingBottom: 6,
                  fontSize: "var(--text-sm)",
                }}
              >
                <span>
                  <strong className="mono">{p.id}</strong> · {p.name} (Rev {p.revision})
                </span>
                <span className="mono" style={{ color: "var(--text-muted)", fontSize: "var(--text-xs)" }}>
                  sha256:{p.cadSha256.slice(0, 20)}…
                </span>
              </div>
            ))
          ) : liveItems.length === 0 && liveCadFiles.length === 0 ? (
            <div style={{ fontSize: "var(--text-sm)", color: "var(--text-secondary)" }}>
              No CAD items or uploaded 3D files found in <strong className="mono">{activeTenant}</strong> yet.
            </div>
          ) : (
            <>
              {liveItems.map((it) => {
                const digest = it.cad_digest?.trim() ?? "";
                return (
                  <div
                    key={it.id}
                    style={{
                      display: "flex",
                      justifyContent: "space-between",
                      alignItems: "center",
                      borderBottom: "1px solid var(--border-hairline)",
                      paddingBottom: 6,
                      fontSize: "var(--text-sm)",
                      gap: 8,
                      flexWrap: "wrap",
                    }}
                  >
                    <span>
                      <strong className="mono">{it.id}</strong> · {it.name}
                    </span>
                    {digest ? (
                      <span className="mono" style={{ color: "var(--status-green)", fontSize: "var(--text-xs)" }}>
                        sha256:{digest.slice(0, 20)}…
                      </span>
                    ) : (
                      <span className="badge badge-neutral mono">No CAD Digest</span>
                    )}
                  </div>
                );
              })}
              {liveCadFiles.map((f) => (
                <div
                  key={f.file_id}
                  style={{
                    display: "flex",
                    justifyContent: "space-between",
                    alignItems: "center",
                    borderBottom: "1px solid var(--border-hairline)",
                    paddingBottom: 6,
                    fontSize: "var(--text-sm)",
                    gap: 8,
                    flexWrap: "wrap",
                  }}
                >
                  <span>
                    <strong className="mono">{f.filename}</strong>{" "}
                    <span className="badge badge-teal mono">Vault File</span>
                  </span>
                  <span className="mono" style={{ color: "var(--text-muted)", fontSize: "var(--text-xs)" }}>
                    sha256:{f.sha256.slice(0, 20)}…
                  </span>
                </div>
              ))}
            </>
          )}
        </div>
      </div>
    </>
  );
}
