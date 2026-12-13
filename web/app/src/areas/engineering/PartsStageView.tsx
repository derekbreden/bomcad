import React, { useCallback, useEffect, useMemo, useState } from "react";
import { useQuery } from "@tanstack/react-query";
import type { ColumnDef } from "@tanstack/react-table";
import {
  AlertTriangle,
  Ban,
  Box,
  CheckCircle2,
  Eye,
  FileText,
  FolderSync,
  Layers,
  RotateCw,
  Ruler,
  ShieldAlert,
} from "lucide-react";
import { DataTable } from "../../components/DataTable";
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
import { formatDualLength, formatMoney } from "../../lib/format";
import { useAppState } from "../../state/AppStateContext";
import type { SapSourceLineage } from "../../types/domain";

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

function buildBkqSapLineage(part: EngineeringPart): SapSourceLineage | undefined {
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

  const isBkqTenant = isHanaSandboxTenant(activeTenant);
  const activeParts = isBkqTenant ? BKQ_ENGINEERING_PARTS : DEMO_ENGINEERING_PARTS;

  const [selectedPartId, setSelectedPartId] = useState<string>(activeParts[0].id);
  const [yaw, setYaw] = useState(34);
  const [pitch, setPitch] = useState(26);
  const [xray, setXray] = useState(false);
  const [showBilletObb, setShowBilletObb] = useState(true);
  const [showStockOverlay, setShowStockOverlay] = useState(true);
  const [dragging, setDragging] = useState<{ x: number; y: number; yaw: number; pitch: number } | null>(null);
  const [syncRoot, setSyncRoot] = useState("./examples/pump-mount");
  const [syncing, setSyncing] = useState(false);
  const [orderBlockMsg, setOrderBlockMsg] = useState<string | null>(null);
  const [validatingOrder, setValidatingOrder] = useState(false);

  useEffect(() => {
    setSelectedPartId(activeParts[0].id);
    setOrderBlockMsg(null);
  }, [activeTenant]);

  const hanaPlmQuery = useQuery({
    queryKey: ["hana-engineering-plm-parts", activeTenant],
    queryFn: () => bomcadApi.getHanaEngineeringPlm(activeTenant),
    enabled: isLiveServerConnected && isBkqTenant,
    retry: false,
  });
  useQueryErrorToast("HANA PLM query", hanaPlmQuery.error, isLiveServerConnected && isBkqTenant);
  void hanaPlmQuery.data;

  const selectedPart =
    activeParts.find((p) => p.id === selectedPartId) ?? activeParts[0];

  const inspectPart = useCallback(
    (part: EngineeringPart) => {
      const partIdx = activeParts.findIndex((p) => p.id === part.id);
      const offsets = isBkqTenant ? BKQ_SOLID_OFFSETS_MM : SOLID_OFFSETS_MM;
      const center = offsets[Math.max(0, partIdx)] ?? [0, 0, 0];
      const massKg = (part.volumeCm3 * part.alloyDensityGcm3) / 1000;
      const sapLineage = isBkqTenant ? buildBkqSapLineage(part) : undefined;

      const extraSections =
        part.id === "BK-HSG-400"
          ? [
              {
                title: "DMS Documents (DRAW / DRAD)",
                items: [
                  { label: "CAD-BK-HSG-400 v03", value: "RL · Released STEP", mono: true, tone: "green" as const },
                  { label: "DRW-BK-HSG-400 v03", value: "RL · Released 2D PDF", mono: true, tone: "green" as const },
                  { label: "DRW-BK-HSG-400 v04", value: "IA · Draft Blocked", mono: true, tone: "red" as const },
                  { label: "MTR Trace", value: "MTR-HL-JP-88412 (B2026-099)", mono: true, tone: "green" as const },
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
            ]
          : part.id === "BK-SEAL-VITON-70"
            ? [
                {
                  title: "Plant Status (T141) & REVLV Drift",
                  items: [
                    { label: "Plant 2010 Stuttgart", value: "MARC.MMSTA=04 (Blocked) · REVLV 03", mono: true, tone: "red" as const },
                    { label: "Plant 1010 Milwaukee", value: "Unblocked · REVLV 01 (DRIFT!)", mono: true, tone: "red" as const },
                    { label: "Plant 3010 Nagoya", value: "MMSTA=02 (Spares Only) · REVLV 02", mono: true, tone: "orange" as const },
                    { label: "Shadow Audit Rule", value: "PLM-CROSS-PLANT-REVLV-DRIFT", mono: true, tone: "red" as const },
                  ],
                },
              ]
            : [];

      inspect({
        id: part.id,
        kind: `CAD ${part.category}`,
        area: "engineering",
        title: `${part.name} (Rev ${part.revision})`,
        status: {
          label:
            part.id === "BK-SEAL-VITON-70"
              ? "MARC.MMSTA=04 Blocked"
              : part.fitStatus === "in_range"
                ? "Fit In Range"
                : part.fitStatus === "tight"
                  ? "Tight Clearance"
                  : "Interference",
          tone:
            part.id === "BK-SEAL-VITON-70"
              ? "red"
              : part.fitStatus === "in_range"
                ? "green"
                : part.fitStatus === "tight"
                  ? "orange"
                  : "red",
        },
        deepLink: `bomcad://${activeTenant}/engineering/parts/${part.id}`,
        sapLineage,
        sections: [
          ...extraSections,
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
    [activeParts, activeTenant, inspect, isBkqTenant, unitDisplay],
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

  const handleTestPlant2010Order = async () => {
    setValidatingOrder(true);
    try {
      if (isLiveServerConnected) {
        await bomcadApi.validateHanaPlantOrder(activeTenant, {
          material: "BK-SEAL-VITON-70",
          plant: "2010",
          order_type: "PO",
          qty: "10",
        });
        setOrderBlockMsg("Order allowed by live server.");
      } else {
        const msg =
          "422 PLANT_MATERIAL_BLOCKED: Blocked by MARC.MMSTA = 04 (T141: Blocked for Procurement & Production, effective 2026-05-01) for BK-SEAL-VITON-70 in Plant 2010.";
        setOrderBlockMsg(msg);
        pushToast({
          tone: "error",
          title: "Order Creation Blocked (422 MARC.MMSTA=04)",
          detail: msg,
        });
      }
    } catch (err) {
      const formatted = formatApiError(err);
      const msg = `${formatted.title}: ${formatted.message}`;
      setOrderBlockMsg(msg);
      reportApiError("Validate Plant 2010 Order (BK-SEAL-VITON-70)", err);
    } finally {
      setValidatingOrder(false);
    }
  };

  const stageSolids = useMemo(() => {
    const boxScale = isBkqTenant ? 0.36 : 0.62;
    const offsets = isBkqTenant ? BKQ_SOLID_OFFSETS_MM : SOLID_OFFSETS_MM;
    return activeParts.map((part, idx) => ({
      part,
      faces: buildBoxFaces(
        [part.obbMm[0] * boxScale, part.obbMm[1] * boxScale, part.obbMm[2] * boxScale],
        offsets[idx % offsets.length],
        yaw,
        pitch,
        1.18,
        330,
        195,
      ),
      billetFaces: buildBoxFaces(
        [part.billetMm[0] * boxScale, part.billetMm[1] * boxScale, part.billetMm[2] * boxScale],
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
          z: offsets[idx % offsets.length][2] + part.obbMm[2] * (isBkqTenant ? 0.28 : 0.42),
        },
        yaw,
        pitch,
        1.18,
        330,
        195,
      ),
    }));
  }, [activeParts, isBkqTenant, yaw, pitch]);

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
              {row.original.id === "BK-SEAL-VITON-70"
                ? "MMSTA 04 Blocked"
                : st === "in_range"
                  ? "In Range"
                  : st === "tight"
                    ? "Tight"
                    : "Interference"}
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
            Orbit interactive 3D solids, inspect OBB/billet envelopes, SAP DMS documents (DRAW/DRAD), AUSP metallurgy & plant governance.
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
          <span className="badge badge-teal mono">{activeParts.length} solids</span>
        </div>
        <DataTable
          data={activeParts}
          columns={columns}
          getRowId={(r) => r.id}
          selectedId={selectedPartId}
          onSelectRow={selectPart}
          searchPlaceholder="Filter parts by ID, alloy, or heat lot…"
        />
      </div>

      {/* SAP HANA PLM: DMS (DRAW/DRAD), Classification (CABN/AUSP), MTR Trace & Plant Status Governance */}
      {isBkqTenant && (
        <div data-testid="hana-plm-panel" style={{ display: "flex", flexDirection: "column", gap: "var(--gap-md)" }}>
          <div className="grid-2">
            {/* DRAW / DRAD Document Info Records */}
            <div className="card" data-testid="hana-dms-card">
              <div className="card-header">
                <h2 className="card-title">
                  <FileText size={14} />
                  <span>SAP DMS Documents (DRAW / DRAD · BK-HSG-400)</span>
                </h2>
                <span className="badge badge-teal mono">RL Released vs IA Blocked</span>
              </div>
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
                    {BKQ_DMS_DOCUMENTS.map((doc) => (
                      <tr
                        key={`${doc.doknr}-${doc.dokvr}`}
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
                            sapLineage: {
                              sourceTable: "DRAW / DRAD / DRAT",
                              sapKey: `${doc.dokar} / ${doc.doknr} / v${doc.dokvr} (${doc.dokst})`,
                              mandt: "100",
                              zzExtensions: {
                                LINKED_OBJECT: doc.linkedObject,
                                SUPPLIER_PACKET: doc.supplierReleasable ? "ALLOWED (RL)" : "BLOCKED (IA)",
                              },
                            },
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
            </div>

            {/* CABN / AUSP Metallurgy & ATEX Classification */}
            <div className="card" data-testid="hana-ausp-card">
              <div className="card-header">
                <h2 className="card-title">
                  <Layers size={14} />
                  <span>Classification (CABN / AUSP · {BKQ_AUSP_CLASSIFICATION.className})</span>
                </h2>
                <span className="badge badge-teal mono">{BKQ_AUSP_CLASSIFICATION.material}</span>
              </div>
              <div className="card-body" style={{ display: "flex", flexDirection: "column", gap: 6 }}>
                {BKQ_AUSP_CLASSIFICATION.attributes.map((attr) => (
                  <div className="inspector-zz-row" key={attr.cabn}>
                    <span className="inspector-zz-key">{attr.cabn}</span>
                    <span className="inspector-zz-val">{attr.value}</span>
                  </div>
                ))}
                <div className="banner banner-ok" style={{ marginTop: 6 }}>
                  <span>
                    Heat-Lot MTR Traceability: <strong className="mono">MCH1.ZZ_HEAT_LOT=HL-JP-88412</strong> →{" "}
                    <strong className="mono">MTR-HL-JP-88412 [RL]</strong> (Batch B2026-099)
                  </span>
                </div>
              </div>
            </div>
          </div>

          {/* Plant Status Block (MARC.MMSTA=04) & Cross-Plant REVLV Drift */}
          <div className="card" data-testid="hana-plant-governance-card">
            <div className="card-header">
              <div>
                <h2 className="card-title">
                  <ShieldAlert size={14} style={{ color: "var(--status-red)" }} />
                  <span>
                    Cross-Plant Status (MARC.MMSTA) & REVLV Drift Governance — {BKQ_PLANT_GOVERNANCE.material}
                  </span>
                </h2>
                <div style={{ fontSize: "var(--text-xs)", color: "var(--text-secondary)", marginTop: 2 }}>
                  MARA.MSTAE: {BKQ_PLANT_GOVERNANCE.maraMstae} · Plant-level T141 enforcement active
                </div>
              </div>
              <button
                type="button"
                className="btn btn-danger"
                data-testid="validate-plant-2010-order-btn"
                disabled={validatingOrder}
                onClick={() => void handleTestPlant2010Order()}
              >
                <Ban size={13} />
                <span>{validatingOrder ? "Validating…" : "Test Create PO in Plant 2010"}</span>
              </button>
            </div>

            <div className="card-body" style={{ display: "flex", flexDirection: "column", gap: 10 }}>
              <div className="banner banner-error" data-testid="plm-revlv-drift-alert">
                <AlertTriangle size={16} style={{ color: "var(--status-red)", flexShrink: 0 }} />
                <span>
                  <strong className="mono">{BKQ_PLANT_GOVERNANCE.driftAlertCode}:</strong>{" "}
                  {BKQ_PLANT_GOVERNANCE.driftSummary}
                </span>
              </div>

              {orderBlockMsg && (
                <div className="banner banner-error" data-testid="mmsta-fail-closed-banner">
                  <Ban size={15} style={{ color: "var(--status-red)", flexShrink: 0 }} />
                  <span className="mono">{orderBlockMsg}</span>
                </div>
              )}

              <div className="table-wrap">
                <table className="data-table">
                  <thead>
                    <tr>
                      <th>Plant (WERKS)</th>
                      <th>MARC.MMSTA</th>
                      <th>T141 Rule Description</th>
                      <th>Effective (MMSTD)</th>
                      <th>MARC.REVLV</th>
                      <th>PO / WO Creation</th>
                    </tr>
                  </thead>
                  <tbody>
                    {BKQ_PLANT_GOVERNANCE.plants.map((pl) => (
                      <tr
                        key={pl.werks}
                        onClick={() => {
                          const sealPart = activeParts.find((p) => p.id === "BK-SEAL-VITON-70");
                          if (sealPart) selectPart(sealPart);
                        }}
                      >
                        <td className="mono" style={{ fontWeight: 700 }}>{pl.werks} · {pl.city}</td>
                        <td className="mono" style={{ fontWeight: 700 }}>{pl.mmsta}</td>
                        <td>{pl.t141Text}</td>
                        <td className="mono">{pl.mmstd}</td>
                        <td>
                          <span className={`badge ${pl.werks === "1010" ? "badge-red" : "badge-teal"} mono`}>
                            Rev {pl.revlv}
                          </span>
                        </td>
                        <td>
                          {pl.orderAllowed ? (
                            <span className="badge badge-orange">Unblocked (Drift Risk)</span>
                          ) : (
                            <span className="badge badge-red mono">Fail-Closed (422)</span>
                          )}
                        </td>
                      </tr>
                    ))}
                  </tbody>
                </table>
              </div>
            </div>
          </div>
        </div>
      )}
    </>
  );
}
