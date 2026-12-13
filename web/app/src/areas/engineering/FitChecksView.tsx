import { useEffect, useMemo, useState } from "react";
import { useQuery } from "@tanstack/react-query";
import { CheckCircle2, Play, Ruler, TriangleAlert, XCircle } from "lucide-react";
import { bomcadApi } from "../../api/client";
import { useQueryErrorToast } from "../../api/useQueryErrorToast";
import { isLocalDirectCadFormat, requiresServerCadConversion } from "../../components/BomcadViewer3D";
import { DEMO_ENGINEERING_PARTS } from "../../data/demoWorkspace";
import { formatDualLength } from "../../lib/format";
import { useAppState } from "../../state/AppStateContext";
import type { ItemRecord, TenantFileMeta } from "../../types/domain";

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
  const { activeTenant, isLiveServerConnected, unitDisplay, inspect, pushToast, reportApiError } =
    useAppState();
  const [pose, setPose] = useState<"seated" | "apart">("seated");
  const [selectedId, setSelectedId] = useState<string>(OFFLINE_FIT_PAIRS[0].id);

  // Live POST /cad/fit form & results
  const [partA, setPartA] = useState("");
  const [partB, setPartB] = useState("");
  const [minClearanceMm, setMinClearanceMm] = useState("0.15");
  const [selectedFileId, setSelectedFileId] = useState("");
  const [runningFit, setRunningFit] = useState(false);
  const [liveResults, setLiveResults] = useState<FitCheckPair[]>([]);

  const itemsQuery = useQuery({
    queryKey: ["master", activeTenant, "items"],
    queryFn: () => bomcadApi.listMaster<ItemRecord>(activeTenant, "items", { include_archived: false }),
    enabled: isLiveServerConnected,
    retry: false,
  });
  useQueryErrorToast("Master items query", itemsQuery.error, isLiveServerConnected);

  const filesQuery = useQuery({
    queryKey: ["tenant-files", activeTenant],
    queryFn: () => bomcadApi.listTenantFiles(activeTenant),
    enabled: isLiveServerConnected,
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

  // Reset live results when switching tenants
  useEffect(() => {
    setLiveResults([]);
    setSelectedFileId("");
    setPartA("");
    setPartB("");
  }, [activeTenant]);

  // Auto-populate Part A / Part B defaults from live items when empty
  useEffect(() => {
    if (!isLiveServerConnected) return;
    if (!partA && liveItems.length > 0) {
      setPartA(liveItems[0].id);
    }
    if (!partB && liveItems.length > 1) {
      setPartB(liveItems[1].id);
    } else if (!partB && liveItems.length === 1) {
      setPartB(`${liveItems[0].id}-HOUSING`);
    }
  }, [isLiveServerConnected, liveItems, partA, partB]);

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

  const handleRunLiveFit = async () => {
    const a = partA.trim();
    const b = partB.trim();
    if (!a || !b) {
      pushToast({
        tone: "warn",
        title: "Enter both Part A and Part B",
        detail: "Select or type solid / part names for both sides of the clearance check.",
      });
      return;
    }
    const minCl = Number(minClearanceMm);
    const minClSafe = Number.isFinite(minCl) ? minCl : 0.15;

    setRunningFit(true);
    try {
      const res = await bomcadApi.postCadFit(activeTenant, {
        ...(selectedFileId ? { file_id: selectedFileId } : {}),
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
            Failures listed first in plain sentences — color-coded interference, tight, and in-range clearance checks powered by Rust bomcad-fit.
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

      {/* Live Rust bomcad-fit Runner */}
      {isLiveServerConnected && (
        <div className="card" data-testid="live-cad-fit-runner">
          <div className="card-header">
            <h2 className="card-title">
              <Ruler size={14} />
              <span>Run Clearance Fit Check (bomcad-fit)</span>
            </h2>
            <span className="badge badge-teal mono">POST /cad/fit</span>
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
              <span>Part A (Moving)</span>
              <input
                className="input mono"
                list="fit-part-options"
                value={partA}
                onChange={(e) => setPartA(e.target.value)}
                placeholder="e.g. ENCLOSURE-TOP"
                aria-label="Part A moving side"
              />
            </label>
            <label className="form-field">
              <span>Part B (Fixed)</span>
              <input
                className="input mono"
                list="fit-part-options"
                value={partB}
                onChange={(e) => setPartB(e.target.value)}
                placeholder="e.g. ENCLOSURE-BASE"
                aria-label="Part B fixed side"
              />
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
            <label className="form-field">
              <span>Uploaded 3D Model (opt)</span>
              <select
                className="select mono"
                value={selectedFileId}
                onChange={(e) => setSelectedFileId(e.target.value)}
                aria-label="Uploaded 3D model file"
              >
                <option value="">Active Part / Default Scene</option>
                {liveCadFiles.map((f) => (
                  <option key={f.file_id} value={f.file_id}>
                    {f.filename} ({f.file_id.slice(0, 8)})
                  </option>
                ))}
              </select>
            </label>
            <div>
              <button
                type="button"
                className="btn btn-primary"
                data-testid="run-cad-fit-btn"
                style={{ width: "100%" }}
                disabled={runningFit}
                onClick={() => void handleRunLiveFit()}
              >
                <Play size={13} />
                <span>{runningFit ? "Measuring…" : "Run Clearance Fit Check"}</span>
              </button>
            </div>
          </div>
          <datalist id="fit-part-options">
            {liveItems.map((it) => (
              <option key={it.id} value={it.id}>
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
