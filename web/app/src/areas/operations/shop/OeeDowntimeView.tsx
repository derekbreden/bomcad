import { useState } from "react";
import { AlertTriangle, Check, RefreshCw, X } from "lucide-react";
import type { MesExternalOutboxEntryDto, MesOeeReportDto } from "../../../api/mesClient";
import { parseDecimal } from "../../../lib/format";

export interface OeeDowntimeViewProps {
  report: MesOeeReportDto | null;
  workCenterFilter: string;
  onWorkCenterFilterChange: (wc: string) => void;
  outboxEvents: MesExternalOutboxEntryDto[];
  hasExternalOrders: boolean;
  canWrite: boolean;
  busy: boolean;
  onRefresh: () => void;
  onLogMachineEvent: (payload: {
    work_center_id: string;
    state: "alarm" | "idle" | "setup" | "running";
    duration_seconds: number;
    alarm_code?: string;
    alarm_message?: string;
  }) => Promise<void> | void;
  onAckOutbox: (eventId: string, ack: boolean) => Promise<void> | void;
}

const LOSS_COLORS: Record<string, string> = {
  equipment_failure: "#b42318",
  setup_and_adjustment: "#a85000",
  idling_and_minor_stops: "#9a6700",
  reduced_speed: "#1d4ed8",
  process_defects: "#6d28d9",
  reduced_yield: "#9333ea",
};

function fmtPct(raw?: string): string {
  const num = parseDecimal(String(raw ?? "0"));
  return `${num.toFixed(1)}%`;
}

