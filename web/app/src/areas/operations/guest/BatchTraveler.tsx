import { useEffect, useMemo, useRef, useState } from "react";
import { Download, FileSpreadsheet, Plus, Printer, Trash2 } from "lucide-react";
import { formatMoney, formatShortDate } from "../../../lib/format";
import { printDocument } from "../../../lib/printDocument";
import { workLink } from "../../../kept/link";
import { OpenInWorkspace } from "../../../kept/OpenInWorkspace";
import { saveFile } from "../../../kept/save";
import { OpenWorkFile, SavedWork } from "../../../kept/SavedWork";
import { ShareWork } from "../../../kept/ShareWork";
import { sheetHtml, sheetPdf } from "../../../kept/sheet";
import { useKeptWork, useWorkDrop } from "../../../kept/useKeptWork";
import { newWork, sameFields, type KeptWork } from "../../../kept/work";
import {
  batchTravelerCsv,
  batchTravelerFileName,
  batchTravelers,
  batchTravelerSheet,
  blankBatchTraveler,
  calculateBatchTraveler,
  formatDuration,
  formatHours,
  starterBatchTraveler,
  type BatchTravelerFields,
  type RoutingStepInput,
} from "./batchTravelerWork";
import "./batchTraveler.css";

type TravelerWork = KeptWork<BatchTravelerFields>;

const OP_COLORS = ["#095d56", "#1d4ed8", "#a85000", "#6d28d9", "#0f766e", "#b42318"];

