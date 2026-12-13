import { useState } from "react";
import { CheckCircle2, Ruler, TriangleAlert, XCircle } from "lucide-react";
import { DEMO_ENGINEERING_PARTS } from "../../data/demoWorkspace";
import { formatDualLength } from "../../lib/format";
import { useAppState } from "../../state/AppStateContext";

interface FitCheckPair {
  id: string;
  movingPart: string;
  fixedPart: string;
  status: "interference" | "tight" | "in_range";
  seatedGapMm: number;
  apartGapMm: number;
  targetRangeMm: [number, number];
  sentence: string;
}

const FIT_PAIRS: FitCheckPair[] = [
  {
    id: "FIT-001",
    movingPart: "PRT-SHF-405 (Drive Spindle Shaft)",
    fixedPart: "PRT-MNT-401 (Pump Housing Manifold)",
    status: "interference",
    seatedGapMm: -0.04,
    apartGapMm: 0.42,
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
    targetRangeMm: [0.03, 0.12],
    sentence: "Bearing bore clearance sits squarely inside H7/g6 slip-fit envelope.",
  },
];

export function FitChecksView() {
  const { activeTenant, unitDisplay, inspect } = useAppState();
  const [pose, setPose] = useState<"seated" | "apart">("seated");
  const [selectedId, setSelectedId] = useState<string>(FIT_PAIRS[0].id);

  const selectPair = (pair: FitCheckPair) => {
    setSelectedId(pair.id);
    const gap = pose === "seated" ? pair.seatedGapMm : pair.apartGapMm;
    inspect({
      id: pair.id,
      kind: "Fit Clearance Check",
      area: "engineering",
      title: `${pair.movingPart.split(" ")[0]} ↔ ${pair.fixedPart.split(" ")[0]}`,
      status: {
        label: pair.status === "in_range" ? "In Range" : pair.status === "tight" ? "Tight" : "Interference",
        tone: pair.status === "in_range" ? "green" : pair.status === "tight" ? "orange" : "red",
      },
      deepLink: `bomcad://${activeTenant}/engineering/fit/${pair.id}`,
      sections: [
        {
          title: "Clearance Readout",
          items: [
            { label: "Moving Side", value: pair.movingPart },
            { label: "Fixed Side", value: pair.fixedPart },
            { label: `Gap (${pose})`, value: formatDualLength(gap, unitDisplay), mono: true, tone: gap < 0 ? "red" : "green" },
            {
              label: "Target Window",
              value: `${pair.targetRangeMm[0].toFixed(2)} – ${pair.targetRangeMm[1].toFixed(2)} mm`,
              mono: true,
            },
          ],
        },
      ],
    });
  };

  return (
    <>
      <div className="view-header">
        <div>
          <h1 className="view-title">Fit & Verification Checks</h1>
          <p className="view-subtitle">
            Failures listed first in plain sentences — color-coded interference, tight, and in-range clearance checks.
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

      <div style={{ display: "flex", flexDirection: "column", gap: "var(--gap-sm)" }}>
        {FIT_PAIRS.map((pair) => {
          const gap = pose === "seated" ? pair.seatedGapMm : pair.apartGapMm;
          const isSelected = pair.id === selectedId;
          const color =
            pair.status === "interference"
              ? "var(--status-red)"
              : pair.status === "tight"
                ? "var(--status-orange)"
                : "var(--status-green)";
          return (
            <div
              key={pair.id}
              className="card"
              onClick={() => selectPair(pair)}
              style={{
                cursor: "pointer",
                borderColor: isSelected ? "var(--selection-amber)" : undefined,
                boxShadow: isSelected ? "0 0 0 1px var(--selection-amber)" : undefined,
              }}
            >
              <div className="card-body" style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 16, flexWrap: "wrap" }}>
                <div style={{ display: "flex", alignItems: "flex-start", gap: 10, minWidth: 0, flex: 1 }}>
                  {pair.status === "interference" ? (
                    <XCircle size={18} style={{ color, flexShrink: 0, marginTop: 2 }} />
                  ) : pair.status === "tight" ? (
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
                    </div>
                    <div style={{ fontSize: "var(--text-sm)", color: "var(--text-secondary)", marginTop: 3 }}>
                      {pair.sentence}
                    </div>
                  </div>
                </div>

                <div style={{ textAlign: "right", minWidth: 180 }}>
                  <div className="mono num" style={{ fontSize: "var(--text-md)", fontWeight: 700, color }}>
                    <Ruler size={12} style={{ verticalAlign: "middle", marginRight: 4 }} />
                    {formatDualLength(gap, unitDisplay)}
                  </div>
                  <div className="mono" style={{ fontSize: "var(--text-xs)", color: "var(--text-muted)" }}>
                    Target {pair.targetRangeMm[0].toFixed(2)}–{pair.targetRangeMm[1].toFixed(2)} mm
                  </div>
                </div>
              </div>
            </div>
          );
        })}
      </div>

      <div className="card">
        <div className="card-header">
          <h2 className="card-title">CAD Digest Integrity Registry</h2>
          <span className="badge badge-green">4 / 4 SHA-256 Verified</span>
        </div>
        <div className="card-body" style={{ display: "grid", gap: 8 }}>
          {DEMO_ENGINEERING_PARTS.map((p) => (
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
          ))}
        </div>
      </div>
    </>
  );
}
