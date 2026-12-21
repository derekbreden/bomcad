import { useState } from "react";
import { ArrowLeft, Check, ChevronRight, Copy, FolderUp, Sparkles, Upload } from "lucide-react";
import { formatMoney } from "../../../lib/format";
import {
  IDEA_PRESETS,
  PRIMARY_SWATCHES,
  PRINTER_PAYBACK_PRESETS,
  SPOOL_WEIGHT_OPTIONS,
  STL_INFILL_PRESETS,
} from "./printMaterials";
import {
  calculatePrintCost,
  formatCostBreakdownText,
  formatDurationMinutes,
  resolveDoorMaterial,
  scaleToSliderRaw,
  singleHasInput,
  sliderRawToScale,
  type EntryDoor,
  type SinglePrintInput,
} from "./printCostWork";

interface SinglePrintBenchProps {
  single: SinglePrintInput;
  thumbnailDataUrl?: string;
  hasFleet: boolean;
  onUpdate: (patch: Partial<SinglePrintInput>) => void;
  onChooseSingleFile: () => void;
  onTrySampleSingleFile: () => void;
  onChooseFleetFiles: () => void;
  onTrySampleFleetDrop: () => void;
  onAdjustStlFill: (factor: number) => void;
}

function SpoolDonut({ pct, color }: { pct: number; color: string }) {
  const clamped = Math.max(0, Math.min(100, pct));
  const r = 22;
  const circ = 2 * Math.PI * r;
  const dash = (clamped / 100) * circ;
  return (
    <svg viewBox="0 0 60 60" width={54} height={54} aria-hidden="true" className="pc-spool-ring">
      <circle cx="30" cy="30" r={r} fill="none" stroke="var(--line-default)" strokeWidth="7" />
      <circle
        cx="30"
        cy="30"
        r={r}
        fill="none"
        stroke={color}
        strokeWidth="7"
        strokeDasharray={`${dash.toFixed(1)} ${circ.toFixed(1)}`}
        strokeLinecap="round"
        transform="rotate(-90 30 30)"
      />
      <circle cx="30" cy="30" r="11" fill="var(--bg-ground)" stroke="var(--line-control)" strokeWidth="1.5" />
      <text x="30" y="33.5" textAnchor="middle" fontSize="10" fontWeight="700" fill="var(--ink-primary)">
        {clamped}%
      </text>
    </svg>
  );
}

