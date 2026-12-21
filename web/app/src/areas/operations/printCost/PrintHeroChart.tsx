import { useMemo, useState } from "react";
import { formatMoney } from "../../../lib/format";
import {
  buildWeeklySeries,
  summarizePolymerSpend,
  type PrintCostWorkspace,
  type WeeklyStackBucket,
} from "./printCostWork";

export type ChartMetric = "hours" | "grams" | "spend";

interface PrintHeroChartProps {
  workspace: PrintCostWorkspace;
  metric: ChartMetric;
  onMetricChange: (metric: ChartMetric) => void;
  printerFilter: string;
  onPrinterFilterChange: (printerId: string) => void;
  selectedFilamentId: string | null;
  onSelectFilament: (filamentId: string) => void;
}

export function PrintHeroChart({
  workspace,
  metric,
  onMetricChange,
  printerFilter,
  onPrinterFilterChange,
  selectedFilamentId,
  onSelectFilament,
}: PrintHeroChartProps) {
  const [hovered, setHovered] = useState<{ idx: number; xPct: number } | null>(null);

  const weeks = useMemo(
    () => buildWeeklySeries(workspace, printerFilter || undefined),
    [workspace, printerFilter],
  );
  const polymers = useMemo(() => summarizePolymerSpend(workspace), [workspace]);

  const anyPriced = workspace.filaments.some(f => f.pricePerKg !== null && f.pricePerKg > 0);
  const unpricedCount = workspace.filaments.filter(f => f.pricePerKg === null || f.pricePerKg <= 0).length;
  const activePrinter = printerFilter
    ? workspace.printers.find(p => p.id === printerFilter)
    : workspace.printers[0];

  const totalHours = weeks.reduce((s, w) => s + w.totalHours, 0);
  const totalKg = weeks.reduce((s, w) => s + w.totalGrams, 0) / 1000;
  const totalRuns = weeks.reduce((s, w) => s + w.runs, 0);
  const totalSpend = weeks.reduce((s, w) => s + w.totalSpend, 0);
  const primaryPolymer = polymers.find(p => p.priced) ?? polymers[0];

  const weekValue = (w: WeeklyStackBucket) =>
    metric === "hours" ? w.totalHours : metric === "grams" ? w.totalGrams : w.totalSpend;
  const segValue = (seg: WeeklyStackBucket["segments"][number]) =>
    metric === "hours" ? seg.hours : metric === "grams" ? seg.grams : seg.spend;

  const maxRaw = Math.max(1, ...weeks.map(weekValue));
  const rawStep = maxRaw / 4;
  const steps = metric === "grams"
    ? [100, 200, 250, 500, 750, 1000, 1500, 2000, 3000, 5000]
    : [1, 2, 3, 4, 5, 6, 8, 10, 12, 15, 20, 25, 30, 40, 50, 75, 100, 150, 200, 250, 500];
  const niceStep = steps.find(s => s >= rawStep) ?? Math.ceil(rawStep / 50) * 50;
  const yMax = niceStep * 4;
  const ticks = [yMax, yMax * 0.75, yMax * 0.5, yMax * 0.25, 0];

  const formatTick = (v: number) => {
    if (metric === "hours") return `${Math.round(v)}h`;
    if (metric === "grams") return v >= 1000 ? `${(v / 1000).toFixed(1).replace(/\.0$/, "")}kg` : `${Math.round(v)}g`;
    return `$${Math.round(v)}`;
  };

  const W = 960;
  const H = 192;
  const padT = 8;
  const padB = 2;
  const plotH = H - padT - padB;
  const colW = W / Math.max(1, weeks.length);
  const barW = colW * 0.56;

  let headline = `${totalHours.toFixed(1)} hrs`;
  let subcopy = `${totalRuns} prints · ${totalKg.toFixed(2)} kg filament · last 12 weeks`;
  if (metric === "grams") {
    headline = `${totalKg.toFixed(2)} kg`;
    subcopy = `${totalRuns} prints · ${totalHours.toFixed(1)} hrs across ${workspace.filaments.length} filaments`;
  } else if (metric === "spend") {
    headline = formatMoney(totalSpend);
    subcopy = primaryPolymer && primaryPolymer.priced
      ? `${formatMoney(primaryPolymer.monthlyAvg)}/mo on ${primaryPolymer.material} (${formatMoney(primaryPolymer.weeklyAvg)}/wk avg)${unpricedCount > 0 ? ` · ${unpricedCount} unpriced` : ""}`
      : "Add a price or URL to any filament below to compute weekly spend";
  }

  const hoveredWeek = hovered !== null ? weeks[hovered.idx] : undefined;

  return (
    <section className="pc-hero-card" aria-label="Printer utilization and spend over time">
      <div className="pc-hero-top">
        <div className="pc-hero-heading">
          <div className="pc-printer-row">
            <span className="pc-live-dot" aria-hidden="true" />
            {workspace.printers.length > 1 ? (
              <select
                className="pc-printer-select"
                aria-label="Filter printer"
                value={printerFilter}
                onChange={e => onPrinterFilterChange(e.currentTarget.value)}
              >
                <option value="">All printers ({workspace.printers.length})</option>
                {workspace.printers.map(p => (
                  <option key={p.id} value={p.id}>{p.name}</option>
                ))}
              </select>
            ) : (
              <span className="pc-printer-name">{activePrinter?.name ?? workspace.shopName}</span>
            )}
            <span className="pc-printer-source">· observed from dropped files</span>
          </div>
          <div className="pc-hero-figures">
            <strong className="pc-hero-big mono">{headline}</strong>
            <span className="pc-hero-meta">{subcopy}</span>
          </div>
        </div>

        <div className="pc-metric-switch" role="group" aria-label="Chart metric">
          <button
            type="button"
            className={metric === "hours" ? "active" : ""}
            aria-pressed={metric === "hours"}
            onClick={() => onMetricChange("hours")}
          >
            Print hours
          </button>
          <button
            type="button"
            className={metric === "grams" ? "active" : ""}
            aria-pressed={metric === "grams"}
            onClick={() => onMetricChange("grams")}
          >
            Material (kg)
          </button>
          <button
            type="button"
            className={metric === "spend" ? "active" : ""}
            aria-pressed={metric === "spend"}
            onClick={() => {
              if (!anyPriced && workspace.filaments[0]) {
                onSelectFilament(workspace.filaments[0].id);
              }
              onMetricChange("spend");
            }}
          >
            <span className={`pc-mode-dot${anyPriced ? " ok" : ""}`} aria-hidden="true" />
            Spend ($)
          </button>
        </div>
      </div>

      <div className="pc-chart-wrap" onMouseLeave={() => setHovered(null)}>
        <div className="pc-chart-inner">
          <div className="pc-chart-y" aria-hidden="true">
            {ticks.map((t, i) => (
              <span key={i}>{formatTick(t)}</span>
            ))}
          </div>
          <div className="pc-chart-plot">
            <svg
              className="pc-chart-svg"
              viewBox={`0 0 ${W} ${H}`}
              preserveAspectRatio="none"
              role="img"
              aria-label={`${headline} over the last 12 weeks`}
            >
              {[0, 1, 2, 3, 4].map(i => {
                const y = padT + (plotH / 4) * i;
                return (
                  <line
                    key={i}
                    x1={0}
                    y1={y}
                    x2={W}
                    y2={y}
                    className={i === 4 ? "pc-grid-base" : "pc-grid-line"}
                    vectorEffect="non-scaling-stroke"
                  />
                );
              })}

              {weeks.map((week, idx) => {
                const cx = idx * colW + colW / 2;
                const x = cx - barW / 2;
                let cursorY = padT + plotH;
                return (
                  <g
                    key={week.weekStart}
                    className="pc-bar-col"
                    onMouseEnter={() => setHovered({ idx, xPct: ((idx + 0.5) / weeks.length) * 100 })}
                    onClick={() => {
                      const firstSeg = week.segments[0];
                      if (firstSeg) onSelectFilament(firstSeg.filamentId);
                    }}
                  >
                    <rect
                      className="pc-bar-hover"
                      x={idx * colW + 4}
                      y={padT}
                      width={Math.max(4, colW - 8)}
                      height={plotH}
                      rx={5}
                    />
                    {week.segments.map(seg => {
                      const val = segValue(seg);
                      const h = (val / yMax) * plotH;
                      if (h < 0.8) return null;
                      cursorY -= h;
                      return (
                        <rect
                          key={seg.filamentId}
                          x={x}
                          y={cursorY}
                          width={barW}
                          height={Math.max(1.5, h - 1.5)}
                          rx={3}
                          fill={seg.color}
                        />
                      );
                    })}
                  </g>
                );
              })}
            </svg>

            {hoveredWeek && hovered && (
              <div
                className="pc-chart-tooltip"
                style={{ left: `${Math.min(76, Math.max(4, hovered.xPct))}%` }}
                role="status"
              >
                <div className="pc-tt-head">
                  <strong>Week of {hoveredWeek.label}</strong>
                  <span>{hoveredWeek.runs} {hoveredWeek.runs === 1 ? "run" : "runs"}</span>
                </div>
                <div className="pc-tt-row">
                  <span>Print time</span>
                  <strong className="mono">{hoveredWeek.totalHours.toFixed(1)} h</strong>
                </div>
                <div className="pc-tt-row">
                  <span>Filament</span>
                  <strong className="mono">{(hoveredWeek.totalGrams / 1000).toFixed(2)} kg</strong>
                </div>
                {anyPriced && (
                  <div className="pc-tt-row">
                    <span>Linked spend</span>
                    <strong className="mono">{formatMoney(hoveredWeek.totalSpend)}</strong>
                  </div>
                )}
                {hoveredWeek.topFile && (
                  <div className="pc-tt-file">{hoveredWeek.topFile}</div>
                )}
              </div>
            )}
          </div>
        </div>

        <div className="pc-chart-x" aria-hidden="true">
          {weeks.map(w => (
            <span key={w.weekStart}>{w.label}</span>
          ))}
        </div>
      </div>

      <div className="pc-legend-strip">
        <div className="pc-legend-chips">
          {workspace.filaments.map(fil => {
            const priced = fil.pricePerKg !== null && fil.pricePerKg > 0;
            return (
              <button
                key={fil.id}
                type="button"
                className={`pc-fil-chip${selectedFilamentId === fil.id ? " selected" : ""}`}
                onClick={() => onSelectFilament(fil.id)}
              >
                <span className="pc-swatch" style={{ background: fil.color }} aria-hidden="true" />
                <strong>{fil.label}</strong>
                <span className="pc-fil-kg mono">{(fil.usedGrams / 1000).toFixed(2)} kg</span>
                <span className={`pc-price-pill${priced ? " set" : ""}`}>
                  {priced ? `${formatMoney(fil.pricePerKg ?? 0)}/kg` : "+ $ / URL"}
                </span>
              </button>
            );
          })}
        </div>
        <span className="pc-legend-hint">
          {anyPriced
            ? "Click any filament to adjust price or link a store URL"
            : "Click any filament chip to add $/kg or a product URL"}
        </span>
      </div>
    </section>
  );
}
