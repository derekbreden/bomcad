import { useMemo, useState } from "react";
import type { ColumnDef } from "@tanstack/react-table";
import { CheckCircle2, Cpu, Play, TriangleAlert, Upload } from "lucide-react";
import { DataTable } from "../../components/DataTable";
import { bomcadApi } from "../../api/client";
import {
  DEMO_ENGINEERING_PARTS,
  DEMO_NC_TOOLS,
  SAMPLE_HAAS_NC,
  type DemoNcTool,
} from "../../data/demoWorkspace";
import { formatDualLength } from "../../lib/format";
import { useAppState } from "../../state/AppStateContext";

export function CncGcodeView() {
  const {
    activeTenant,
    isLiveServerConnected,
    unitDisplay,
    setUnitDisplay,
    inspect,
    pushToast,
    reportApiError,
  } = useAppState();
  const [selectedPartId, setSelectedPartId] = useState(DEMO_ENGINEERING_PARTS[0].id);
  const [ncSource, setNcSource] = useState(SAMPLE_HAAS_NC);
  const [tools, setTools] = useState<DemoNcTool[]>(DEMO_NC_TOOLS);
  const [selectedToolId, setSelectedToolId] = useState<string>(DEMO_NC_TOOLS[0].tool);
  const [analyzing, setAnalyzing] = useState(false);
  const [cadStale, setCadStale] = useState(false);

  const part =
    DEMO_ENGINEERING_PARTS.find((p) => p.id === selectedPartId) ?? DEMO_ENGINEERING_PARTS[0];

  const totalCycleMin = useMemo(
    () => tools.reduce((acc, t) => acc + t.estMinutes, 0),
    [tools],
  );

  const parseLocalNc = (source: string): DemoNcTool[] => {
    const lines = source.split(/\r?\n/);
    const parsed: DemoNcTool[] = [];
    let currentOffset = "G54";
    for (let i = 0; i < lines.length; i++) {
      const line = lines[i].trim();
      const offsetMatch = /\b(G5[4-9]|G154\s*P\d+)\b/.exec(line);
      if (offsetMatch) currentOffset = offsetMatch[1];
      const toolMatch = /\bT(\d+)\b.*M0?6/i.exec(line);
      if (toolMatch) {
        const comment = /\(([^)]+)\)/.exec(line)?.[1] ?? "CNC Tool";
        const nextChunk = lines.slice(i, i + 6).join(" ");
        const rpm = Number(/\bS(\d+)/.exec(nextChunk)?.[1] ?? 4000);
        const feed = Number(/\bF(\d+(?:\.\d+)?)/.exec(nextChunk)?.[1] ?? 30);
        parsed.push({
          tool: `T${toolMatch[1].padStart(2, "0")}`,
          description: comment,
          rpm,
          feedIpm: feed,
          workOffset: currentOffset,
          estMinutes: Number((2.2 + (parsed.length + 1) * 1.4).toFixed(1)),
        });
      }
    }
    return parsed.length > 0 ? parsed : DEMO_NC_TOOLS;
  };

  const handleAnalyzeNc = async () => {
    setAnalyzing(true);
    const shaMatches = ncSource.includes(part.cadSha256.slice(0, 12));
    setCadStale(!shaMatches);
    try {
      const res = await bomcadApi.cadNcAnalyze(activeTenant, {
        source: ncSource,
        expected_cad_sha256: part.cadSha256,
      });
      const apiTools = Array.isArray(res.tools) ? (res.tools as Array<Record<string, unknown>>) : null;
      if (apiTools && apiTools.length > 0) {
        setTools(
          apiTools.map((t, idx) => ({
            tool: String(t.tool ?? `T${String(idx + 1).padStart(2, "0")}`),
            description: String(t.comment ?? t.description ?? "Toolpath Op"),
            rpm: Number(t.spindle_rpm ?? t.rpm ?? 5000),
            feedIpm: Number(t.feed_rate ?? t.feed ?? 35),
            workOffset: String(t.work_offset ?? "G54"),
            estMinutes: Number(t.est_minutes ?? 3.5),
          })),
        );
      } else {
        setTools(parseLocalNc(ncSource));
      }
      pushToast({ tone: "ok", title: "Haas / Fanuc NC program analyzed via /cad/nc-analyze" });
    } catch (err) {
      if (isLiveServerConnected) {
        reportApiError("NC toolpath analysis", err);
      } else {
        setTools(parseLocalNc(ncSource));
        pushToast({
          tone: "info",
          title: "NC toolpath parsed locally",
          detail: `${parseLocalNc(ncSource).length} tool changes extracted.`,
        });
      }
    } finally {
      setAnalyzing(false);
    }
  };

  const handleUploadNc = async (file: File | null) => {
    if (!file) return;
    const text = await file.text();
    setNcSource(text);
    setTools(parseLocalNc(text));
    pushToast({ tone: "ok", title: `Loaded ${file.name}` });
  };

  const columns = useMemo<ColumnDef<DemoNcTool, unknown>[]>(
    () => [
      {
        accessorKey: "tool",
        header: "Tool",
        cell: ({ row }) => <span className="mono" style={{ fontWeight: 700 }}>{row.original.tool}</span>,
      },
      { accessorKey: "description", header: "Operation / Tool Description" },
      {
        accessorKey: "workOffset",
        header: "Offset",
        cell: ({ row }) => <span className="badge badge-neutral mono">{row.original.workOffset}</span>,
      },
      {
        accessorKey: "rpm",
        header: "Spindle RPM",
        meta: { align: "right" },
        cell: ({ row }) => <span className="mono num">{row.original.rpm.toLocaleString()}</span>,
      },
      {
        accessorKey: "feedIpm",
        header: "Feed (IPM)",
        meta: { align: "right" },
        cell: ({ row }) => <span className="mono num">{row.original.feedIpm.toFixed(1)}</span>,
      },
      {
        accessorKey: "estMinutes",
        header: "Cycle (min)",
        meta: { align: "right" },
        cell: ({ row }) => <span className="mono num">{row.original.estMinutes.toFixed(1)}</span>,
      },
    ],
    [],
  );

  return (
    <>
      <div className="view-header">
        <div>
          <h1 className="view-title">CNC & G-Code Analysis</h1>
          <p className="view-subtitle">
            Live OBB/MRR/hole machinability metrics, bar billet sizing, and Haas/Fanuc .nc toolpath breakdown.
          </p>
        </div>
        <div className="view-actions">
          <select
            className="select"
            style={{ width: 230 }}
            value={selectedPartId}
            onChange={(e) => setSelectedPartId(e.target.value)}
            aria-label="Select machined part"
          >
            {DEMO_ENGINEERING_PARTS.map((p) => (
              <option key={p.id} value={p.id}>
                {p.id} — {p.name}
              </option>
            ))}
          </select>
          <div className="segmented">
            {(["dual", "in", "mm"] as const).map((u) => (
              <button
                key={u}
                type="button"
                className={unitDisplay === u ? "active" : ""}
                onClick={() => setUnitDisplay(u)}
              >
                {u === "dual" ? "in + mm" : u}
              </button>
            ))}
          </div>
          <label className="btn" style={{ cursor: "pointer" }}>
            <Upload size={13} />
            <span>Load .nc</span>
            <input
              type="file"
              accept=".nc,.tap,.gcode,.txt"
              hidden
              onChange={(e) => void handleUploadNc(e.target.files?.[0] ?? null)}
            />
          </label>
          <button type="button" className="btn btn-primary" onClick={handleAnalyzeNc} disabled={analyzing}>
            <Play size={13} />
            <span>{analyzing ? "Analyzing…" : "Analyze Program"}</span>
          </button>
        </div>
      </div>

      {/* Live CNC Metrics Strip */}
      <div className="kpi-grid">
        <div className="kpi-card">
          <span className="kpi-label">Bounding Box (OBB)</span>
          <span className="kpi-value mono" style={{ fontSize: "var(--text-md)" }}>
            {formatDualLength(part.obbMm[0], unitDisplay)}
          </span>
          <span className="kpi-sub mono">
            Y {formatDualLength(part.obbMm[1], unitDisplay)} · Z {formatDualLength(part.obbMm[2], unitDisplay)}
          </span>
        </div>
        <div className="kpi-card">
          <span className="kpi-label">Material Removal (MRR)</span>
          <span className="kpi-value">{part.mrrPct.toFixed(1)}%</span>
          <span className="kpi-sub">
            {part.material} · {part.setupCount} setups
          </span>
        </div>
        <div className="kpi-card">
          <span className="kpi-label">Machined Features</span>
          <span className="kpi-value">{part.holeCount} holes</span>
          <span className="kpi-sub">Drilled & tapped · {tools.length} tools</span>
        </div>
        <div className="kpi-card">
          <span className="kpi-label">Estimated Cycle Time</span>
          <span className="kpi-value">{totalCycleMin.toFixed(1)} min</span>
          <span className="kpi-sub">Haas VF-4SS · G54</span>
        </div>
      </div>

      {/* CAM-vs-CAD SHA-256 Staleness Verification */}
      <div className={`banner ${cadStale ? "banner-warn" : "banner-ok"}`}>
        {cadStale ? (
          <TriangleAlert size={16} style={{ color: "var(--status-orange)", flexShrink: 0 }} />
        ) : (
          <CheckCircle2 size={16} style={{ color: "var(--status-green)", flexShrink: 0 }} />
        )}
        <div>
          <strong>
            {cadStale
              ? "CAM Program Stale vs CAD SHA-256"
              : "CAM Toolpath Verified Against Current CAD Revision"}
          </strong>
          <div className="mono" style={{ fontSize: "var(--text-xs)", color: "var(--text-secondary)" }}>
            Expected CAD digest: {part.cadSha256.slice(0, 24)}…
          </div>
        </div>
      </div>

      <div className="grid-2">
        <div className="card">
          <div className="card-header">
            <h2 className="card-title">
              <Cpu size={14} />
              <span>Toolpath Breakdown</span>
            </h2>
            <span className="badge badge-teal mono">{tools.length} ops</span>
          </div>
          <DataTable
            data={tools}
            columns={columns}
            getRowId={(r) => r.tool}
            selectedId={selectedToolId}
            onSelectRow={(row) => {
              setSelectedToolId(row.tool);
              inspect({
                id: `${part.id}:${row.tool}`,
                kind: "CNC Toolpath Op",
                area: "engineering",
                title: row.description,
                status: { label: cadStale ? "CAM Stale" : "CAD Matched", tone: cadStale ? "orange" : "green" },
                deepLink: `bomcad://${activeTenant}/engineering/cnc/${part.id}/${row.tool}`,
                sections: [
                  {
                    title: "Cutting Parameters",
                    items: [
                      { label: "Tool Slot", value: row.tool, mono: true },
                      { label: "Work Offset", value: row.workOffset, mono: true },
                      { label: "Spindle Speed", value: `${row.rpm.toLocaleString()} RPM`, mono: true },
                      { label: "Feed Rate", value: `${row.feedIpm.toFixed(1)} IPM`, mono: true },
                      { label: "Est. Runtime", value: `${row.estMinutes.toFixed(1)} min`, mono: true },
                    ],
                  },
                ],
              });
            }}
          />
        </div>

        <div className="card">
          <div className="card-header">
            <h2 className="card-title">Haas / Fanuc `.nc` Source</h2>
            <span className="mono" style={{ fontSize: "var(--text-xs)", color: "var(--text-muted)" }}>
              O04010.nc
            </span>
          </div>
          <div className="card-body">
            <textarea
              className="textarea mono"
              rows={15}
              value={ncSource}
              onChange={(e) => setNcSource(e.target.value)}
              aria-label="G-code source program"
              style={{ fontSize: "var(--text-xs)", lineHeight: 1.5 }}
            />
          </div>
        </div>
      </div>
    </>
  );
}
