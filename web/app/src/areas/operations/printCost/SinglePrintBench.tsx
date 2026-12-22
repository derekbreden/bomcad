import { useCallback, useMemo, useState } from "react";
import { ArrowLeft, Check, ChevronRight, Copy, FolderUp, Sparkles } from "lucide-react";
import { formatMoney } from "../../../lib/format";
import { AdaptWorkbench, type AdaptHostSnapshot, type PatchableFieldSpec } from "./AdaptWorkbench";
import {
  IDEA_PRESETS,
  materialSpecFor,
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
import {
  CraftSpoolDonut,
  DoorFileThumb,
  DoorIdeaThumb,
  DoorSlicerThumb,
  DropzonePlateIcon,
  IdeaObjectIcon,
  SlicerCheatSvg,
} from "./SinglePrintIllustrations";
import "./singlePrintBench.css";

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

const PATCHABLE_FIELDS: readonly PatchableFieldSpec[] = [
  { key: "qty", type: "number", desc: "Order quantity" },
  { key: "pieces", type: "number", desc: "Pieces per full plate" },
  { key: "extra", type: "number", desc: "Extra reprint plates" },
  { key: "includeLabor", type: "boolean", desc: "Include hands-on labor" },
  { key: "wage", type: "number", desc: "Hourly pay ($/h)" },
  { key: "printerPrice", type: "number", desc: "Printer purchase price ($)" },
  { key: "extras", type: "number", desc: "Flat extra order costs ($)" },
  { key: "spoolPrice", type: "number", desc: "Spool price ($)" },
  { key: "material", type: "string", desc: "Material preset (PLA, PETG, ABS, TPU)" },
];

function spoolSizeLabel(grams: number): string {
  return grams >= 1000 ? `${grams / 1000} kg` : `${grams} g`;
}

function isNarrowViewport(): boolean {
  return typeof window !== "undefined" && typeof window.matchMedia === "function"
    ? window.matchMedia("(max-width: 760px)").matches
    : false;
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
  const [batchOpen, setBatchOpen] = useState(false);
  const [ownershipOpen, setOwnershipOpen] = useState(false);
  const [cheatOpen, setCheatOpen] = useState(() => !isNarrowViewport());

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

  const adaptSnapshot = useMemo<AdaptHostSnapshot>(() => {
    const totalMins = single.hours * 60 + single.mins;
    const summary = hasInput
      ? `${single.grams} g ${single.material} · ${formatDurationMinutes(totalMins)} · ${formatMoney(calc.total)}${calc.qty > 1 ? ` (${calc.qty} pcs)` : ""}`
      : `${single.material} ($${single.spoolPrice}/${spoolSizeLabel(single.spoolGrams)}) · awaiting print input`;
    return {
      summary,
      vars: {
        grams: single.grams,
        mins: totalMins,
        spoolPrice: single.spoolPrice,
        spoolG: single.spoolGrams,
        watts: single.watts,
        electric: single.electricRate,
        plastic: calc.plastic,
        power: calc.power,
        labor: calc.labor,
        printer: calc.printer,
        extras: calc.extras,
        total: calc.total,
        perPiece: calc.perPiece,
        qty: calc.qty,
        pieces: calc.piecesPerPlate,
        extra: calc.extraPlates,
        plates: calc.plates,
        runs: calc.runs,
        handsMins: calc.handsMins,
        wage: single.hourlyWage,
        printerPrice: single.printerPrice,
      },
      raw: {
        mode: single.door,
        material: single.material,
        includeLabor: single.includeLabor,
        filename: single.fileSummary?.filename || "",
      },
      patchable_fields: PATCHABLE_FIELDS,
    };
  }, [calc, hasInput, single]);

  const applyAdaptPatch = useCallback((patches: Record<string, unknown>, openDrawers?: string[]): boolean => {
    const nextPatch: Partial<SinglePrintInput> = {};
    let changed = false;
    let shouldOpenBatch = false;
    let shouldOpenOwnership = false;

    if (patches.qty !== undefined) {
      const qty = Math.max(1, Math.min(10000, Math.round(Number(patches.qty) || 1)));
      nextPatch.qty = qty;
      if (qty > 1) shouldOpenBatch = true;
      changed = true;
    }
    if (patches.pieces !== undefined) {
      const pieces = Math.max(1, Math.min(500, Math.round(Number(patches.pieces) || 1)));
      nextPatch.piecesPerPlate = pieces;
      if (pieces > 1) shouldOpenBatch = true;
      changed = true;
    }
    if (patches.extra !== undefined) {
      const extra = Math.max(0, Math.min(50, Math.round(Number(patches.extra) || 0)));
      nextPatch.extraPlates = extra;
      if (extra > 0) shouldOpenBatch = true;
      changed = true;
    }
    if (patches.includeLabor !== undefined) {
      const inc = Boolean(patches.includeLabor);
      nextPatch.includeLabor = inc;
      if (inc) shouldOpenOwnership = true;
      changed = true;
    }
    if (patches.wage !== undefined) {
      nextPatch.hourlyWage = Math.max(0, Math.min(1000, Number(patches.wage) || 0));
      nextPatch.includeLabor = true;
      shouldOpenOwnership = true;
      changed = true;
    }
    if (patches.printerPrice !== undefined) {
      const price = Math.max(0, Math.min(50000, Number(patches.printerPrice) || 0));
      nextPatch.printerPrice = price;
      if (price > 0) shouldOpenOwnership = true;
      changed = true;
    }
    if (patches.extras !== undefined) {
      const ext = Math.max(0, Math.min(100000, Number(patches.extras) || 0));
      nextPatch.extras = ext;
      if (ext > 0) shouldOpenOwnership = true;
      changed = true;
    }
    if (patches.spoolPrice !== undefined) {
      nextPatch.spoolPrice = Math.max(0, Math.min(1000, Number(patches.spoolPrice) || 0));
      changed = true;
    }
    if (typeof patches.material === "string") {
      const spec = materialSpecFor(patches.material);
      nextPatch.material = spec.code;
      nextPatch.spoolPrice = spec.costPerKgUsd;
      nextPatch.spoolGrams = spec.defaultSpoolGrams;
      nextPatch.color = spec.color;
      nextPatch.isSpecialtyPrice = !spec.primarySwatch;
      changed = true;
    }

    if (Array.isArray(openDrawers)) {
      if (openDrawers.includes("batch")) shouldOpenBatch = true;
      if (openDrawers.includes("ownership")) shouldOpenOwnership = true;
    }
    if (shouldOpenBatch) setBatchOpen(true);
    if (shouldOpenOwnership) setOwnershipOpen(true);
    if (changed) onUpdate(nextPatch);
    return changed;
  }, [onUpdate]);

  if (single.door === "start") {
    return (
      <div className="pc-bench-scope pc-start-wrap">
        <div className="pc-start-head">
          <h1>What do you have for your print?</h1>
          <p>Start from what’s in front of you. Your print cost lights up once you pick.</p>
        </div>

        <div className="pc-doors-grid">
          <button type="button" className="pc-door-card" data-open-mode="file" onClick={() => openDoor("file")}>
            <span className="pc-door-thumb" aria-hidden="true">
              <DoorFileThumb />
            </span>
            <span className="pc-door-copy">
              <span className="pc-door-name">A 3D file</span>
              <span className="pc-door-desc">
                Drop <code className="pc-ext">.gcode.3mf</code>, <code className="pc-ext">.gcode</code>, or an unsliced <code className="pc-ext">.stl</code>
              </span>
              <span className="pc-door-go">Drop or browse <span className="pc-door-go-arrow" aria-hidden="true">→</span></span>
            </span>
          </button>

          <button type="button" className="pc-door-card" data-open-mode="slicer" onClick={() => openDoor("slicer")}>
            <span className="pc-door-thumb" aria-hidden="true">
              <DoorSlicerThumb />
            </span>
            <span className="pc-door-copy">
              <span className="pc-door-name">Numbers from my slicer</span>
              <span className="pc-door-desc">Type filament grams &amp; print time from Bambu, Orca, Prusa, or Cura</span>
              <span className="pc-door-go">Type grams &amp; time <span className="pc-door-go-arrow" aria-hidden="true">→</span></span>
            </span>
          </button>

          <button type="button" className="pc-door-card" data-open-mode="idea" onClick={() => openDoor("idea")}>
            <span className="pc-door-thumb" aria-hidden="true">
              <DoorIdeaThumb />
            </span>
            <span className="pc-door-copy">
              <span className="pc-door-name">Just an idea</span>
              <span className="pc-door-desc">No file or slicer yet? Pick the closest size from everyday objects</span>
              <span className="pc-door-go">Pick a size <span className="pc-door-go-arrow" aria-hidden="true">→</span></span>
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
                Drop a Bambu folder, <code className="pc-ext">spools.json</code>, or print log CSV to see printer hours &amp; filament usage over time — runs locally in your browser, no account needed.
              </p>
              <div className="pc-more-actions">
                <button type="button" className="pc-btn-ink" onClick={onTrySampleFleetDrop}>
                  <Sparkles size={14} /> Try sample Bambu drop →
                </button>
                <button type="button" className="pc-btn-pill" onClick={onChooseFleetFiles}>
                  <FolderUp size={14} /> Choose files…
                </button>
              </div>
            </div>
          </details>
        )}
      </div>
    );
  }

  const activeIdea = IDEA_PRESETS.find(p => p.id === single.ideaId);
  const segments = [
    { label: "Plastic", value: calc.plastic, color: "#D9481E" },
    { label: "Power", value: calc.power, color: "#52616B" },
    ...(calc.labor > 0 ? [{ label: "Labor", value: calc.labor, color: "#0E5A52" }] : []),
    ...(calc.printer > 0 ? [{ label: "Printer", value: calc.printer, color: "#234E82" }] : []),
    ...(calc.extras > 0 ? [{ label: "Extras", value: calc.extras, color: "#6E4B9E" }] : []),
  ].filter(s => s.value > 0);
  const segTotal = Math.max(0.01, segments.reduce((a, s) => a + s.value, 0));

  const eyebrowText = single.fileSummary?.kind === "sliced"
    ? `EXACT SLICER COST · ${single.material}`
    : single.door === "idea" && activeIdea
      ? `ESTIMATE · ${activeIdea.name.toUpperCase()}`
      : `PRINT COST · ${single.material}`;

  const ownershipExtras = calc.labor + calc.printer + calc.extras;

  return (
    <div className="pc-bench-scope pc-bench-wrap">
      <div className="pc-door-bar">
        <button type="button" className="pc-back-btn" onClick={() => openDoor("start")}>
          <ArrowLeft size={14} /> Start
        </button>
        <div className="pc-mode-pills" role="group" aria-label="Starting input method">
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
                Reads exact slicer weight &amp; time from <code className="pc-ext">.gcode.3mf</code> or <code className="pc-ext">.gcode</code>, or estimates from an unsliced <code className="pc-ext">.stl</code>.
              </p>

              {!single.fileSummary ? (
                <div className="pc-file-dropzone">
                  <div className="pc-dropzone-icon" aria-hidden="true">
                    <DropzonePlateIcon />
                  </div>
                  <button type="button" className="pc-btn-ink" onClick={onChooseSingleFile}>
                    Choose a 3D file
                  </button>
                  <p className="pc-dropzone-hint">
                    or drag &amp; drop <code className="pc-ext">.gcode.3mf</code>, <code className="pc-ext">.gcode</code>, or <code className="pc-ext">.stl</code> anywhere on this page
                  </p>
                  <div className="pc-sample-row">
                    <span>Want to see it work first?</span>
                    <button type="button" className="pc-btn-pill" onClick={onTrySampleSingleFile}>
                      Try sample .gcode.3mf
                    </button>
                  </div>
                </div>
              ) : (
                <>
                  <div className="pc-parsed-card">
                    <div className="pc-parsed-head">
                      <div className="pc-parsed-badges">
                        <span className={`pc-badge ${single.fileSummary.kind === "sliced" ? "exact" : "est"}`}>
                          {single.fileSummary.kind === "sliced"
                            ? `SLICED · ${single.fileSummary.plateCount} ${single.fileSummary.plateCount === 1 ? "PLATE" : "PLATES"}`
                            : "MESH ESTIMATE"}
                        </span>
                        <span className="pc-mat-chip">
                          <span className="pc-swatch" style={{ background: single.color }} />
                          {single.material}
                        </span>
                      </div>
                      <div className="pc-parsed-actions">
                        <button type="button" className="pc-inline-action" onClick={onChooseSingleFile}>Replace file</button>
                        <button
                          type="button"
                          className="pc-inline-action muted"
                          onClick={() => onUpdate({ fileSummary: undefined, grams: 0, hours: 0, mins: 0 })}
                        >
                          Clear
                        </button>
                      </div>
                    </div>

                    <div className="pc-parsed-body">
                      {thumbnailDataUrl && (
                        <div className="pc-plate-thumb-box">
                          <img src={thumbnailDataUrl} alt="Sliced build plate preview" className="pc-plate-thumb" />
                        </div>
                      )}
                      <div>
                        <div className="pc-parsed-file">{single.fileSummary.filename}</div>
                        {single.fileSummary.parts.length > 0 && (
                          <div className="pc-parsed-parts">{single.fileSummary.parts.join(" · ")}</div>
                        )}
                        <div className="pc-parsed-metrics">
                          <span className="pc-metric-chip">{single.grams} g</span>
                          <span className="pc-metric-chip">{formatDurationMinutes(single.hours * 60 + single.mins)}</span>
                          {single.fileSummary.printerModel && (
                            <span className="pc-metric-chip">{single.fileSummary.printerModel}</span>
                          )}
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

                  <div className="pc-replace-bar">
                    <span>
                      Drop another <code className="pc-ext">.gcode.3mf</code>, <code className="pc-ext">.gcode</code>, or <code className="pc-ext">.stl</code> anywhere to compare.
                    </span>
                  </div>
                </>
              )}
            </section>
          )}

          {single.door === "slicer" && (
            <section className="pc-panel">
              <h2>Numbers from your slicer</h2>
              <p className="pc-panel-sub">Type the filament weight and total time shown after you slice your model.</p>

              <div className="pc-slicer-card">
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
                        inputMode="decimal"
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
                          inputMode="numeric"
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
                          inputMode="numeric"
                          value={single.mins || ""}
                          onChange={e => onUpdate({ mins: Math.max(0, Math.min(59, Math.round(Number(e.currentTarget.value) || 0))) })}
                        />
                        <em>m</em>
                      </div>
                    </div>
                  </div>
                </div>

                <div className="pc-slicer-helpers">
                  <span>Just testing? Load a typical mid-size print:</span>
                  <div style={{ display: "flex", alignItems: "center", gap: 10, flexWrap: "wrap" }}>
                    <button
                      type="button"
                      className="pc-btn-pill"
                      onClick={() => onUpdate({ grams: 127, hours: 5, mins: 20 })}
                    >
                      Fill 127 g · 5 h 20 m
                    </button>
                    {hasInput && (
                      <button
                        type="button"
                        className="pc-inline-action muted"
                        onClick={() => onUpdate({ grams: 0, hours: 0, mins: 0 })}
                      >
                        Clear numbers
                      </button>
                    )}
                  </div>
                </div>
              </div>

              <details
                className="pc-cheat-card"
                open={cheatOpen}
                onToggle={e => setCheatOpen(e.currentTarget.open)}
              >
                <summary>
                  <span className="pc-cheat-head-text">
                    <span className="pc-cheat-title">Where to find this</span>
                    <span className="pc-cheat-slicers">Bambu · Orca · Prusa · Cura</span>
                  </span>
                </summary>
                <div className="pc-cheat-body">
                  <p className="pc-cheat-sub">
                    Click <strong>Slice plate</strong>, then read the summary box in the bottom-right corner:
                  </p>
                  <div className="pc-cheat-svg-wrap">
                    <SlicerCheatSvg />
                  </div>
                </div>
              </details>
            </section>
          )}

          {single.door === "idea" && (
            <section className="pc-panel">
              <h2>Pick the closest size</h2>
              <p className="pc-panel-sub">Choose an everyday reference size, then nudge smaller or larger if needed.</p>

              <div className="pc-size-grid" role="group" aria-label="Reference print sizes">
                {IDEA_PRESETS.map(preset => {
                  const isWide = preset.id === "desk-bin" || preset.id === "helmet";
                  const active = single.ideaId === preset.id;
                  return (
                    <button
                      key={preset.id}
                      type="button"
                      className={`pc-size-card${isWide ? " wide" : ""}${active ? " active" : ""}`}
                      aria-pressed={active}
                      onClick={() => pickIdea(preset.id)}
                    >
                      <span className="pc-size-svg" aria-hidden="true">
                        <IdeaObjectIcon id={preset.id} />
                      </span>
                      <span>
                        <span className="pc-size-name">{preset.name}</span>
                        <span className="pc-size-stats">{preset.statsLabel}</span>
                      </span>
                    </button>
                  );
                })}
              </div>

              <div className={`pc-scale-box${single.ideaId ? " is-live" : " is-waiting"}`}>
                <div className="pc-scale-top">
                  <label className="pc-scale-label" htmlFor="pc-scale-slider">Fine-tune size</label>
                  <span className="pc-scale-readout">
                    {single.ideaId
                      ? `${single.ideaScale.toFixed(2).replace(/\.00$/, "")}× · ${single.grams} g · ${formatDurationMinutes(single.hours * 60 + single.mins)}`
                      : "Pick an object above"}
                  </span>
                </div>
                <div className="pc-scale-slider-wrap">
                  <input
                    id="pc-scale-slider"
                    className="pc-scale-slider"
                    type="range"
                    min={-100}
                    max={100}
                    step={5}
                    disabled={!single.ideaId}
                    aria-label="Scale size from half as big to twice as big"
                    value={scaleToSliderRaw(single.ideaScale)}
                    onChange={e => nudgeScale(sliderRawToScale(Number(e.currentTarget.value)))}
                  />
                </div>
                <div className="pc-scale-ticks">
                  <button type="button" className="pc-tick-btn" disabled={!single.ideaId} onClick={() => nudgeScale(0.5)}>
                    Half as big<span className="pc-tick-long"> (0.5×)</span>
                  </button>
                  <button type="button" className="pc-tick-btn" disabled={!single.ideaId} onClick={() => nudgeScale(1.0)}>
                    <span className="pc-tick-long">Standard </span>1×
                  </button>
                  <button type="button" className="pc-tick-btn" disabled={!single.ideaId} onClick={() => nudgeScale(2.0)}>
                    Twice as big<span className="pc-tick-long"> (2×)</span>
                  </button>
                </div>
              </div>
            </section>
          )}
        </div>

        <aside className="pc-receipt-col" aria-label="Live print cost">
          {!hasInput ? (
            <div className="pc-receipt-waiting">
              <div className="pc-waiting-dash">$—.—</div>
              <p className="pc-waiting-title">Your cost lights up here</p>
              <p className="pc-waiting-sub">
                {single.door === "file"
                  ? "Drop a .gcode.3mf, .gcode, or .stl file to see plastic, power, and spool usage."
                  : single.door === "slicer"
                    ? "Type filament grams and print time to see plastic, power, and spool usage."
                    : "Pick a size to see plastic, power, and spool usage."}
              </p>
            </div>
          ) : (
            <div className="pc-receipt-live">
              <div className={`pc-receipt-eyebrow${single.fileSummary?.kind === "sliced" ? " exact" : ""}`}>
                {eyebrowText}
              </div>

              <div className="pc-hero-line">
                <strong className="pc-hero-amount">{formatMoney(calc.total)}</strong>
                <span>{calc.qty > 1 ? `for ${calc.qty} pcs (${formatMoney(calc.perPiece)}/ea)` : "for this print"}</span>
              </div>

              <div className="pc-cost-bar" role="img" aria-label="Plastic and electricity cost breakdown">
                {segments.map(seg => (
                  <span
                    key={seg.label}
                    style={{
                      width: `${segments.length > 1 ? Math.max(4, (seg.value / segTotal) * 100).toFixed(1) : "100"}%`,
                      background: seg.color,
                    }}
                  />
                ))}
              </div>

              <div className="pc-cost-legend">
                {segments.map(seg => {
                  const pct = Math.round((seg.value / segTotal) * 100);
                  const pctLbl = pct === 0 && seg.value > 0 ? "<1%" : `${pct}%`;
                  return (
                    <span key={seg.label}>
                      <i style={{ background: seg.color }} />
                      {seg.label} <strong>{formatMoney(seg.value)}</strong> {pctLbl}
                    </span>
                  );
                })}
              </div>

              <div className="pc-power-line">
                <span>
                  {single.hours * 60 + single.mins > 0
                    ? `Power: ${single.watts} W · $${single.electricRate.toFixed(2)}/kWh`
                    : "Add print time to include power"}
                </span>
                <button
                  type="button"
                  className="pc-inline-action"
                  aria-expanded={editingPower}
                  onClick={() => setEditingPower(v => !v)}
                >
                  {editingPower ? "done" : "edit"}
                </button>
              </div>

              {editingPower && (
                <div className="pc-power-editor">
                  <label>
                    <span>Printer draw</span>
                    <div className="pc-unit-mini">
                      <input
                        type="number"
                        min="0"
                        max="3000"
                        step="10"
                        value={single.watts}
                        onChange={e => onUpdate({ watts: Math.max(0, Number(e.currentTarget.value) || 0) })}
                      />
                      <em>W</em>
                    </div>
                  </label>
                  <label>
                    <span>Power rate</span>
                    <div className="pc-unit-mini">
                      <em>$</em>
                      <input
                        type="number"
                        min="0"
                        max="2"
                        step="0.01"
                        value={single.electricRate}
                        onChange={e => onUpdate({ electricRate: Math.max(0, Number(e.currentTarget.value) || 0) })}
                      />
                      <em>/kWh</em>
                    </div>
                  </label>
                </div>
              )}

              <hr className="pc-rule" />

              <div className="pc-spool-row">
                <div className="pc-spool-svg-wrap">
                  <CraftSpoolDonut totalGrams={calc.totalGrams} spoolGrams={single.spoolGrams} color={single.color} />
                </div>
                <div>
                  <div className="pc-spool-headline">{calc.totalGrams} g {single.material}</div>
                  <div className="pc-spool-sub">
                    {calc.totalGrams <= single.spoolGrams
                      ? `${calc.spoolRemainingGrams.toLocaleString("en-US")} g left on a ${spoolSizeLabel(single.spoolGrams)} spool`
                      : `${(calc.totalGrams / Math.max(1, single.spoolGrams)).toFixed(2)} × ${spoolSizeLabel(single.spoolGrams)} spools needed`}
                  </div>
                </div>
              </div>

              <hr className="pc-rule" />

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
                    className="pc-spool-select"
                    aria-label="Spool weight"
                    value={single.spoolGrams}
                    onChange={e => onUpdate({ spoolGrams: Number(e.currentTarget.value) || 1000 })}
                  >
                    {SPOOL_WEIGHT_OPTIONS.map(g => (
                      <option key={g} value={g}>/ {spoolSizeLabel(g)}</option>
                    ))}
                  </select>
                </div>
              </div>

              <hr className="pc-rule" />

              <div className="pc-drawer-stack">
                <details
                  className="pc-extra-drawer"
                  open={batchOpen}
                  onToggle={e => setBatchOpen(e.currentTarget.open)}
                >
                  <summary>
                    <span>Batch &amp; failed prints</span>
                    <span className="pc-drawer-meta">
                      {calc.runs === 1 && calc.qty === 1 ? "1 print" : `${calc.qty} pcs · ${calc.runs} plates`}
                    </span>
                  </summary>
                  <div className="pc-drawer-body">
                    <div className="pc-drawer-grid">
                      <label className="pc-mini-field">
                        <span>Order qty</span>
                        <div className="pc-unit-mini">
                          <input
                            type="number"
                            min="1"
                            max="10000"
                            value={single.qty}
                            onChange={e => onUpdate({ qty: Math.max(1, Math.round(Number(e.currentTarget.value) || 1)) })}
                          />
                        </div>
                      </label>
                      <label className="pc-mini-field">
                        <span>Per plate</span>
                        <div className="pc-unit-mini">
                          <input
                            type="number"
                            min="1"
                            max="500"
                            value={single.piecesPerPlate}
                            onChange={e => onUpdate({ piecesPerPlate: Math.max(1, Math.round(Number(e.currentTarget.value) || 1)) })}
                          />
                        </div>
                      </label>
                      <label className="pc-mini-field">
                        <span>Extra plates</span>
                        <div className="pc-unit-mini">
                          <input
                            type="number"
                            min="0"
                            max="50"
                            value={single.extraPlates}
                            onChange={e => onUpdate({ extraPlates: Math.max(0, Math.round(Number(e.currentTarget.value) || 0)) })}
                          />
                        </div>
                      </label>
                    </div>
                    <p className="pc-drawer-note">
                      Repeats the full plate weight and time above. Extra plates budget for reprints.
                    </p>
                  </div>
                </details>

                <details
                  className="pc-extra-drawer"
                  open={ownershipOpen}
                  onToggle={e => setOwnershipOpen(e.currentTarget.open)}
                >
                  <summary>
                    <span>Add my labor &amp; printer payback</span>
                    <span className="pc-drawer-meta">
                      {ownershipExtras > 0 ? `+${formatMoney(ownershipExtras)}` : "Off"}
                    </span>
                  </summary>
                  <div className="pc-drawer-body">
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
                        <label className="pc-mini-field">
                          <span>Prep / order</span>
                          <div className="pc-unit-mini">
                            <input
                              type="number"
                              min="0"
                              value={single.designMins}
                              onChange={e => onUpdate({ designMins: Math.max(0, Number(e.currentTarget.value) || 0) })}
                            />
                            <em>m</em>
                          </div>
                        </label>
                        <label className="pc-mini-field">
                          <span>Setup / plate</span>
                          <div className="pc-unit-mini">
                            <input
                              type="number"
                              min="0"
                              value={single.setupMins}
                              onChange={e => onUpdate({ setupMins: Math.max(0, Number(e.currentTarget.value) || 0) })}
                            />
                            <em>m</em>
                          </div>
                        </label>
                        <label className="pc-mini-field">
                          <span>Finish / piece</span>
                          <div className="pc-unit-mini">
                            <input
                              type="number"
                              min="0"
                              value={single.finishMins}
                              onChange={e => onUpdate({ finishMins: Math.max(0, Number(e.currentTarget.value) || 0) })}
                            />
                            <em>m</em>
                          </div>
                        </label>
                        <label className="pc-mini-field">
                          <span>Hourly pay</span>
                          <div className="pc-unit-mini">
                            <em>$</em>
                            <input
                              type="number"
                              min="0"
                              step="0.5"
                              value={single.hourlyWage}
                              onChange={e => onUpdate({ hourlyWage: Math.max(0, Number(e.currentTarget.value) || 0) })}
                            />
                            <em>/h</em>
                          </div>
                        </label>
                      </div>
                    )}

                    <div className="pc-printer-presets" role="group" aria-label="Printer purchase presets">
                      {PRINTER_PAYBACK_PRESETS.map(p => (
                        <button
                          key={p.label}
                          type="button"
                          className={single.printerPrice === p.price ? "active" : ""}
                          aria-pressed={single.printerPrice === p.price}
                          onClick={() => onUpdate({ printerPrice: p.price })}
                        >
                          <span>{p.label}</span>
                          <span>{p.price > 0 ? `$${p.price}` : "$0"}</span>
                        </button>
                      ))}
                    </div>

                    <div className="pc-drawer-grid">
                      <label className="pc-mini-field">
                        <span>Printer</span>
                        <div className="pc-unit-mini">
                          <em>$</em>
                          <input
                            type="number"
                            min="0"
                            max="50000"
                            step="10"
                            value={single.printerPrice}
                            onChange={e => onUpdate({ printerPrice: Math.max(0, Number(e.currentTarget.value) || 0) })}
                          />
                        </div>
                      </label>
                      <label className="pc-mini-field">
                        <span>Hrs / wk</span>
                        <div className="pc-unit-mini">
                          <input
                            type="number"
                            min="1"
                            max="168"
                            value={single.weeklyHours}
                            onChange={e => onUpdate({ weeklyHours: Math.max(1, Number(e.currentTarget.value) || 20) })}
                          />
                        </div>
                      </label>
                      <label className="pc-mini-field">
                        <span>Months</span>
                        <div className="pc-unit-mini">
                          <input
                            type="number"
                            min="1"
                            max="120"
                            value={single.paybackMonths}
                            onChange={e => onUpdate({ paybackMonths: Math.max(1, Number(e.currentTarget.value) || 24) })}
                          />
                        </div>
                      </label>
                    </div>
                    <p className="pc-drawer-note">
                      {single.printerPrice > 0
                        ? `Recovering $${single.printerPrice} at ${formatMoney(calc.printerRatePerHr)}/print hour.`
                        : "Paid off ($0/print hour)."}
                    </p>

                    <label className="pc-mini-field">
                      <span>Extras for the order (magnets, hardware, packaging)</span>
                      <div className="pc-unit-mini">
                        <em>$</em>
                        <input
                          type="number"
                          min="0"
                          step="0.25"
                          value={single.extras}
                          onChange={e => onUpdate({ extras: Math.max(0, Number(e.currentTarget.value) || 0) })}
                        />
                      </div>
                    </label>
                  </div>
                </details>
              </div>

              <div className="pc-receipt-actions">
                <button type="button" className="pc-copy-btn" onClick={copyBreakdown}>
                  {copied ? <><Check size={14} /> Copied cost breakdown</> : <><Copy size={14} /> Copy cost breakdown</>}
                </button>
                <a className="pc-studio-link" href="https://howmuchshouldichargefor.com/3d-prints">
                  <span>Quote a buyer &amp; draft a reply</span>
                  <span className="pc-studio-link-arrow" aria-hidden="true">→</span>
                </a>
                <a className="pc-studio-link" href="https://howmuchshouldichargefor.com/3d-print-time-calculator">
                  <span>Schedule plates across printers</span>
                  <span className="pc-studio-link-arrow" aria-hidden="true">→</span>
                </a>
              </div>
            </div>
          )}
        </aside>
      </div>

      <AdaptWorkbench
        visible={true}
        slug="3d-printing-cost-calculator"
        title="3D printing cost calculator"
        placeholder="Different twist or extra cost? e.g. “add $1.50 magnets + Etsy 12% fee for 5 at $35”"
        privacyHref="../privacy/#this-site"
        snapshot={adaptSnapshot}
        onApplyPatch={applyAdaptPatch}
      />

      {!hasFleet && (
        <details className="pc-more-disclosure compact">
          <summary>
            <ChevronRight size={14} className="pc-more-chev" aria-hidden="true" />
            <span>Have more prints or spools?</span>
          </summary>
          <div className="pc-more-body">
            <p>
              Drop a Bambu folder, <code className="pc-ext">spools.json</code>, or print log CSV for printer hours and monthly spend.
            </p>
            <div className="pc-more-actions">
              <button type="button" className="pc-btn-ink" onClick={onTrySampleFleetDrop}>
                <Sparkles size={14} /> Try sample Bambu drop →
              </button>
              <button type="button" className="pc-btn-pill" onClick={onChooseFleetFiles}>
                <FolderUp size={14} /> Choose files…
              </button>
            </div>
          </div>
        </details>
      )}
    </div>
  );
}