export function SinglePrintBench({
  single,
  thumbnailDataUrl,
  hasFleet,
  onUpdate,
  onChooseSingleFile,
  onTrySampleSingleFile,
  onChooseFleetFiles,
  onTrySampleFleetDrop,
  onAdjustStlFill,
}: SinglePrintBenchProps) {
  const [editingPower, setEditingPower] = useState(false);
  const [copied, setCopied] = useState(false);

  const calc = calculatePrintCost(single);
  const hasInput = singleHasInput(single);

  function openDoor(next: EntryDoor) {
    const matPatch = resolveDoorMaterial(single, next);
    onUpdate({ door: next, ...matPatch });
  }

  function pickIdea(presetId: (typeof IDEA_PRESETS)[number]["id"]) {
    const preset = IDEA_PRESETS.find(p => p.id === presetId);
    if (!preset) return;
    const scale = single.ideaScale || 1;
    const scaledGrams = Math.max(1, Math.round(preset.grams * scale));
    const scaledMins = Math.max(5, Math.round(preset.mins * scale));
    onUpdate({
      door: "idea",
      ideaId: preset.id,
      grams: scaledGrams,
      hours: Math.floor(scaledMins / 60),
      mins: scaledMins % 60,
    });
  }

  function nudgeScale(nextScale: number) {
    const preset = IDEA_PRESETS.find(p => p.id === single.ideaId);
    if (!preset) {
      onUpdate({ ideaScale: nextScale });
      return;
    }
    const scaledGrams = Math.max(1, Math.round(preset.grams * nextScale));
    const scaledMins = Math.max(5, Math.round(preset.mins * nextScale));
    onUpdate({
      ideaScale: nextScale,
      grams: scaledGrams,
      hours: Math.floor(scaledMins / 60),
      mins: scaledMins % 60,
    });
  }

  function copyBreakdown() {
    const text = formatCostBreakdownText(single, calc);
    void navigator.clipboard?.writeText(text).then(() => {
      setCopied(true);
      window.setTimeout(() => setCopied(false), 1800);
    });
  }

  if (single.door === "start") {
    return (
      <div className="pc-start-wrap">
        <div className="pc-start-head">
          <h1>What do you have for your print?</h1>
          <p>Start from what’s in front of you. Your print cost lights up once you pick.</p>
        </div>

        <div className="pc-doors-grid">
          <button type="button" className="pc-door-card" onClick={() => openDoor("file")}>
            <span className="pc-door-emblem" aria-hidden="true">
              <svg viewBox="0 0 180 86" fill="none">
                <rect x="20" y="8" width="140" height="70" rx="10" fill="var(--bg-ground)" stroke="var(--line-control)" strokeWidth="1.8" strokeDasharray="5 4" />
                <path d="M90 19V42M90 42L82 34M90 42L98 34" stroke="var(--accent-ink)" strokeWidth="2.6" strokeLinecap="round" strokeLinejoin="round" />
                <rect x="48" y="51" width="84" height="19" rx="9.5" fill="var(--ink-primary)" />
                <text x="90" y="63.5" textAnchor="middle" fontSize="9.5" fontWeight="700" fontFamily="ui-monospace,monospace" fill="var(--bg-ground)">.3mf / .stl</text>
              </svg>
            </span>
            <span className="pc-door-copy">
              <strong>A 3D file</strong>
              <span>Drop <code>.gcode.3mf</code>, <code>.gcode</code>, or an unsliced <code>.stl</code></span>
              <em>Drop or browse →</em>
            </span>
          </button>

          <button type="button" className="pc-door-card" onClick={() => openDoor("slicer")}>
            <span className="pc-door-emblem" aria-hidden="true">
              <svg viewBox="0 0 180 86" fill="none">
                <rect x="14" y="12" width="82" height="62" rx="9" fill="var(--bg-active-row)" stroke="var(--accent-ink)" strokeWidth="1.8" />
                <text x="55" y="42" textAnchor="middle" fontSize="19" fontWeight="800" fill="var(--ink-primary)">127 g</text>
                <text x="55" y="59" textAnchor="middle" fontSize="9.5" fill="var(--ink-muted)">Filament</text>
                <rect x="102" y="12" width="64" height="62" rx="9" fill="var(--bg-ground)" stroke="var(--line-control)" strokeWidth="1.6" />
                <text x="134" y="41" textAnchor="middle" fontSize="13.5" fontWeight="800" fill="var(--ink-primary)">5h 20m</text>
                <text x="134" y="59" textAnchor="middle" fontSize="9.5" fill="var(--ink-muted)">Time</text>
              </svg>
            </span>
            <span className="pc-door-copy">
              <strong>Numbers from my slicer</strong>
              <span>Type filament grams &amp; print time from Bambu, Orca, Prusa, or Cura</span>
              <em>Type grams &amp; time →</em>
            </span>
          </button>

          <button type="button" className="pc-door-card" onClick={() => openDoor("idea")}>
            <span className="pc-door-emblem" aria-hidden="true">
              <svg viewBox="0 0 180 86" fill="none">
                <rect x="16" y="16" width="44" height="54" rx="8" fill="var(--bg-ground)" stroke="var(--line-default)" strokeWidth="1.5" />
                <circle cx="38" cy="38" r="9" stroke="var(--ink-muted)" strokeWidth="1.8" />
                <text x="38" y="61" textAnchor="middle" fontSize="8.5" fill="var(--ink-muted)">15 g</text>
                <rect x="68" y="10" width="46" height="66" rx="8" fill="var(--bg-active-row)" stroke="var(--accent-ink)" strokeWidth="1.8" />
                <path d="M81 48H101V44H89L95 27L91 26L83 45L81 48Z" fill="var(--accent-ink)" opacity="0.28" stroke="var(--accent-ink)" strokeWidth="1.6" strokeLinejoin="round" />
                <text x="91" y="64" textAnchor="middle" fontSize="9.5" fontWeight="700" fill="var(--accent-ink)">45 g</text>
                <rect x="122" y="16" width="44" height="54" rx="8" fill="var(--bg-ground)" stroke="var(--line-default)" strokeWidth="1.5" />
                <path d="M134 29H154L152 49H136L134 29Z" fill="var(--bg-subtle)" stroke="var(--ink-muted)" strokeWidth="1.6" />
                <text x="144" y="61" textAnchor="middle" fontSize="8.5" fill="var(--ink-muted)">125 g</text>
              </svg>
            </span>
            <span className="pc-door-copy">
              <strong>Just an idea</strong>
              <span>No file or slicer yet? Pick the closest size from everyday objects</span>
              <em>Pick a size →</em>
            </span>
          </button>
        </div>

        {!hasFleet && (
          <details className="pc-more-disclosure">
            <summary>
              <ChevronRight size={14} className="pc-more-chev" aria-hidden="true" />
              <span>Have more prints or spools?</span>
            </summary>
            <div className="pc-more-body">
              <p>
                Drop a Bambu folder, <code>spools.json</code>, or print log CSV to see printer hours &amp; filament usage over time — runs locally in your browser, no account needed.
              </p>
              <div className="pc-more-actions">
                <button type="button" className="btn btn-primary" onClick={onTrySampleFleetDrop}>
                  <Sparkles size={14} /> Try sample Bambu drop →
                </button>
                <button type="button" className="btn" onClick={onChooseFleetFiles}>
                  <FolderUp size={14} /> Choose files…
                </button>
              </div>
            </div>
          </details>
        )}
      </div>
    );
  }

  const segments = [
    { label: "Plastic", value: calc.plastic, color: single.color },
    { label: "Power", value: calc.power, color: "#52616B" },
    ...(calc.labor > 0 ? [{ label: "Labor", value: calc.labor, color: "#1D4ED8" }] : []),
    ...(calc.printer > 0 ? [{ label: "Printer", value: calc.printer, color: "#7C3AED" }] : []),
    ...(calc.extras > 0 ? [{ label: "Extras", value: calc.extras, color: "#B45309" }] : []),
  ].filter(s => s.value > 0);
  const segTotal = Math.max(0.01, segments.reduce((a, s) => a + s.value, 0));

  return (
    <div className="pc-bench-wrap">
      <div className="pc-door-bar">
        <button type="button" className="btn btn-ghost" onClick={() => openDoor("start")}>
          <ArrowLeft size={14} /> Start
        </button>
        <div className="pc-mode-pills" role="group" aria-label="Input method">
          {(["file", "slicer", "idea"] as const).map(mode => (
            <button
              key={mode}
              type="button"
              className={single.door === mode ? "active" : ""}
              aria-pressed={single.door === mode}
              onClick={() => openDoor(mode)}
            >
              {mode === "file" ? "File" : mode === "slicer" ? "Slicer numbers" : "Rough size"}
            </button>
          ))}
        </div>
      </div>

      <div className="pc-bench-grid">
        <div className="pc-input-col">
          {single.door === "file" && (
            <section className="pc-panel">
              <h2>Drop your 3D file</h2>
              <p className="pc-panel-sub">
                Reads exact slicer weight &amp; time from <code>.gcode.3mf</code> or <code>.gcode</code>, or estimates from an unsliced <code>.stl</code>.
              </p>

              {!single.fileSummary ? (
                <div className="pc-file-dropzone">
                  <button type="button" className="btn btn-primary" onClick={onChooseSingleFile}>
                    <Upload size={15} /> Choose a 3D file
                  </button>
                  <p>or drag &amp; drop <code>.gcode.3mf</code>, <code>.gcode</code>, or <code>.stl</code> anywhere on this page</p>
                  <div className="pc-sample-row">
                    <span>Want to see it work first?</span>
                    <button type="button" className="btn" onClick={onTrySampleSingleFile}>
                      Try sample .gcode.3mf
                    </button>
                  </div>
                </div>
              ) : (
                <div className="pc-parsed-card">
                  <div className="pc-parsed-head">
                    <div className="pc-parsed-badges">
                      <span className={`pc-badge ${single.fileSummary.kind === "sliced" ? "exact" : "est"}`}>
                        {single.fileSummary.kind === "sliced"
                          ? `Sliced · ${single.fileSummary.plateCount} ${single.fileSummary.plateCount === 1 ? "plate" : "plates"}`
                          : "Mesh estimate"}
                      </span>
                      <span className="pc-mat-chip">
                        <span className="pc-swatch" style={{ background: single.color }} />
                        {single.material}
                      </span>
                    </div>
                    <div className="pc-parsed-actions">
                      <button type="button" className="btn-link" onClick={onChooseSingleFile}>Replace</button>
                      <button
                        type="button"
                        className="btn-link"
                        onClick={() => onUpdate({ fileSummary: undefined, grams: 0, hours: 0, mins: 0 })}
                      >
                        Clear
                      </button>
                    </div>
                  </div>

                  <div className="pc-parsed-body">
                    {thumbnailDataUrl && (
                      <img src={thumbnailDataUrl} alt="Sliced build plate preview" className="pc-plate-thumb" />
                    )}
                    <div>
                      <div className="pc-parsed-file mono">{single.fileSummary.filename}</div>
                      <div className="pc-parsed-parts">{single.fileSummary.parts.join(" · ")}</div>
                      <div className="pc-parsed-metrics mono">
                        {single.grams} g · {formatDurationMinutes(single.hours * 60 + single.mins)}
                        {single.fileSummary.printerModel ? ` · ${single.fileSummary.printerModel}` : ""}
                      </div>
                      <p className="pc-parsed-note">{single.fileSummary.note}</p>
                    </div>
                  </div>

                  {single.fileSummary.kind === "stl-estimate" && (
                    <div className="pc-infill-bar">
                      <span>Unsliced mesh strength (infill &amp; walls)</span>
                      <div className="pc-infill-pills" role="group" aria-label="Infill density preset">
                        {STL_INFILL_PRESETS.map(p => {
                          const active = Math.abs((single.fileSummary?.stlFillFactor ?? 0.35) - p.factor) < 0.02;
                          return (
                            <button
                              key={p.id}
                              type="button"
                              className={active ? "active" : ""}
                              aria-pressed={active}
                              onClick={() => onAdjustStlFill(p.factor)}
                            >
                              {p.label}
                            </button>
                          );
                        })}
                      </div>
                    </div>
                  )}
                </div>
              )}
            </section>
          )}

          {single.door === "slicer" && (
            <section className="pc-panel">
              <h2>Numbers from your slicer</h2>
              <p className="pc-panel-sub">Type the filament weight and total time shown after you slice your model.</p>

              <div className="pc-slicer-grid">
                <label className="pc-big-field">
                  <span>Filament weight</span>
                  <div className="pc-unit-box">
                    <input
                      type="number"
                      min="0"
                      max="20000"
                      step="any"
                      placeholder="127"
                      value={single.grams || ""}
                      onChange={e => onUpdate({ grams: Math.max(0, Number(e.currentTarget.value) || 0) })}
                    />
                    <em>g</em>
                  </div>
                </label>

                <div className="pc-big-field">
                  <span>Print time</span>
                  <div className="pc-time-pair">
                    <div className="pc-unit-box">
                      <input
                        type="number"
                        min="0"
                        max="500"
                        step="1"
                        aria-label="Print hours"
                        placeholder="5"
                        value={single.hours || ""}
                        onChange={e => onUpdate({ hours: Math.max(0, Math.round(Number(e.currentTarget.value) || 0)) })}
                      />
                      <em>h</em>
                    </div>
                    <div className="pc-unit-box">
                      <input
                        type="number"
                        min="0"
                        max="59"
                        step="1"
                        aria-label="Print minutes"
                        placeholder="20"
                        value={single.mins || ""}
                        onChange={e => onUpdate({ mins: Math.max(0, Math.min(59, Math.round(Number(e.currentTarget.value) || 0))) })}
                      />
                      <em>m</em>
                    </div>
                  </div>
                </div>
              </div>

              <div className="pc-slicer-helpers">
                <span>Just testing?</span>
                <button
                  type="button"
                  className="btn"
                  onClick={() => onUpdate({ grams: 127, hours: 5, mins: 20 })}
                >
                  Fill 127 g · 5 h 20 m
                </button>
                {hasInput && (
                  <button
                    type="button"
                    className="btn btn-ghost"
                    onClick={() => onUpdate({ grams: 0, hours: 0, mins: 0 })}
                  >
                    Clear
                  </button>
                )}
              </div>

              <details className="pc-cheat-card">
                <summary>
                  <strong>Where to find this</strong>
                  <span>Bambu · Orca · Prusa · Cura</span>
                </summary>
                <p>Click <strong>Slice plate</strong>, then read the summary box in the bottom-right corner: <strong>Total filament (g)</strong> and <strong>Print time</strong>.</p>
              </details>
            </section>
          )}

          {single.door === "idea" && (
            <section className="pc-panel">
              <h2>Pick the closest size</h2>
              <p className="pc-panel-sub">Choose an everyday reference size, then nudge smaller or larger if needed.</p>

              <div className="pc-size-grid" role="group" aria-label="Reference print sizes">
                {IDEA_PRESETS.map(preset => (
                  <button
                    key={preset.id}
                    type="button"
                    className={`pc-size-card${single.ideaId === preset.id ? " active" : ""}`}
                    aria-pressed={single.ideaId === preset.id}
                    onClick={() => pickIdea(preset.id)}
                  >
                    <strong>{preset.name}</strong>
                    <span className="mono">{preset.statsLabel}</span>
                  </button>
                ))}
              </div>

              <div className="pc-scale-box">
                <div className="pc-scale-top">
                  <label htmlFor="pc-scale-slider">Fine-tune size</label>
                  <span className="mono">{single.ideaId ? `${single.ideaScale.toFixed(2).replace(/\.00$/, "")}×` : "Pick an object above"}</span>
                </div>
                <input
                  id="pc-scale-slider"
                  type="range"
                  min={-100}
                  max={100}
                  step={5}
                  disabled={!single.ideaId}
                  value={scaleToSliderRaw(single.ideaScale)}
                  onChange={e => nudgeScale(sliderRawToScale(Number(e.currentTarget.value)))}
                />
                <div className="pc-scale-ticks">
                  <button type="button" className="btn-link" disabled={!single.ideaId} onClick={() => nudgeScale(0.5)}>Half (0.5×)</button>
                  <button type="button" className="btn-link" disabled={!single.ideaId} onClick={() => nudgeScale(1.0)}>Standard 1×</button>
                  <button type="button" className="btn-link" disabled={!single.ideaId} onClick={() => nudgeScale(2.0)}>Twice (2×)</button>
                </div>
              </div>
            </section>
          )}

          {!hasFleet && (
            <details className="pc-more-disclosure compact">
              <summary>
                <ChevronRight size={14} className="pc-more-chev" aria-hidden="true" />
                <span>Have more prints or spools?</span>
              </summary>
              <div className="pc-more-body">
                <p>
                  Drop a Bambu folder, <code>spools.json</code>, or print log CSV for printer hours and monthly spend.
                </p>
                <div className="pc-more-actions">
                  <button type="button" className="btn btn-primary" onClick={onTrySampleFleetDrop}>
                    Try sample Bambu drop →
                  </button>
                  <button type="button" className="btn" onClick={onChooseFleetFiles}>
                    Choose files…
                  </button>
                </div>
              </div>
            </details>
          )}
        </div>

        <aside className="pc-receipt-col" aria-label="Live print cost">
          {!hasInput ? (
            <div className="pc-receipt-waiting">
              <div className="pc-waiting-dash mono">$—.—</div>
              <p className="pc-waiting-title">Your cost lights up here</p>
              <p className="pc-waiting-sub">Enter weight &amp; time, pick a size, or drop a file to see plastic, power, and spool usage.</p>
            </div>
          ) : (
            <div className="pc-receipt-live">
              <div className="pc-receipt-eyebrow">
                {single.fileSummary?.kind === "sliced" ? "EXACT SLICER COST" : "PRINT COST ESTIMATE"} · {single.material}
              </div>

              <div className="pc-hero-line">
                <strong className="pc-hero-amount mono">{formatMoney(calc.total)}</strong>
                <span>{calc.qty > 1 ? `for ${calc.qty} pcs (${formatMoney(calc.perPiece)}/ea)` : "for this print"}</span>
              </div>

              <div className="pc-cost-bar" role="img" aria-label="Cost breakdown bar">
                {segments.map(seg => (
                  <span
                    key={seg.label}
                    style={{
                      width: `${Math.max(4, (seg.value / segTotal) * 100).toFixed(1)}%`,
                      background: seg.color,
                    }}
                  />
                ))}
              </div>
              <div className="pc-cost-legend">
                {segments.map(seg => (
                  <span key={seg.label}>
                    <i style={{ background: seg.color }} />
                    {seg.label} <strong className="mono">{formatMoney(seg.value)}</strong>
                  </span>
                ))}
              </div>

              <div className="pc-power-line">
                <span>Power: {single.watts} W · ${single.electricRate.toFixed(2)}/kWh</span>
                <button type="button" className="btn-link" onClick={() => setEditingPower(v => !v)}>
                  {editingPower ? "done" : "edit"}
                </button>
              </div>

              {editingPower && (
                <div className="pc-power-editor">
                  <label>
                    <span>Watts</span>
                    <input
                      type="number"
                      className="input"
                      min="0"
                      max="3000"
                      step="10"
                      value={single.watts}
                      onChange={e => onUpdate({ watts: Math.max(0, Number(e.currentTarget.value) || 0) })}
                    />
                  </label>
                  <label>
                    <span>$/kWh</span>
                    <input
                      type="number"
                      className="input"
                      min="0"
                      max="2"
                      step="0.01"
                      value={single.electricRate}
                      onChange={e => onUpdate({ electricRate: Math.max(0, Number(e.currentTarget.value) || 0) })}
                    />
                  </label>
                </div>
              )}

              <hr className="pc-rule" />

              <div className="pc-spool-row">
                <SpoolDonut pct={calc.spoolPctUsed} color={single.color} />
                <div>
                  <div className="pc-spool-headline">{calc.totalGrams} g {single.material}</div>
                  <div className="pc-spool-sub">
                    {calc.totalGrams <= single.spoolGrams
                      ? `${calc.spoolRemainingGrams} g left on a ${single.spoolGrams >= 1000 ? `${single.spoolGrams / 1000} kg` : `${single.spoolGrams} g`} spool`
                      : `${calc.spoolsNeeded} × ${single.spoolGrams >= 1000 ? `${single.spoolGrams / 1000} kg` : `${single.spoolGrams} g`} spools needed`}
                  </div>
                </div>
              </div>

              <div className="pc-swatch-row" role="group" aria-label="Material presets">
                {PRIMARY_SWATCHES.map(sw => (
                  <button
                    key={sw.code}
                    type="button"
                    className={`pc-swatch-btn${single.material === sw.code ? " active" : ""}`}
                    aria-pressed={single.material === sw.code}
                    onClick={() => onUpdate({
                      material: sw.code,
                      spoolPrice: sw.costPerKgUsd,
                      spoolGrams: sw.defaultSpoolGrams,
                      color: sw.color,
                      isSpecialtyPrice: false,
                    })}
                  >
                    <span className="pc-swatch" style={{ background: sw.color }} />
                    {sw.label}
                  </button>
                ))}
              </div>

              <div className="pc-spool-price-row">
                <label htmlFor="pc-spool-price">{single.material} spool</label>
                <div className="pc-spool-price-ctrls">
                  <div className="pc-mini-prefix">
                    <span>$</span>
                    <input
                      id="pc-spool-price"
                      type="number"
                      min="0"
                      max="1000"
                      step="0.5"
                      value={single.spoolPrice}
                      onChange={e => onUpdate({ spoolPrice: Math.max(0, Number(e.currentTarget.value) || 0) })}
                    />
                  </div>
                  <select
                    className="select"
                    aria-label="Spool weight"
                    value={single.spoolGrams}
                    onChange={e => onUpdate({ spoolGrams: Number(e.currentTarget.value) || 1000 })}
                  >
                    {SPOOL_WEIGHT_OPTIONS.map(g => (
                      <option key={g} value={g}>/ {g >= 1000 ? `${g / 1000} kg` : `${g} g`}</option>
                    ))}
                  </select>
                </div>
              </div>

              <hr className="pc-rule" />

              <details className="pc-extra-drawer">
                <summary>
                  <span>Batch &amp; failed prints</span>
                  <span className="mono">{calc.runs === 1 ? "1 print" : `${calc.qty} pcs · ${calc.runs} plates`}</span>
                </summary>
                <div className="pc-drawer-grid">
                  <label>
                    <span>Order qty</span>
                    <input
                      type="number"
                      className="input"
                      min="1"
                      max="10000"
                      value={single.qty}
                      onChange={e => onUpdate({ qty: Math.max(1, Math.round(Number(e.currentTarget.value) || 1)) })}
                    />
                  </label>
                  <label>
                    <span>Per plate</span>
                    <input
                      type="number"
                      className="input"
                      min="1"
                      max="500"
                      value={single.piecesPerPlate}
                      onChange={e => onUpdate({ piecesPerPlate: Math.max(1, Math.round(Number(e.currentTarget.value) || 1)) })}
                    />
                  </label>
                  <label>
                    <span>Extra plates</span>
                    <input
                      type="number"
                      className="input"
                      min="0"
                      max="50"
                      value={single.extraPlates}
                      onChange={e => onUpdate({ extraPlates: Math.max(0, Math.round(Number(e.currentTarget.value) || 0)) })}
                    />
                  </label>
                </div>
              </details>

              <details className="pc-extra-drawer">
                <summary>
                  <span>Add my labor &amp; printer payback</span>
                  <span className="mono">
                    {calc.labor + calc.printer + calc.extras > 0
                      ? `+${formatMoney(calc.labor + calc.printer + calc.extras)}`
                      : "Off"}
                  </span>
                </summary>
                <div className="pc-drawer-stack">
                  <label className="pc-check">
                    <input
                      type="checkbox"
                      checked={single.includeLabor}
                      onChange={e => onUpdate({ includeLabor: e.currentTarget.checked })}
                    />
                    <span>Include my hands-on time</span>
                  </label>
                  {single.includeLabor && (
                    <div className="pc-drawer-grid two">
                      <label>
                        <span>Setup / plate (m)</span>
                        <input
                          type="number"
                          className="input"
                          min="0"
                          value={single.setupMins}
                          onChange={e => onUpdate({ setupMins: Math.max(0, Number(e.currentTarget.value) || 0) })}
                        />
                      </label>
                      <label>
                        <span>Finish / piece (m)</span>
                        <input
                          type="number"
                          className="input"
                          min="0"
                          value={single.finishMins}
                          onChange={e => onUpdate({ finishMins: Math.max(0, Number(e.currentTarget.value) || 0) })}
                        />
                      </label>
                      <label>
                        <span>Hourly pay ($)</span>
                        <input
                          type="number"
                          className="input"
                          min="0"
                          step="0.5"
                          value={single.hourlyWage}
                          onChange={e => onUpdate({ hourlyWage: Math.max(0, Number(e.currentTarget.value) || 0) })}
                        />
                      </label>
                      <label>
                        <span>Prep / order (m)</span>
                        <input
                          type="number"
                          className="input"
                          min="0"
                          value={single.designMins}
                          onChange={e => onUpdate({ designMins: Math.max(0, Number(e.currentTarget.value) || 0) })}
                        />
                      </label>
                    </div>
                  )}

                  <div className="pc-printer-presets">
                    {PRINTER_PAYBACK_PRESETS.map(p => (
                      <button
                        key={p.label}
                        type="button"
                        className={single.printerPrice === p.price ? "active" : ""}
                        onClick={() => onUpdate({ printerPrice: p.price })}
                      >
                        {p.label}
                      </button>
                    ))}
                  </div>

                  <label>
                    <span>Extras (magnets, hardware, packaging $)</span>
                    <input
                      type="number"
                      className="input"
                      min="0"
                      step="0.25"
                      value={single.extras}
                      onChange={e => onUpdate({ extras: Math.max(0, Number(e.currentTarget.value) || 0) })}
                    />
                  </label>
                </div>
              </details>

              <button type="button" className="btn pc-copy-btn" onClick={copyBreakdown}>
                {copied ? <><Check size={14} /> Copied breakdown</> : <><Copy size={14} /> Copy cost breakdown</>}
              </button>
            </div>
          )}
        </aside>
      </div>
    </div>
  );
}
