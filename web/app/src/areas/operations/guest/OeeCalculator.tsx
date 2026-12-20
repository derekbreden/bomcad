import { useEffect, useMemo, useRef, useState } from "react";
import { Download, FileSpreadsheet, Plus, Printer, Trash2 } from "lucide-react";
import { printDocument } from "../../../lib/printDocument";
import { formatShortDate } from "../../../lib/format";
import { workLink } from "../../../kept/link";
import { OpenInWorkspace } from "../../../kept/OpenInWorkspace";
import { saveFile } from "../../../kept/save";
import { OpenWorkFile, SavedWork } from "../../../kept/SavedWork";
import { ShareWork } from "../../../kept/ShareWork";
import { sheetHtml, sheetPdf } from "../../../kept/sheet";
import { useKeptWork, useWorkDrop } from "../../../kept/useKeptWork";
import { newWork, sameFields, type KeptWork } from "../../../kept/work";
import {
  blankOeeShift,
  calculateOee,
  formatMinutes,
  formatPct,
  formatSeconds,
  oeeFileName,
  oeeShiftCsv,
  oeeShiftSheet,
  oeeShifts,
  PLANNED_STOP_REASONS,
  starterOeeShift,
  UNPLANNED_DOWNTIME_REASONS,
  type OeeShiftFields,
  type PlannedStopReason,
  type StopEntry,
  type UnplannedDowntimeReason,
} from "./oeeWork";
import "./oeeCalculator.css";

type ShiftWork = KeptWork<OeeShiftFields>;

const SHIFT_PRESETS = ["480", "600", "720"] as const;