export function OeeDowntimeView({
  report,
  workCenterFilter,
  onWorkCenterFilterChange,
  outboxEvents,
  hasExternalOrders,
  canWrite,
  busy,
  onRefresh,
  onLogMachineEvent,
  onAckOutbox,
}: OeeDowntimeViewProps) {
  const [loggingEvent, setLoggingEvent] = useState(false);
  const [showEmptyOutbox, setShowEmptyOutbox] = useState(false);
  const [wcId, setWcId] = useState("WC-LASER");
  const [eventState, setEventState] = useState<"alarm" | "idle" | "setup" | "running">("alarm");
  const [durationMin, setDurationMin] = useState("15");
  const [alarmCode, setAlarmCode] = useState("ALM-COOLANT");
  const [alarmMessage, setAlarmMessage] = useState("Coolant pressure drop");

  const workCenters = report?.by_work_center.map(row => row.work_center_id) ?? [];
  const totalLossMinutes = (report?.six_big_losses ?? []).reduce(
    (sum, row) => sum + parseDecimal(row.lost_minutes),
    0,
  );
  const showOutbox = hasExternalOrders || outboxEvents.length > 0 || showEmptyOutbox;

  return (
    <div style={{ display: "grid", gap: 20 }} data-testid="shop-oee-view">
      <div style={{ display: "flex", flexWrap: "wrap", alignItems: "center", justifyContent: "space-between", gap: 10 }}>
        <div style={{ display: "flex", flexWrap: "wrap", gap: 8, alignItems: "center" }}>
          <label style={{ display: "inline-flex", alignItems: "center", gap: 6, fontSize: 13, whiteSpace: "nowrap" }}>
            Work center
            <select
              className="select"
              value={workCenterFilter}
              onChange={e => onWorkCenterFilterChange(e.target.value)}
            >
              <option value="">All work centers</option>
              {workCenters.map(wc => <option key={wc} value={wc}>{wc}</option>)}
            </select>
          </label>
          <button type="button" className="btn" onClick={onRefresh}>
            <RefreshCw size={14} /> Refresh
          </button>
        </div>

        <div style={{ display: "flex", flexWrap: "wrap", gap: 8 }}>
          {canWrite && (
            <button type="button" className="btn" onClick={() => setLoggingEvent(open => !open)}>
              <AlertTriangle size={14} /> {loggingEvent ? "Close event form" : "Log downtime / alarm"}
            </button>
          )}
          {!showOutbox && (
            <button type="button" className="btn btn-ghost" onClick={() => setShowEmptyOutbox(true)}>
              External-ERP outbox
            </button>
          )}
        </div>
      </div>

      {loggingEvent && canWrite && (
        <form
          className="shop-section-box"
          onSubmit={e => {
            e.preventDefault();
            const mins = Math.max(1, parseDecimal(durationMin));
            void onLogMachineEvent({
              work_center_id: wcId.trim() || "WC-SHOP",
              state: eventState,
              duration_seconds: Math.round(mins * 60),
              alarm_code: eventState === "alarm" ? alarmCode.trim() || undefined : undefined,
              alarm_message: alarmMessage.trim() || undefined,
            });
            setLoggingEvent(false);
          }}
        >
          <h3>Record machine event / breakdown</h3>
          <div className="shop-form-grid">
            <label>
              Work center
              <input type="text" className="input" value={wcId} onChange={e => setWcId(e.target.value)} required />
            </label>
            <label>
              State
              <select className="select" value={eventState} onChange={e => setEventState(e.target.value as typeof eventState)}>
                <option value="alarm">Alarm / Breakdown</option>
                <option value="setup">Setup / Changeover</option>
                <option value="idle">Idle / Wait</option>
                <option value="running">Running</option>
              </select>
            </label>
            <label>
              Duration (min)
              <input type="number" min={1} step="any" className="input" value={durationMin} onChange={e => setDurationMin(e.target.value)} />
            </label>
            <label>
              Alarm code
              <input type="text" className="input" value={alarmCode} onChange={e => setAlarmCode(e.target.value)} />
            </label>
            <label className="shop-form-span">
              Description
              <input type="text" className="input" value={alarmMessage} onChange={e => setAlarmMessage(e.target.value)} />
            </label>
          </div>
          <div>
            <button type="submit" className="btn btn-primary" disabled={busy}>Record event</button>
          </div>
        </form>
      )}

      {report ? (
        <>
          <section className="shop-oee-kpis" aria-label="Live shop OEE">
            <div className="shop-oee-kpi">
              <span>OEE</span>
              <strong>{fmtPct(report.oee_pct)}</strong>
              <small>{report.planned_production_minutes} min planned · {report.planned_downtime_minutes} min excluded</small>
            </div>
            <div className="shop-oee-kpi">
              <span>Availability</span>
              <strong>{fmtPct(report.availability_pct)}</strong>
              <small>{report.run_minutes} min run · {report.unplanned_downtime_minutes} min downtime</small>
            </div>
            <div className="shop-oee-kpi">
              <span>Performance</span>
              <strong>{fmtPct(report.performance_pct)}</strong>
              <small>{report.ideal_run_minutes} min ideal / {report.run_minutes} min run</small>
            </div>
            <div className="shop-oee-kpi">
              <span>Quality</span>
              <strong>{fmtPct(report.quality_pct)}</strong>
              <small>{report.good_qty} good · {report.scrap_qty} scrap</small>
            </div>
          </section>

          <section className="shop-section-box" aria-labelledby="shop-six-losses-heading">
            <div style={{ display: "flex", flexWrap: "wrap", justifyContent: "space-between", alignItems: "baseline", gap: 8 }}>
              <h3 id="shop-six-losses-heading">Six Big Losses Pareto</h3>
              <span style={{ fontSize: 13, color: "var(--ink-secondary)", fontVariantNumeric: "tabular-nums" }}>
                {totalLossMinutes.toFixed(1)} min total losses
              </span>
            </div>

            {report.six_big_losses.length > 0 && totalLossMinutes > 0 ? (
              <>
                <div className="shop-pareto-bar" role="img" aria-label={report.six_big_losses.map(row => `${row.label}: ${row.lost_minutes} min (${row.share_pct}%)`).join(", ")}>
                  {report.six_big_losses.map(row => {
                    const share = parseDecimal(row.share_pct);
                    if (share <= 0) return null;
                    return (
                      <div
                        key={row.loss}
                        className="shop-pareto-seg"
                        style={{ width: `${share}%`, background: LOSS_COLORS[row.loss] ?? "#596779" }}
                        title={`${row.label}: ${row.lost_minutes} min (${row.share_pct}%)`}
                      >
                        {share >= 14 ? `${row.label} · ${row.lost_minutes}m` : share >= 7 ? `${row.lost_minutes}m` : ""}
                      </div>
                    );
                  })}
                </div>

                <div className="table-wrap">
                  <table className="data-table">
                    <thead>
                      <tr>
                        <th>Loss category</th>
                        <th style={{ textAlign: "right" }}>Lost min</th>
                        <th style={{ textAlign: "right" }}>Share</th>
                        <th style={{ textAlign: "right" }}>Events</th>
                      </tr>
                    </thead>
                    <tbody>
                      {report.six_big_losses.map(row => (
                        <tr key={row.loss}>
                          <td>
                            <span style={{
                              display: "inline-block",
                              width: 10,
                              height: 10,
                              borderRadius: 3,
                              marginRight: 8,
                              background: LOSS_COLORS[row.loss] ?? "#596779",
                            }} />
                            <strong>{row.label}</strong>
                          </td>
                          <td style={{ textAlign: "right", fontVariantNumeric: "tabular-nums" }}>{row.lost_minutes}</td>
                          <td style={{ textAlign: "right", fontVariantNumeric: "tabular-nums" }}>{row.share_pct}%</td>
                          <td style={{ textAlign: "right", fontVariantNumeric: "tabular-nums" }}>{row.occurrences}</td>
                        </tr>
                      ))}
                    </tbody>
                  </table>
                </div>
              </>
            ) : (
              <p style={{ margin: 0, fontSize: 13, color: "var(--ink-muted)" }}>
                No downtime or scrap losses recorded in this window.
              </p>
            )}
          </section>

          <div className="shop-split-grid">
            <section className="shop-section-box">
              <h3>Work-center OEE</h3>
              {report.by_work_center.length === 0 ? (
                <p style={{ margin: 0, fontSize: 13, color: "var(--ink-muted)" }}>No work center executions yet.</p>
              ) : (
                <div className="table-wrap">
                  <table className="data-table">
                    <thead>
                      <tr>
                        <th>Work center</th>
                        <th style={{ textAlign: "right" }}>A</th>
                        <th style={{ textAlign: "right" }}>P</th>
                        <th style={{ textAlign: "right" }}>Q</th>
                        <th style={{ textAlign: "right" }}>OEE</th>
                      </tr>
                    </thead>
                    <tbody>
                      {report.by_work_center.map(wc => (
                        <tr key={wc.work_center_id}>
                          <td><strong>{wc.work_center_id}</strong></td>
                          <td style={{ textAlign: "right", fontVariantNumeric: "tabular-nums" }}>{fmtPct(wc.availability_pct)}</td>
                          <td style={{ textAlign: "right", fontVariantNumeric: "tabular-nums" }}>{fmtPct(wc.performance_pct)}</td>
                          <td style={{ textAlign: "right", fontVariantNumeric: "tabular-nums" }}>{fmtPct(wc.quality_pct)}</td>
                          <td style={{ textAlign: "right", fontVariantNumeric: "tabular-nums" }}><strong>{fmtPct(wc.oee_pct)}</strong></td>
                        </tr>
                      ))}
                    </tbody>
                  </table>
                </div>
              )}
            </section>

            <section className="shop-section-box">
              <h3>Top downtime &amp; scrap causes</h3>
              {report.downtime_pareto.length === 0 && report.scrap_pareto.length === 0 ? (
                <p style={{ margin: 0, fontSize: 13, color: "var(--ink-muted)" }}>No categorized stops or scrap recorded.</p>
              ) : (
                <div className="table-wrap">
                  <table className="data-table">
                    <thead>
                      <tr>
                        <th>Code</th>
                        <th>Cause</th>
                        <th style={{ textAlign: "right" }}>Amount</th>
                      </tr>
                    </thead>
                    <tbody>
                      {report.downtime_pareto.map(row => (
                        <tr key={`dt-${row.code}`}>
                          <td className="mono">{row.code}</td>
                          <td>{row.label}</td>
                          <td style={{ textAlign: "right", fontVariantNumeric: "tabular-nums" }}>{row.value} min</td>
                        </tr>
                      ))}
                      {report.scrap_pareto.map(row => (
                        <tr key={`scr-${row.code}`}>
                          <td className="mono">{row.code}</td>
                          <td>{row.label}</td>
                          <td style={{ textAlign: "right", fontVariantNumeric: "tabular-nums" }}>{row.value} pcs</td>
                        </tr>
                      ))}
                    </tbody>
                  </table>
                </div>
              )}
            </section>
          </div>
        </>
      ) : (
        <div className="shop-section-box">
          <p style={{ margin: 0, fontSize: 13, color: "var(--ink-muted)" }}>Loading live OEE analytics…</p>
        </div>
      )}

      {showOutbox && (
        <section className="shop-section-box" aria-labelledby="shop-outbox-heading">
          <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 8 }}>
            <h3 id="shop-outbox-heading">External-ERP Outbox (beside SAP / ERP)</h3>
            <span className="shop-status-pill">{outboxEvents.length} events</span>
          </div>
          {outboxEvents.length === 0 ? (
            <p style={{ margin: 0, fontSize: 13, color: "var(--ink-muted)" }}>
              No pending external-ERP outbox events. Confirmations, transfers, and QA holds on external orders queue here automatically.
            </p>
          ) : (
            <div className="table-wrap">
              <table className="data-table">
                <thead>
                  <tr>
                    <th>System / External Order</th>
                    <th>Kind</th>
                    <th>Status</th>
                    <th style={{ textAlign: "right" }}>Delivery</th>
                  </tr>
                </thead>
                <tbody>
                  {outboxEvents.map(ev => (
                    <tr key={ev.event_id}>
                      <td>
                        <strong>{ev.system}</strong> · {ev.external_order_id}
                        <div style={{ fontSize: 12, color: "var(--ink-muted)" }}>{ev.work_order_id} · #{ev.sequence}</div>
                      </td>
                      <td>{ev.kind}</td>
                      <td>
                        <span className="shop-status-pill" data-tone={ev.status === "acked" ? "ok" : ev.status === "nacked" ? "err" : "warn"}>
                          {ev.status}
                        </span>
                      </td>
                      <td style={{ textAlign: "right" }}>
                        {canWrite && ev.status !== "acked" && (
                          <div style={{ display: "inline-flex", gap: 6 }}>
                            <button type="button" className="btn" disabled={busy} onClick={() => void onAckOutbox(ev.event_id, true)}>
                              <Check size={13} /> Ack
                            </button>
                            <button type="button" className="btn btn-ghost" disabled={busy} onClick={() => void onAckOutbox(ev.event_id, false)}>
                              <X size={13} /> Nack
                            </button>
                          </div>
                        )}
                      </td>
                    </tr>
                  ))}
                </tbody>
              </table>
            </div>
          )}
        </section>
      )}
    </div>
  );
}
