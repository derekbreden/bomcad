import React, { useCallback, useEffect, useMemo, useState } from "react";
import type { ColumnDef } from "@tanstack/react-table";
import { Box, Eye, FolderSync, Layers, RotateCw, Ruler } from "lucide-react";
import { DataTable } from "../../components/DataTable";
import { bomcadApi } from "../../api/client";
import { DEMO_ENGINEERING_PARTS, type EngineeringPart } from "../../data/demoWorkspace";
import { formatDualLength, formatMoney } from "../../lib/format";
import { useAppState } from "../../state/AppStateContext";

const SOLID_OFFSETS_MM: Array<[number, number, number]> = [
  [0, 0, 0],
  [0, 0, 36],
  [-92, 0, 6],
  [88, 12, 10],
];

interface Point3D {
  x: number;
  y: number;
  z: number;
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

export function PartsStageView() {
  const {
    activeTenant,
    isLiveServerConnected,
    unitDisplay,
    setUnitDisplay,
    inspected,
    inspect,
    pushToast,
    reportApiError,
  } = useAppState();
  const [selectedPartId, setSelectedPartId] = useState<string>(DEMO_ENGINEERING_PARTS[0].id);
  const [yaw, setYaw] = useState(34);
  const [pitch, setPitch] = useState(26);
  const [xray, setXray] = useState(false);
  const [showBilletObb, setShowBilletObb] = useState(true);
  const [showStockOverlay, setShowStockOverlay] = useState(true);
  const [dragging, setDragging] = useState<{ x: number; y: number; yaw: number; pitch: number } | null>(null);
  const [syncRoot, setSyncRoot] = useState("./examples/pump-mount");
  const [syncing, setSyncing] = useState(false);

  const selectedPart =
    DEMO_ENGINEERING_PARTS.find((p) => p.id === selectedPartId) ?? DEMO_ENGINEERING_PARTS[0];

  const inspectPart = useCallback(
    (part: EngineeringPart) => {
      const partIdx = DEMO_ENGINEERING_PARTS.findIndex((p) => p.id === part.id);
      const center = SOLID_OFFSETS_MM[partIdx] ?? [0, 0, 0];
      const massKg = (part.volumeCm3 * part.alloyDensityGcm3) / 1000;
      inspect({
        id: part.id,
        kind: `CAD ${part.category}`,
        area: "engineering",
        title: `${part.name} (Rev ${part.revision})`,
        status: {
          label:
            part.fitStatus === "in_range"
              ? "Fit In Range"
              : part.fitStatus === "tight"
                ? "Tight Clearance"
                : "Interference",
          tone: part.fitStatus === "in_range" ? "green" : part.fitStatus === "tight" ? "orange" : "red",
        },
        deepLink: `bomcad://${activeTenant}/engineering/parts/${part.id}`,
        sections: [
          {
            title: "3D Geometry & Dual Dimensions",
            items: [
              {
                label: "Coordinates (X, Y, Z)",
                value: `${formatDualLength(center[0], unitDisplay)}, ${formatDualLength(center[1], unitDisplay)}, ${formatDualLength(center[2], unitDisplay)}`,
                mono: true,
              },
              { label: "OBB X", value: formatDualLength(part.obbMm[0], unitDisplay), mono: true },
              { label: "OBB Y", value: formatDualLength(part.obbMm[1], unitDisplay), mono: true },
              { label: "OBB Z", value: formatDualLength(part.obbMm[2], unitDisplay), mono: true },
              { label: "Billet Stock", value: `${(part.billetMm[0] / 25.4).toFixed(2)} × ${(part.billetMm[1] / 25.4).toFixed(2)} × ${(part.billetMm[2] / 25.4).toFixed(2)} in`, mono: true },
              { label: "Volume / Mass", value: `${part.volumeCm3.toFixed(1)} cm³ · ${massKg.toFixed(2)} kg`, mono: true },
              { label: "MRR / Holes", value: `${part.mrrPct.toFixed(1)}% · ${part.holeCount} holes · ${part.setupCount} setups`, mono: true },
            ],
          },
          {
            title: "Live cad-bridge Stock & Costing",
            items: [
              { label: "Material Alloy", value: part.material },
              { label: "Heat / MTR Lot", value: part.heatLot, mono: true },
              { label: "On Hand / Reserved", value: `${part.stockOnHand} / ${part.stockReserved} EA`, mono: true },
              { label: "On Order", value: `${part.stockOnOrder} EA`, mono: true },
              { label: "Standard Cost", value: formatMoney(part.unitCost), mono: true },
              { label: "CAD SHA-256", value: `${part.cadSha256.slice(0, 16)}…`, mono: true },
            ],
          },
          {
            title: "Clearance Verification",
            items: [
              {
                label: "Min Gap",
                value: `${part.minGapMm.toFixed(2)} mm`,
                mono: true,
                tone: part.minGapMm < 0 ? "red" : part.minGapMm < part.targetGapRangeMm[0] ? "orange" : "green",
              },
              {
                label: "Target Range",
                value: `${part.targetGapRangeMm[0].toFixed(2)} – ${part.targetGapRangeMm[1].toFixed(2)} mm`,
                mono: true,
              },
            ],
          },
        ],
      });
    },
    [activeTenant, inspect, unitDisplay],
  );

  const selectPart = (part: EngineeringPart) => {
    setSelectedPartId(part.id);
    inspectPart(part);
  };

  useEffect(() => {
    if (inspected?.id === selectedPart.id) {
      inspectPart(selectedPart);
    }
  }, [inspected?.id, inspectPart, selectedPart]);

  const handleCadSync = async () => {
    setSyncing(true);
    try {
      const report = await bomcadApi.cadSync(activeTenant, { project_root: syncRoot });
      pushToast({
        tone: "ok",
        title: "CAD-to-ERP bridge synced",
        detail: `Items created: ${String(report.items_created ?? 0)}, updated: ${String(report.items_updated ?? 0)}.`,
      });
    } catch (err) {
      if (isLiveServerConnected) {
        reportApiError("CAD bridge sync", err);
      } else {
        pushToast({
          tone: "warn",
          title: "CAD sync preview mode",
          detail: "Local Studio Preview — start bomcad serve with a valid CAD project_root.",
        });
      }
    } finally {
      setSyncing(false);
    }
  };

  const stageSolids = useMemo(() => {
    return DEMO_ENGINEERING_PARTS.map((part, idx) => ({
      part,
      faces: buildBoxFaces(
        [part.obbMm[0] * 0.62, part.obbMm[1] * 0.62, part.obbMm[2] * 0.62],
        SOLID_OFFSETS_MM[idx],
        yaw,
        pitch,
        1.18,
        330,
        195,
      ),
      billetFaces: buildBoxFaces(
        [part.billetMm[0] * 0.62, part.billetMm[1] * 0.62, part.billetMm[2] * 0.62],
        SOLID_OFFSETS_MM[idx],
        yaw,
        pitch,
        1.18,
        330,
        195,
      ),
      labelPos: projectPoint(
        {
          x: SOLID_OFFSETS_MM[idx][0],
          y: SOLID_OFFSETS_MM[idx][1],
          z: SOLID_OFFSETS_MM[idx][2] + part.obbMm[2] * 0.42,
        },
        yaw,
        pitch,
        1.18,
        330,
        195,
      ),
    }));
  }, [yaw, pitch]);

  const columns = useMemo<ColumnDef<EngineeringPart, unknown>[]>(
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
            <span className="badge badge-neutral mono">Rev {row.original.revision}</span>
          </span>
        ),
      },
      { accessorKey: "material", header: "Material" },
      {
        id: "obb",
        header: `OBB (${unitDisplay})`,
        cell: ({ row }) => (
          <span className="mono num" style={{ fontSize: "var(--text-xs)" }}>
            {formatDualLength(row.original.obbMm[0], unitDisplay)}
          </span>
        ),
      },
      {
        accessorKey: "stockOnHand",
        header: "On Hand / Rsv",
        meta: { align: "right" },
        cell: ({ row }) => (
          <span className="mono num">
            {row.original.stockOnHand} / {row.original.stockReserved}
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
        header: "Fit",
        cell: ({ row }) => {
          const st = row.original.fitStatus;
          return (
            <span
              className={`badge ${
                st === "in_range" ? "badge-green" : st === "tight" ? "badge-orange" : "badge-red"
              }`}
            >
              {st === "in_range" ? "In Range" : st === "tight" ? "Tight" : "Interference"}
            </span>
          );
        },
      },
    ],
    [unitDisplay],
  );

  return (
    <>
      <div className="view-header">
        <div>
          <h1 className="view-title">Parts & 3D Studio Stage</h1>
          <p className="view-subtitle">
            Orbit interactive 3D solids, inspect OBB/billet envelopes, and view live cad-bridge stock overlay.
          </p>
        </div>
        <div className="view-actions">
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
          <input
            className="input mono"
            style={{ width: 190 }}
            value={syncRoot}
            onChange={(e) => setSyncRoot(e.target.value)}
            aria-label="CAD project root path"
          />
          <button type="button" className="btn btn-primary" onClick={handleCadSync} disabled={syncing}>
            <FolderSync size={14} />
            <span>{syncing ? "Syncing…" : "Sync CAD Bridge"}</span>
          </button>
        </div>
      </div>

      {/* Interactive 3D Viewport Stage */}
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
              <strong className="mono">{selectedPart.id}</strong>
              <span>· {selectedPart.name}</span>
            </span>
            <span className="stage-pill mono num">
              OBB {formatDualLength(selectedPart.obbMm[0], unitDisplay)} ×{" "}
              {formatDualLength(selectedPart.obbMm[1], unitDisplay)}
            </span>
          </div>

          <div style={{ display: "flex", gap: 5 }}>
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
            const isSelected = part.id === selectedPart.id;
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
                    stroke={isSelected ? "#FFB224" : "#141B21"}
                    strokeWidth={isSelected ? 2.2 : 1}
                    strokeOpacity={isSelected ? 1 : 0.45}
                  />
                ))}
                {showStockOverlay && (
                  <g transform={`translate(${labelPos.sx.toFixed(1)}, ${labelPos.sy.toFixed(1)})`}>
                    <rect
                      x="-54"
                      y="-24"
                      width="108"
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
          <span>Drag stage to orbit · Click any solid to load into Properties Inspector</span>
          <span className="mono">
            Yaw {Math.round(yaw)}° · Pitch {Math.round(pitch)}°
          </span>
        </div>
      </div>

      {/* Parts Catalog Table */}
      <div className="card">
        <div className="card-header">
          <h2 className="card-title">Assembly Catalog & Live Stock Coverage</h2>
          <span className="badge badge-teal mono">{DEMO_ENGINEERING_PARTS.length} solids</span>
        </div>
        <DataTable
          data={DEMO_ENGINEERING_PARTS}
          columns={columns}
          getRowId={(r) => r.id}
          selectedId={selectedPartId}
          onSelectRow={selectPart}
          searchPlaceholder="Filter parts by ID, alloy, or heat lot…"
        />
      </div>
    </>
  );
}