export function BatchTraveler() {
  const kept = useKeptWork([batchTravelers], batchTravelers, () => newWork(batchTravelers, starterBatchTraveler()));
  const [listing, setListing] = useState(false);
  const [issue, setIssue] = useState("");
  const [share, setShare] = useState<{ work: TravelerWork; link?: string }>();
  const [shareOpen, setShareOpen] = useState(false);
  const [pdfBusy, setPdfBusy] = useState(false);

  const work = kept.opened?.work;
  const current = useRef<TravelerWork | undefined>(work);
  current.current = work;

  const calc = useMemo(() => (work ? calculateBatchTraveler(work.draft) : undefined), [work]);

  useEffect(() => {
    if (!work) return;
    let live = true;
    const timer = setTimeout(() => {
      void workLink(batchTravelers, work).then(link => {
        if (live) setShare({ work, link });
      });
    }, 220);
    return () => {
      live = false;
      clearTimeout(timer);
    };
  }, [work]);

  async function open(input: File | string) {
    setIssue("");
    const result = await kept.open(input).catch(() => undefined);
    if (!result) {
      setIssue("Choose a job traveler PDF saved from this tool.");
      return;
    }
    setListing(false);
  }

  const holding = useWorkDrop(input => void open(input));

  function update(patch: Partial<BatchTravelerFields>) {
    const now = current.current;
    if (!now) return;
    const next = batchTravelers.fields({ ...now.draft, ...patch });
    if (!next || sameFields(next, now.draft)) return;
    const updated: TravelerWork = { ...now, draft: next, updatedAt: new Date().toISOString() };
    current.current = updated;
    void kept.keep(updated, now);
  }

  function updateOp(index: number, patch: Partial<RoutingStepInput>) {
    if (!work) return;
    const nextOps = work.draft.operations.map((op, idx) => (idx === index ? { ...op, ...patch } : op));
    update({ operations: nextOps });
  }

  function applyUniformSendAhead(batchSize: number) {
    if (!work) return;
    const lastIdx = work.draft.operations.length - 1;
    const nextOps = work.draft.operations.map((op, idx) => ({
      ...op,
      sendAheadQty: idx < lastIdx ? String(batchSize) : "0",
    }));
    update({ operations: nextOps });
  }

  function addOp() {
    if (!work) return;
    const nextSeq = (work.draft.operations.length + 1) * 10;
    update({
      operations: [
        ...work.draft.operations,
        {
          seq: nextSeq,
          name: `Operation ${nextSeq}`,
          workCenter: `WC-${work.draft.operations.length + 1}`,
          setupMinutes: "15",
          runMinutesPerUnit: "4",
          hourlyRate: "85",
          sendAheadQty: "0",
          qaCheck: false,
        },
      ],
    });
  }

  function removeOp(index: number) {
    if (!work || work.draft.operations.length <= 1) return;
    const filtered = work.draft.operations
      .filter((_, idx) => idx !== index)
      .map((op, idx) => ({ ...op, seq: (idx + 1) * 10 }));
    update({ operations: filtered });
  }

  async function downloadPdf() {
    if (!work) return;
    setPdfBusy(true);
    setIssue("");
    try {
      const link = share?.work === work ? share.link : await workLink(batchTravelers, work);
      const blob = await sheetPdf(batchTravelerSheet(work), batchTravelers, work, link);
      await saveFile(blob, batchTravelerFileName(work, "pdf"));
    } catch {
      setIssue("Couldn’t prepare the job traveler PDF. Try again.");
    } finally {
      setPdfBusy(false);
    }
  }

  function printTraveler() {
    if (!work) return;
    setIssue("");
    const link = share?.work === work ? share.link : undefined;
    const printed = printDocument(sheetHtml(batchTravelerSheet(work), batchTravelers.noun, link), batchTravelers.title(work.draft));
    if (!printed) setIssue("Download the PDF to print it.");
  }

  async function downloadCsv() {
    if (!work || !calc) return;
    const csv = batchTravelerCsv(work.draft, calc);
    await saveFile(new Blob([csv], { type: "text/csv;charset=utf-8" }), batchTravelerFileName(work, "csv"));
  }

  if (!work || !calc) return <p className="tool-opening" role="status">Opening job traveler…</p>;
  const fields = work.draft;
  const activeShareLink = share?.work === work ? share.link : undefined;
  const scaleMax = Math.max(1, calc.sequentialTotalMin, calc.overlappedTotalMin);
  const firstSendAhead = calc.operations[0]?.sendAheadQty ?? 0;
  const sliderVal = firstSendAhead > 0 && firstSendAhead < calc.qty ? firstSendAhead : calc.qty;

  return (
    <div className={"trv-tool" + (holding ? " kept-holding" : "")}>
      <div className="kept-toolbar trv-toolbar">
        <div className="trv-toolbar-group">
          {listing
            ? <button type="button" className="btn" onClick={() => setListing(false)}>Back to current job</button>
            : <button type="button" className="btn btn-ghost" onClick={() => setListing(true)}>Saved travelers</button>}
          <button type="button" className="btn btn-ghost" onClick={() => {
            kept.show(newWork(batchTravelers, blankBatchTraveler()));
            setListing(false);
            setIssue("");
          }}>
            <Plus size={15} /> New blank job
          </button>
          <OpenWorkFile label="Open traveler PDF" onOpen={file => void open(file)} />
        </div>
        {!listing && (
          <div className="trv-toolbar-group">
            <button type="button" className="btn btn-primary" disabled={pdfBusy} onClick={() => void downloadPdf()}>
              <Download size={14} /> {pdfBusy ? "Preparing QR PDF…" : "Download Traveler PDF"}
            </button>
            <button type="button" className="btn" onClick={printTraveler}>
              <Printer size={14} /> Print
            </button>
            <button type="button" className="btn" onClick={() => void downloadCsv()}>
              <FileSpreadsheet size={14} /> Export CSV
            </button>
            <ShareWork
              link={activeShareLink}
              title={batchTravelers.title(fields)}
              subtitle={`${calc.qty} pcs · ${formatDuration(calc.overlappedTotalMin)} overlapped`}
              noun={batchTravelers.noun}
              code={false}
              codeOpen={shareOpen}
              onCodeOpen={setShareOpen}
            />
          </div>
        )}
      </div>

      {kept.unkept && <p className="kept-status" role="status">This job couldn’t be kept on this device. Download its PDF to keep a copy.</p>}
      {kept.unread && <p className="kept-issue" role="alert">This link couldn’t be opened. Ask for the traveler PDF or a new link.</p>}
      {issue && <p className="kept-issue" role="alert">{issue}</p>}

      {listing ? (
        <SavedWork
          kind={batchTravelers}
          detail={saved => {
            const summary = calculateBatchTraveler(saved);
            return [
              `${summary.qty} pcs`,
              `${formatDuration(summary.overlappedTotalMin)} overlapped`,
              `Cost ${formatMoney(summary.quotedCostTotal)}`,
            ].join(" · ");
          }}
          state={saved => formatShortDate(saved.draft.dueDate || saved.updatedAt.slice(0, 10), true)}
          onOpen={saved => { kept.show(saved); setListing(false); }}
        />
      ) : (
        <>
          <section className="trv-scoreboard" aria-label="Lead time and cost summary" aria-live="polite">
            <div className="trv-kpi trv-kpi-primary">
              <span>Overlapped lead time</span>
              <strong>{formatDuration(calc.overlappedTotalMin)}</strong>
              <small>
                Saves {formatDuration(calc.timeSavedMin)} ({calc.timeSavedPct.toFixed(0)}%) vs. sequential
              </small>
            </div>
            <div className="trv-kpi">
              <span>Sequential lead time</span>
              <strong>{formatDuration(calc.sequentialTotalMin)}</strong>
              <small>Full batch ({calc.qty} pcs) per step</small>
            </div>
            <div className="trv-kpi">
              <span>Bottleneck step</span>
              <strong>{calc.bottleneck ? `OP${calc.bottleneck.seq}` : "—"}</strong>
              <small>
                {calc.bottleneck ? `${calc.bottleneck.name} · ${formatDuration(calc.bottleneck.totalMinutes)}` : "Add operations"}
              </small>
            </div>
            <div className="trv-kpi">
              <span>Quoted job cost</span>
              <strong>{formatMoney(calc.quotedCostTotal)}</strong>
              <small>
                {formatMoney(calc.unitCost)}/ea · Suggest {formatMoney(calc.suggestedPriceTotal)} ({calc.targetMarginPct.toFixed(0)}%)
              </small>
            </div>
          </section>

          <section className="trv-timeline" aria-labelledby="trv-timeline-heading">
            <div className="trv-timeline-head">
              <div>
                <h2 id="trv-timeline-heading">Sequential vs. Overlapped Timeline</h2>
                <p className="trv-sub">
                  Non-overtake transfer-batch schedule across {calc.operations.length} routing steps
                </p>
              </div>
              {calc.operations.length > 1 && (
                <label className="trv-slider-wrap">
                  <span>
                    Transfer batch (send-ahead):{" "}
                    <strong>{sliderVal >= calc.qty ? `Full batch (${calc.qty} pcs)` : `${sliderVal} pcs`}</strong>
                  </span>
                  <input
                    type="range"
                    min={1}
                    max={Math.max(1, calc.qty)}
                    step={1}
                    aria-label="Transfer batch size"
                    value={sliderVal}
                    onChange={e => {
                      const val = Number(e.currentTarget.value);
                      applyUniformSendAhead(val >= calc.qty ? 0 : val);
                    }}
                  />
                </label>
              )}
            </div>

            <div className="trv-gantt-block">
              <div className="trv-gantt-label">
                <strong>Overlapped</strong>
                <span>{formatDuration(calc.overlappedTotalMin)}</span>
              </div>
              <div className="trv-gantt-rows" aria-label="Overlapped schedule">
                {calc.operations.map((op, idx) => {
                  const leftPct = (op.ovStartMin / scaleMax) * 100;
                  const widthPct = Math.max(2, ((op.ovEndMin - op.ovStartMin) / scaleMax) * 100);
                  const color = OP_COLORS[idx % OP_COLORS.length];
                  return (
                    <div key={`ov-${op.seq}`} className="trv-gantt-row">
                      <span className="trv-row-name">
                        <span className="trv-row-label"><strong>OP{op.seq}</strong> {op.name}</span>
                        <em className="trv-bn-tag" data-active={op.isBottleneck ? "true" : "false"} aria-hidden={!op.isBottleneck}>
                          Bottleneck
                        </em>
                      </span>
                      <div className="trv-track">
                        <div
                          className="trv-bar"
                          style={{ left: `${leftPct}%`, width: `${widthPct}%`, background: color }}
                          title={`OP${op.seq} ${op.name}: ${formatHours(op.ovStartMin)} to ${formatHours(op.ovEndMin)} · ${op.handoffLabel}`}
                        >
                          <span>{formatHours(op.ovStartMin)}–{formatHours(op.ovEndMin)}</span>
                        </div>
                      </div>
                      <span className="trv-row-time">{formatDuration(op.totalMinutes)}</span>
                    </div>
                  );
                })}
              </div>
            </div>

            <div className="trv-gantt-block trv-gantt-seq">
              <div className="trv-gantt-label">
                <strong>Sequential (no overlap)</strong>
                <span>{formatDuration(calc.sequentialTotalMin)}</span>
              </div>
              <div className="trv-gantt-rows" aria-label="Sequential schedule">
                {calc.operations.map((op, idx) => {
                  const leftPct = (op.seqStartMin / scaleMax) * 100;
                  const widthPct = Math.max(2, ((op.seqEndMin - op.seqStartMin) / scaleMax) * 100);
                  const color = OP_COLORS[idx % OP_COLORS.length];
                  return (
                    <div key={`seq-${op.seq}`} className="trv-gantt-row">
                      <span className="trv-row-name">
                        <strong>OP{op.seq}</strong> {op.name}
                      </span>
                      <div className="trv-track">
                        <div
                          className="trv-bar trv-bar-muted"
                          style={{ left: `${leftPct}%`, width: `${widthPct}%`, background: color }}
                          title={`Sequential OP${op.seq}: ${formatHours(op.seqStartMin)} to ${formatHours(op.seqEndMin)}`}
                        >
                          <span>{formatHours(op.seqStartMin)}–{formatHours(op.seqEndMin)}</span>
                        </div>
                      </div>
                      <span className="trv-row-time">{formatHours(op.seqEndMin)}</span>
                    </div>
                  );
                })}
              </div>
            </div>
          </section>

          <form className="trv-editor" aria-labelledby="trv-job-heading" onSubmit={e => e.preventDefault()}>
            <div className="trv-editor-head">
              <h2 id="trv-job-heading">Job &amp; Routing Steps</h2>
              {!fields.jobTitle && (
                <button type="button" className="btn-link" onClick={() => update(starterBatchTraveler())}>
                  Load sample bracket job
                </button>
              )}
            </div>

            <div className="trv-meta-grid">
              <label className="trv-span-2">
                Job title
                <input
                  type="text"
                  className="input"
                  value={fields.jobTitle}
                  maxLength={140}
                  placeholder="e.g. 25 Custom Mounting Brackets"
                  onChange={e => update({ jobTitle: e.currentTarget.value })}
                />
              </label>
              <label>
                Part number
                <input
                  type="text"
                  className="input"
                  value={fields.partNumber}
                  maxLength={64}
                  placeholder="BRK-250"
                  onChange={e => update({ partNumber: e.currentTarget.value })}
                />
              </label>
              <label>
                Revision
                <input
                  type="text"
                  className="input"
                  value={fields.revision}
                  maxLength={16}
                  onChange={e => update({ revision: e.currentTarget.value })}
                />
              </label>
              <label>
                Customer
                <input
                  type="text"
                  className="input"
                  value={fields.customer}
                  maxLength={120}
                  onChange={e => update({ customer: e.currentTarget.value })}
                />
              </label>
              <label>
                Due date
                <input
                  type="date"
                  className="input"
                  value={fields.dueDate}
                  onChange={e => update({ dueDate: e.currentTarget.value })}
                />
              </label>
              <label>
                Batch quantity
                <input
                  type="number"
                  min={1}
                  step={1}
                  className="input trv-num"
                  value={fields.batchQty}
                  onChange={e => update({ batchQty: e.currentTarget.value })}
                />
              </label>
              <label>
                Material ($ / unit)
                <input
                  type="number"
                  min={0}
                  step="any"
                  className="input trv-num"
                  value={fields.materialCostPerUnit}
                  onChange={e => update({ materialCostPerUnit: e.currentTarget.value })}
                />
              </label>
              <label>
                Target margin (%)
                <input
                  type="number"
                  min={0}
                  max={95}
                  step="any"
                  className="input trv-num"
                  value={fields.targetMarginPct}
                  onChange={e => update({ targetMarginPct: e.currentTarget.value })}
                />
              </label>
            </div>

            <div className="trv-ops-section">
              <div className="trv-editor-head">
                <h3>Operations</h3>
                <button type="button" className="btn" onClick={addOp}>
                  <Plus size={14} /> Add operation
                </button>
              </div>
              <div className="table-wrap">
                <table className="data-table trv-ops-table">
                  <thead>
                    <tr>
                      <th>Seq</th>
                      <th>Operation</th>
                      <th>Work center</th>
                      <th>Setup (min)</th>
                      <th>Run (min/ea)</th>
                      <th>Rate ($/hr)</th>
                      <th>Send-ahead</th>
                      <th>QA</th>
                      <th aria-label="Remove" />
                    </tr>
                  </thead>
                  <tbody>
                    {fields.operations.map((op, idx) => {
                      const isLast = idx === fields.operations.length - 1;
                      return (
                        <tr key={idx}>
                          <td className="trv-num"><strong>OP{op.seq}</strong></td>
                          <td>
                            <input
                              type="text"
                              className="input"
                              aria-label={`Operation ${idx + 1} name`}
                              value={op.name}
                              onChange={e => updateOp(idx, { name: e.currentTarget.value })}
                            />
                          </td>
                          <td>
                            <input
                              type="text"
                              className="input"
                              aria-label={`Operation ${idx + 1} work center`}
                              value={op.workCenter}
                              onChange={e => updateOp(idx, { workCenter: e.currentTarget.value })}
                            />
                          </td>
                          <td>
                            <input
                              type="number"
                              min={0}
                              step="any"
                              className="input trv-num trv-narrow"
                              aria-label={`Operation ${idx + 1} setup minutes`}
                              value={op.setupMinutes}
                              onChange={e => updateOp(idx, { setupMinutes: e.currentTarget.value })}
                            />
                          </td>
                          <td>
                            <input
                              type="number"
                              min={0}
                              step="any"
                              className="input trv-num trv-narrow"
                              aria-label={`Operation ${idx + 1} run minutes`}
                              value={op.runMinutesPerUnit}
                              onChange={e => updateOp(idx, { runMinutesPerUnit: e.currentTarget.value })}
                            />
                          </td>
                          <td>
                            <input
                              type="number"
                              min={0}
                              step="any"
                              className="input trv-num trv-narrow"
                              aria-label={`Operation ${idx + 1} hourly rate`}
                              value={op.hourlyRate}
                              onChange={e => updateOp(idx, { hourlyRate: e.currentTarget.value })}
                            />
                          </td>
                          <td>
                            {isLast ? (
                              <span style={{ fontSize: 12, color: "var(--ink-muted)" }}>Final</span>
                            ) : (
                              <input
                                type="number"
                                min={0}
                                step={1}
                                className="input trv-num trv-narrow"
                                aria-label={`Operation ${idx + 1} send-ahead qty`}
                                value={op.sendAheadQty}
                                onChange={e => updateOp(idx, { sendAheadQty: e.currentTarget.value })}
                              />
                            )}
                          </td>
                          <td style={{ textAlign: "center" }}>
                            <input
                              type="checkbox"
                              aria-label={`Operation ${idx + 1} QA check`}
                              checked={op.qaCheck}
                              onChange={e => updateOp(idx, { qaCheck: e.currentTarget.checked })}
                            />
                          </td>
                          <td>
                            <button
                              type="button"
                              className="btn btn-ghost"
                              disabled={fields.operations.length <= 1}
                              aria-label={`Remove operation ${idx + 1}`}
                              onClick={() => removeOp(idx)}
                            >
                              <Trash2 size={14} />
                            </button>
                          </td>
                        </tr>
                      );
                    })}
                  </tbody>
                </table>
              </div>
            </div>

            <label className="trv-notes">
              Shop floor instructions
              <textarea
                className="textarea"
                rows={2}
                maxLength={2000}
                placeholder="Notes printed on the QR job traveler PDF"
                value={fields.notes}
                onChange={e => update({ notes: e.currentTarget.value })}
              />
            </label>
          </form>

          <OpenInWorkspace kind={batchTravelers} work={work} />
        </>
      )}
    </div>
  );
}