export function OeeCalculator() {
  const kept = useKeptWork([oeeShifts], oeeShifts, () => newWork(oeeShifts, starterOeeShift()));
  const [listing, setListing] = useState(false);
  const [issue, setIssue] = useState("");
  const [share, setShare] = useState<{ work: ShiftWork; link?: string }>();
  const [shareOpen, setShareOpen] = useState(false);
  const [pdfBusy, setPdfBusy] = useState(false);

  const work = kept.opened?.work;
  const current = useRef<ShiftWork | undefined>(work);
  current.current = work;

  const calc = useMemo(() => (work ? calculateOee(work.draft) : undefined), [work]);

  useEffect(() => {
    if (!work) return;
    let live = true;
    void workLink(oeeShifts, work).then(link => {
      if (live) setShare({ work, link });
    });
    return () => { live = false; };
  }, [work]);

  async function open(input: File | string) {
    setIssue("");
    const result = await kept.open(input).catch(() => undefined);
    if (!result) {
      setIssue("Choose a shift summary PDF saved from this calculator.");
      return;
    }
    setListing(false);
  }

  const holding = useWorkDrop(input => void open(input));

  function update(patch: Partial<OeeShiftFields>) {
    const now = current.current;
    if (!now) return;
    const next = oeeShifts.fields({ ...now.draft, ...patch });
    if (!next || sameFields(next, now.draft)) return;
    const updated: ShiftWork = { ...now, draft: next, updatedAt: new Date().toISOString() };
    current.current = updated;
    void kept.keep(updated, now);
  }

  function updatePlannedStop(index: number, patch: Partial<StopEntry<PlannedStopReason>>) {
    if (!work) return;
    const next = work.draft.plannedStops.map((entry, idx) => (idx === index ? { ...entry, ...patch } : entry));
    update({ plannedStops: next });
  }

  function addPlannedStop() {
    if (!work) return;
    const used = new Set(work.draft.plannedStops.map(entry => entry.reason));
    const reason = PLANNED_STOP_REASONS.find(item => !used.has(item)) ?? PLANNED_STOP_REASONS[0];
    update({ plannedStops: [...work.draft.plannedStops, { reason, minutes: "15", note: "" }] });
  }

  function removePlannedStop(index: number) {
    if (!work) return;
    update({ plannedStops: work.draft.plannedStops.filter((_, idx) => idx !== index) });
  }

  function updateUnplannedStop(index: number, patch: Partial<StopEntry<UnplannedDowntimeReason>>) {
    if (!work) return;
    const next = work.draft.unplannedStops.map((entry, idx) => (idx === index ? { ...entry, ...patch } : entry));
    update({ unplannedStops: next });
  }

  function addUnplannedStop() {
    if (!work) return;
    const used = new Set(work.draft.unplannedStops.map(entry => entry.reason));
    const reason = UNPLANNED_DOWNTIME_REASONS.find(item => !used.has(item)) ?? UNPLANNED_DOWNTIME_REASONS[0];
    update({ unplannedStops: [...work.draft.unplannedStops, { reason, minutes: "10", note: "" }] });
  }

  function removeUnplannedStop(index: number) {
    if (!work) return;
    update({ unplannedStops: work.draft.unplannedStops.filter((_, idx) => idx !== index) });
  }

  async function downloadPdf() {
    if (!work) return;
    setPdfBusy(true);
    setIssue("");
    try {
      const link = share?.work === work ? share.link : await workLink(oeeShifts, work);
      const blob = await sheetPdf(oeeShiftSheet(work), oeeShifts, work, link);
      await saveFile(blob, oeeFileName(work, "pdf"));
    } catch {
      setIssue("Couldn’t prepare the shift summary PDF. Try again.");
    } finally {
      setPdfBusy(false);
    }
  }

  function printSummary() {
    if (!work) return;
    setIssue("");
    const link = share?.work === work ? share.link : undefined;
    const printed = printDocument(sheetHtml(oeeShiftSheet(work), oeeShifts.noun, link), oeeShifts.title(work.draft));
    if (!printed) setIssue("Download the PDF to print it.");
  }

  async function downloadCsv() {
    if (!work || !calc) return;
    const csv = oeeShiftCsv(work.draft, calc);
    await saveFile(new Blob([csv], { type: "text/csv;charset=utf-8" }), oeeFileName(work, "csv"));
  }

  if (!work || !calc) return <p className="tool-opening" role="status">Opening OEE calculator…</p>;
  const fields = work.draft;
  const activeShareLink = share?.work === work ? share.link : undefined;

  return <div className={"oee-tool" + (holding ? " kept-holding" : "")}>
    <div className="kept-toolbar oee-toolbar">
      <div className="oee-toolbar-group">
        {listing
          ? <button type="button" className="btn" onClick={() => setListing(false)}>Back to current shift</button>
          : <button type="button" className="btn btn-ghost" onClick={() => setListing(true)}>Saved shifts</button>}
        <button type="button" className="btn btn-ghost" onClick={() => {
          kept.show(newWork(oeeShifts, blankOeeShift()));
          setListing(false);
          setIssue("");
        }}><Plus size={15} /> New blank shift</button>
        <OpenWorkFile label="Open shift PDF" onOpen={file => void open(file)} />
      </div>
      {!listing && <div className="oee-toolbar-group">
        <button type="button" className="btn btn-primary" disabled={pdfBusy} onClick={() => void downloadPdf()}>
          <Download size={14} /> {pdfBusy ? "Preparing PDF…" : "Download PDF"}
        </button>
        <button type="button" className="btn" onClick={printSummary}>
          <Printer size={14} /> Print
        </button>
        <button type="button" className="btn" onClick={() => void downloadCsv()}>
          <FileSpreadsheet size={14} /> Export CSV
        </button>
        <ShareWork
          link={activeShareLink}
          title={oeeShifts.title(fields)}
          subtitle={`OEE ${formatPct(calc.oee)} · ${formatMinutes(calc.plannedProductionMinutes)} planned`}
          noun={oeeShifts.noun}
          code={false}
          codeOpen={shareOpen}
          onCodeOpen={setShareOpen}
        />
      </div>}
    </div>

    {kept.unkept && <p className="kept-status" role="status">This shift couldn’t be kept on this device. Download its PDF to save a copy.</p>}
    {kept.unread && <p className="kept-issue" role="alert">This link couldn’t be opened. Ask for the shift PDF or a new link.</p>}
    {issue && <p className="kept-issue" role="alert">{issue}</p>}

    {listing ? <SavedWork
      kind={oeeShifts}
      detail={saved => {
        const result = calculateOee(saved);
        return [
          `OEE ${formatPct(result.oee)}`,
          `A ${formatPct(result.availability)} · P ${formatPct(result.performance)} · Q ${formatPct(result.quality)}`,
          `${result.goodParts.toLocaleString("en-US")} good parts`,
        ].join(" · ");
      }}
      state={saved => formatShortDate(saved.draft.shiftDate || saved.updatedAt.slice(0, 10), true)}
      onOpen={saved => { kept.show(saved); setListing(false); }}
    /> : <>
      <section className="oee-scoreboard" aria-label="OEE results" aria-live="polite">
        <div className="oee-kpi oee-kpi-primary">
          <span className="oee-kpi-label">OEE</span>
          <strong className="oee-kpi-value">{formatPct(calc.oee)}</strong>
          <span className="oee-kpi-meta">
            {formatMinutes(calc.fullyProductiveMinutes)} net / {formatMinutes(calc.plannedProductionMinutes)} planned
          </span>
        </div>
        <div className="oee-kpi">
          <span className="oee-kpi-label">Availability</span>
          <strong className="oee-kpi-value">{formatPct(calc.availability)}</strong>
          <span className="oee-kpi-meta">
            {formatMinutes(calc.runTimeMinutes)} run · {formatMinutes(calc.unplannedDowntimeMinutes)} downtime
          </span>
        </div>
        <div className="oee-kpi">
          <span className="oee-kpi-label">Performance</span>
          <strong className="oee-kpi-value">{formatPct(calc.performance)}</strong>
          <span className="oee-kpi-meta">
            {calc.actualCycleSeconds !== null
              ? `${formatSeconds(calc.idealCycleSeconds)} ideal · ${formatSeconds(calc.actualCycleSeconds)} actual`
              : `${formatSeconds(calc.idealCycleSeconds)} ideal`}
          </span>
        </div>
        <div className="oee-kpi">
          <span className="oee-kpi-label">Quality</span>
          <strong className="oee-kpi-value">{formatPct(calc.quality)}</strong>
          <span className="oee-kpi-meta">
            {calc.goodParts.toLocaleString("en-US")} good · {calc.scrapParts.toLocaleString("en-US")} scrap
          </span>
        </div>
      </section>

      {calc.warnings.length > 0 && <div className="oee-warnings" role="status">
        {calc.warnings.map(message => <p key={message}>{message}</p>)}
      </div>}

      <section className="oee-losses" aria-labelledby="oee-losses-heading">
        <div className="oee-losses-head">
          <div>
            <h2 id="oee-losses-heading">Six Big Losses</h2>
            <p className="oee-accounting">
              {formatMinutes(calc.shiftMinutes)} shift − {formatMinutes(calc.plannedStopMinutes)} planned stops ={" "}
              <strong>{formatMinutes(calc.plannedProductionMinutes)} planned production</strong>
            </p>
          </div>
          <p className="oee-accounting oee-loss-summary">
            {formatMinutes(calc.totalLossMinutes)} total loss
            {calc.biggestLoss && <> · Largest: <strong>{calc.biggestLoss.label} ({formatMinutes(calc.biggestLoss.minutes)})</strong></>}
          </p>
        </div>

        <div className="oee-bar" role="img" aria-label={calc.segments.map(segment =>
          `${segment.label}: ${formatMinutes(segment.minutes)} (${formatPct(segment.shareOfPlanned)})`).join(", ")}>
          {calc.segments.filter(segment => segment.barPercent > 0).map(segment => (
            <div
              key={segment.id}
              className={`oee-bar-seg oee-tone-${segment.id}`}
              style={{ width: `${segment.barPercent}%` }}
              title={`${segment.label}: ${formatMinutes(segment.minutes)} (${formatPct(segment.shareOfPlanned)})`}
            >
              {segment.barPercent >= 12 ? (
                <span>{segment.shortLabel} · {Math.round(segment.minutes)}m</span>
              ) : segment.barPercent >= 5 && (
                <span className="oee-bar-compact">{Math.round(segment.minutes)}m</span>
              )}
            </div>
          ))}
        </div>

        <ol className="oee-loss-grid" aria-label="Six Big Losses breakdown">
          {calc.segments.map(segment => (
            <li key={segment.id} className="oee-loss-item" data-zero={segment.minutes === 0}>
              <span className={`oee-swatch oee-tone-${segment.id}`} aria-hidden="true" />
              <div className="oee-loss-text">
                <span className="oee-loss-name">{segment.label}</span>
                <span className="oee-loss-group">{segment.group} · {segment.detail}</span>
              </div>
              <div className="oee-loss-numbers">
                <strong>{formatMinutes(segment.minutes)}</strong>
                <span>{formatPct(segment.shareOfPlanned)}</span>
              </div>
            </li>
          ))}
        </ol>
      </section>

      <form className="oee-workspace" onSubmit={event => event.preventDefault()}>
        <section className="oee-panel" aria-labelledby="oee-shift-heading">
          <div className="oee-panel-head">
            <h2 id="oee-shift-heading">Shift &amp; output</h2>
            {calc.totalParts === 0 && (
              <button type="button" className="btn-link" onClick={() => update(starterOeeShift())}>
                Load sample shift
              </button>
            )}
          </div>

          <div className="oee-field-grid">
            <label className="oee-span-2">
              Machine or line
              <input
                type="text"
                className="input"
                value={fields.machine}
                maxLength={120}
                placeholder="e.g. Press 4 · Line B"
                onChange={event => update({ machine: event.currentTarget.value })}
              />
            </label>
            <label>
              Shift
              <input
                type="text"
                className="input"
                value={fields.shiftName}
                maxLength={80}
                placeholder="Day shift"
                onChange={event => update({ shiftName: event.currentTarget.value })}
              />
            </label>
            <label>
              Date
              <input
                type="date"
                className="input"
                value={fields.shiftDate}
                onChange={event => update({ shiftDate: event.currentTarget.value })}
              />
            </label>
          </div>

          <div className="oee-field-grid oee-metric-inputs">
            <div className="oee-span-2 oee-shift-length">
              <label>
                Total shift length (min)
                <input
                  type="number"
                  min={0}
                  step="any"
                  inputMode="decimal"
                  className="input oee-num"
                  value={fields.totalShiftMinutes}
                  onFocus={event => event.currentTarget.select()}
                onChange={event => update({ totalShiftMinutes: event.currentTarget.value })}
                />
              </label>
              <div className="oee-presets" role="group" aria-label="Common shift lengths">
                {SHIFT_PRESETS.map(minutes => (
                  <button
                    key={minutes}
                    type="button"
                    className={"oee-preset" + (fields.totalShiftMinutes.trim() === minutes ? " is-active" : "")}
                    onClick={() => update({ totalShiftMinutes: minutes })}
                  >
                    {Number(minutes) / 60}h ({minutes}m)
                  </button>
                ))}
              </div>
            </div>

            <label className="oee-span-2">
              <span className="oee-label-row">
                <span>Ideal cycle time (sec / part)</span>
                {calc.idealPartsPerHour !== null && (
                  <span className="oee-hint">{Math.round(calc.idealPartsPerHour).toLocaleString("en-US")} parts/hr</span>
                )}
              </span>
              <input
                type="number"
                min={0}
                step="any"
                inputMode="decimal"
                className="input oee-num"
                value={fields.idealCycleSeconds}
                onFocus={event => event.currentTarget.select()}
                onChange={event => update({ idealCycleSeconds: event.currentTarget.value })}
              />
            </label>

            <label>
              Total parts produced
              <input
                type="number"
                min={0}
                step={1}
                inputMode="numeric"
                className="input oee-num"
                value={fields.totalParts}
                onFocus={event => event.currentTarget.select()}
                onChange={event => update({ totalParts: event.currentTarget.value })}
              />
            </label>

            <label>
              <span className="oee-label-row">
                <span>Scrap parts</span>
                <span className="oee-hint">{calc.goodParts.toLocaleString("en-US")} good</span>
              </span>
              <input
                type="number"
                min={0}
                step={1}
                inputMode="numeric"
                className="input oee-num"
                value={fields.scrapParts}
                onFocus={event => event.currentTarget.select()}
                onChange={event => update({ scrapParts: event.currentTarget.value })}
              />
            </label>

            <label className="oee-span-2">
              Shift notes
              <textarea
                className="textarea"
                rows={2}
                maxLength={2000}
                placeholder="Optional handover or bottleneck notes for the shift summary PDF"
                value={fields.notes}
                onChange={event => update({ notes: event.currentTarget.value })}
              />
            </label>
          </div>
        </section>

        <section className="oee-panel" aria-label="Planned stops and unplanned downtime">
          <div className="oee-stop-section">
            <div className="oee-panel-head">
              <div>
                <h2>Unplanned downtime</h2>
                <p className="oee-subhead">Availability loss · <strong>{formatMinutes(calc.unplannedDowntimeMinutes)}</strong></p>
              </div>
              <button type="button" className="btn" onClick={addUnplannedStop}>
                <Plus size={14} /> Add downtime
              </button>
            </div>
            {fields.unplannedStops.length === 0 ? (
              <p className="oee-empty">No unplanned downtime recorded.</p>
            ) : (
              <div className="oee-stop-list">
                <div className="oee-stop-head" aria-hidden="true">
                  <span>Reason</span>
                  <span className="oee-stop-min">Min</span>
                  <span>Note</span>
                  <span />
                </div>
                {fields.unplannedStops.map((stop, index) => (
                  <div key={index} className="oee-stop-row">
                    <select
                      className="select"
                      aria-label={`Unplanned downtime ${index + 1} reason`}
                      value={stop.reason}
                      onChange={event => updateUnplannedStop(index, { reason: event.currentTarget.value as UnplannedDowntimeReason })}
                    >
                      {UNPLANNED_DOWNTIME_REASONS.map(reason => <option key={reason} value={reason}>{reason}</option>)}
                    </select>
                    <input
                      type="number"
                      min={0}
                      step="any"
                      inputMode="decimal"
                      className="input oee-num oee-stop-min"
                      aria-label={`Unplanned downtime ${index + 1} minutes`}
                      value={stop.minutes}
                      onFocus={event => event.currentTarget.select()}
                      onChange={event => updateUnplannedStop(index, { minutes: event.currentTarget.value })}
                    />
                    <input
                      type="text"
                      className="input oee-stop-note"
                      aria-label={`Unplanned downtime ${index + 1} note`}
                      placeholder="Note"
                      maxLength={160}
                      value={stop.note}
                      onChange={event => updateUnplannedStop(index, { note: event.currentTarget.value })}
                    />
                    <button
                      type="button"
                      className="btn btn-ghost oee-remove"
                      aria-label={`Remove ${stop.reason} downtime`}
                      onClick={() => removeUnplannedStop(index)}
                    >
                      <Trash2 size={14} />
                    </button>
                  </div>
                ))}
              </div>
            )}
          </div>

          <div className="oee-stop-section oee-stop-planned">
            <div className="oee-panel-head">
              <div>
                <h2>Planned stops</h2>
                <p className="oee-subhead">Excluded from planned production time · <strong>{formatMinutes(calc.plannedStopMinutes)}</strong></p>
              </div>
              <button type="button" className="btn" onClick={addPlannedStop}>
                <Plus size={14} /> Add planned stop
              </button>
            </div>
            {fields.plannedStops.length === 0 ? (
              <p className="oee-empty">No planned stops excluded.</p>
            ) : (
              <div className="oee-stop-list">
                <div className="oee-stop-head" aria-hidden="true">
                  <span>Reason</span>
                  <span className="oee-stop-min">Min</span>
                  <span>Note</span>
                  <span />
                </div>
                {fields.plannedStops.map((stop, index) => (
                  <div key={index} className="oee-stop-row">
                    <select
                      className="select"
                      aria-label={`Planned stop ${index + 1} reason`}
                      value={stop.reason}
                      onChange={event => updatePlannedStop(index, { reason: event.currentTarget.value as PlannedStopReason })}
                    >
                      {PLANNED_STOP_REASONS.map(reason => <option key={reason} value={reason}>{reason}</option>)}
                    </select>
                    <input
                      type="number"
                      min={0}
                      step="any"
                      inputMode="decimal"
                      className="input oee-num oee-stop-min"
                      aria-label={`Planned stop ${index + 1} minutes`}
                      value={stop.minutes}
                      onFocus={event => event.currentTarget.select()}
                      onChange={event => updatePlannedStop(index, { minutes: event.currentTarget.value })}
                    />
                    <input
                      type="text"
                      className="input oee-stop-note"
                      aria-label={`Planned stop ${index + 1} note`}
                      placeholder="Note"
                      maxLength={160}
                      value={stop.note}
                      onChange={event => updatePlannedStop(index, { note: event.currentTarget.value })}
                    />
                    <button
                      type="button"
                      className="btn btn-ghost oee-remove"
                      aria-label={`Remove ${stop.reason} planned stop`}
                      onClick={() => removePlannedStop(index)}
                    >
                      <Trash2 size={14} />
                    </button>
                  </div>
                ))}
              </div>
            )}
          </div>
        </section>
      </form>

      <OpenInWorkspace kind={oeeShifts} work={work} />
    </>}
  </div>;
}
