import { useState } from "react";
import {
  ArrowRight,
  CheckCircle2,
  ChevronDown,
  ChevronUp,
  Flame,
  Moon,
  Pause,
  Play,
  Printer,
  RotateCcw,
  ShieldAlert,
  Wrench,
} from "lucide-react";
import { formatMoney, formatShortDate, parseDecimal } from "../../../lib/format";
import { computeJobCosts, printWorkOrderTraveler, type ShopOperationRow, type ShopWorkOrder } from "./shopTypes";

export interface BenchQueueViewProps {
  workOrders: ShopWorkOrder[];
  focusedWoId: string | null;
  costingByWo: Record<string, Record<string, unknown> | undefined>;
  canClock: boolean;
  canRelease: boolean;
  busyKey: string | null;
  onFocusWo: (woId: string) => void;
  onClockPhase: (wo: ShopWorkOrder, op: ShopOperationRow, phase: "start_setup" | "start_run" | "start_unattended_spindle") => void;
  onResume: (wo: ShopWorkOrder, op: ShopOperationRow) => void;
  onOpenPause: (wo: ShopWorkOrder, op: ShopOperationRow) => void;
  onOpenYield: (wo: ShopWorkOrder, op: ShopOperationRow) => void;
  onTransfer: (wo: ShopWorkOrder, op: ShopOperationRow, qty: number) => void;
  onOpenScrap: (wo: ShopWorkOrder, op: ShopOperationRow) => void;
  onOpenDrawer: (wo: ShopWorkOrder) => void;
  onOpenRelease: (wo: ShopWorkOrder) => void;
}

function opTone(status: ShopOperationRow["status"]): "ok" | "warn" | "err" | "info" | undefined {
  if (status === "Running" || status === "Completed") return "ok";
  if (status === "Paused") return "warn";
  if (status === "BlockedByNcr") return "err";
  if (status === "Ready") return "info";
  return undefined;
}

function PartSpecPreview({ wo }: { wo: ShopWorkOrder }) {
  return (
    <div className="shop-drawing-panel">
      <div className="shop-drawing-spec">
        <strong style={{ fontSize: 13, color: "var(--ink-primary)" }}>
          {wo.partId} · Rev {wo.revision}
        </strong>
        <svg viewBox="0 0 260 120" className="shop-drawing-svg" role="img" aria-label={`Orthographic preview for ${wo.partId}`}>
          <rect x="28" y="24" width="150" height="66" rx="4" fill="#edf5f4" stroke="#095d56" strokeWidth="1.6" />
          <circle cx="52" cy="44" r="7" fill="#fff" stroke="#095d56" strokeWidth="1.4" />
          <circle cx="154" cy="44" r="7" fill="#fff" stroke="#095d56" strokeWidth="1.4" />
          <circle cx="103" cy="57" r="14" fill="#fff" stroke="#095d56" strokeWidth="1.6" />
          <line x1="28" y1="103" x2="178" y2="103" stroke="#596779" strokeWidth="1" />
          <text x="103" y="114" textAnchor="middle" fontSize="10" fill="#3c4d5e">{wo.envelopeMm || "Print on traveler"}</text>
          <line x1="194" y1="24" x2="194" y2="90" stroke="#596779" strokeWidth="1" />
          <text x="200" y="61" fontSize="10" fill="#3c4d5e">Rev {wo.revision}</text>
        </svg>
        {wo.materialSpec && <span style={{ fontSize: 12, color: "var(--ink-secondary)" }}>{wo.materialSpec}</span>}
      </div>

      <div style={{ display: "grid", gap: 6, alignContent: "start" }}>
        <strong style={{ fontSize: 13, color: "var(--ink-primary)" }}>Buy &amp; kit list</strong>
        {wo.components.length === 0 ? (
          <p style={{ margin: 0, fontSize: 13, color: "var(--ink-muted)" }}>No components listed on this work order.</p>
        ) : (
          <div className="table-wrap">
            <table className="data-table">
              <thead>
                <tr>
                  <th>Part</th>
                  <th style={{ textAlign: "right" }}>Req</th>
                  <th style={{ textAlign: "right" }}>Issued</th>
                  <th style={{ textAlign: "right" }}>Stock</th>
                </tr>
              </thead>
              <tbody>
                {wo.components.map(comp => {
                  const req = parseDecimal(comp.qty_required);
                  const issued = parseDecimal(comp.qty_issued ?? "0");
                  const remaining = Math.max(0, req - issued);
                  const short = comp.available !== undefined && remaining > comp.available;
                  return (
                    <tr key={comp.part_id}>
                      <td>
                        <strong>{comp.part_id}</strong>
                        {comp.description && <div style={{ fontSize: 12, color: "var(--ink-muted)" }}>{comp.description}</div>}
                      </td>
                      <td style={{ textAlign: "right", fontVariantNumeric: "tabular-nums" }}>{comp.qty_required}</td>
                      <td style={{ textAlign: "right", fontVariantNumeric: "tabular-nums" }}>{comp.qty_issued ?? "0"}</td>
                      <td style={{ textAlign: "right", fontVariantNumeric: "tabular-nums", color: short ? "var(--err-ink)" : "var(--ink-secondary)" }}>
                        {comp.available !== undefined ? (short ? `${comp.available} (short ${remaining - comp.available})` : comp.available) : "—"}
                      </td>
                    </tr>
                  );
                })}
              </tbody>
            </table>
          </div>
        )}
      </div>
    </div>
  );
}

export function BenchQueueView({
  workOrders,
  focusedWoId,
  costingByWo,
  canClock,
  canRelease,
  busyKey,
  onFocusWo,
  onClockPhase,
  onResume,
  onOpenPause,
  onOpenYield,
  onTransfer,
  onOpenScrap,
  onOpenDrawer,
  onOpenRelease,
}: BenchQueueViewProps) {
  const [expandedDocs, setExpandedDocs] = useState<Record<string, boolean>>({});
  const activeOrders = workOrders.filter(wo => wo.statusLabel !== "Cancelled");

  if (activeOrders.length === 0) {
    return (
      <div className="shop-section-box" style={{ textAlign: "center", padding: "32px 20px" }}>
        <h3>No jobs queued on today’s bench</h3>
        <p style={{ margin: 0, fontSize: 13, color: "var(--ink-secondary)" }}>
          Release a planned work order or create a new job to start clocking operations.
        </p>
      </div>
    );
  }

  return (
    <div className="shop-bench-grid" data-testid="shop-bench-queue">
      {activeOrders.map((wo, index) => {
        const isFocused = focusedWoId ? focusedWoId === wo.workOrderId : index === 0;
        const costs = computeJobCosts(wo, costingByWo[wo.workOrderId]);
        const docsOpen = Boolean(expandedDocs[wo.workOrderId]);

        return (
          <article
            key={wo.workOrderId}
            className="shop-bench-card card"
            data-testid={`wo-card-${wo.workOrderId}`}
            onClick={() => onFocusWo(wo.workOrderId)}
          >
            <div className="shop-bench-card-head">
              <div style={{ display: "grid", gap: 4 }}>
                <div className="shop-bench-id">
                  <strong>{wo.description}</strong>
                  <span className="shop-status-pill">{wo.workOrderId}</span>
                  <span className="shop-status-pill">{wo.partId} · Rev {wo.revision}</span>
                  {wo.isRush && (
                    <span className="shop-status-pill rush-mark" data-tone="err" data-testid={`wo-rush-pill-${wo.workOrderId}`}>
                      <Flame size={12} /> Rush
                    </span>
                  )}
                  {wo.external && (
                    <span className="shop-status-pill" data-tone="info">
                      {wo.external.system} · {wo.external.externalOrderId}
                    </span>
                  )}
                </div>
                <div className="shop-bench-meta">
                  <span>Qty {wo.targetQty}</span>
                  {wo.customerName && <span>{wo.customerName}</span>}
                  {wo.salesOrderId && <span>{wo.salesOrderId}</span>}
                  {wo.dueDate && <span>Due {formatShortDate(wo.dueDate, true)}</span>}
                  <span>Plant {wo.plantId}</span>
                </div>
              </div>

              <div style={{ display: "flex", flexWrap: "wrap", gap: 6 }}>
                {wo.statusLabel === "Planned" && canRelease && (
                  <button
                    type="button"
                    className="btn btn-primary"
                    data-testid={`wo-release-btn-${wo.workOrderId}`}
                    onClick={e => { e.stopPropagation(); onOpenRelease(wo); }}
                  >
                    Release Job
                  </button>
                )}
                <button
                  type="button"
                  className="btn"
                  aria-expanded={docsOpen}
                  onClick={e => {
                    e.stopPropagation();
                    setExpandedDocs(prev => ({ ...prev, [wo.workOrderId]: !prev[wo.workOrderId] }));
                  }}
                >
                  {docsOpen ? <ChevronUp size={14} /> : <ChevronDown size={14} />} Drawing &amp; buy list
                </button>
                <button
                  type="button"
                  className="btn"
                  onClick={e => { e.stopPropagation(); onOpenDrawer(wo); }}
                >
                  <Wrench size={14} /> Ops &amp; kit
                </button>
                <button
                  type="button"
                  className="btn btn-ghost"
                  aria-label={`Print traveler for ${wo.workOrderId}`}
                  onClick={e => { e.stopPropagation(); printWorkOrderTraveler(wo); }}
                >
                  <Printer size={14} />
                </button>
              </div>
            </div>

            <div className="shop-op-list" aria-label={`Operations for ${wo.workOrderId}`}>
              {wo.operations.map(op => {
                const isBusy = busyKey === op.key;
                const canTransferNow = Boolean(
                  canClock && op.nextSeq && op.unreleasedGood > 0 && op.allowsDownstream && !op.blocked,
                );
                const transferReady = !op.minSendAhead || op.unreleasedGood >= op.minSendAhead
                  || op.confirmedGood >= wo.targetQty;

                return (
                  <div
                    key={op.key}
                    className="shop-op-row"
                    data-status={op.status}
                    data-testid={`shop-op-row-${wo.workOrderId}-${op.seq}`}
                  >
                    <div className="shop-op-info">
                      <div className="shop-op-title">
                        <span>OP{op.seq} · {op.description}</span>
                        <span className="shop-status-pill" data-tone={opTone(op.status)}>
                          {op.status === "BlockedByNcr" ? (
                            <><ShieldAlert size={12} /> Blocked ({op.blockingNcrId ?? "NCR"})</>
                          ) : op.status}
                        </span>
                        <span style={{ fontSize: 12, fontWeight: 400, color: "var(--ink-muted)" }}>
                          {op.workCenterId}{op.operatorId ? ` · ${op.operatorId}` : ""}
                        </span>
                      </div>
                      <div className="shop-op-progress">
                        {op.confirmedGood}/{wo.targetQty} good
                        {op.confirmedScrap > 0 ? ` · ${op.confirmedScrap} scrap` : ""}
                        {op.nextSeq ? ` · ${op.releasedToNext} released to OP${op.nextSeq}` : ""}
                        {op.inputAvailable > 0 && op.seq > (wo.operations[0]?.seq ?? 10)
                          ? ` · ${op.inputAvailable} arrived`
                          : ""}
                        {op.minSendAhead ? ` · Send-ahead ${op.minSendAhead}` : ""}
                        {op.lastPauseReason && op.status === "Paused" ? ` · ${op.lastPauseReason}` : ""}
                      </div>
                    </div>

                    <div className="shop-op-actions">
                      {canClock && !op.blocked && (
                        <>
                          <div
                            className="shop-phase-group"
                            role="group"
                            aria-label={wo.operations.length === 1 ? `Clock phase for ${wo.workOrderId}` : `Clock phase for ${wo.workOrderId} OP${op.seq}`}
                          >
                            <button
                              type="button"
                              className={op.status === "Running" && op.phase === "setup" ? "is-active" : undefined}
                              onClick={e => { e.stopPropagation(); onClockPhase(wo, op, "start_setup"); }}
                            >
                              Setup
                            </button>
                            <button
                              type="button"
                              className={op.status === "Running" && op.phase === "run" ? "is-active" : undefined}
                              onClick={e => { e.stopPropagation(); onClockPhase(wo, op, "start_run"); }}
                            >
                              Run
                            </button>
                            <button
                              type="button"
                              title="Unattended Spindle"
                              aria-label="Unattended Spindle"
                              className={op.status === "Running" && op.phase === "unattended_spindle" ? "is-active" : undefined}
                              onClick={e => { e.stopPropagation(); onClockPhase(wo, op, "start_unattended_spindle"); }}
                            >
                              <Moon size={12} />
                            </button>
                          </div>

                          {op.status === "Paused" ? (
                            <button
                              type="button"
                              className="btn"
                              onClick={e => { e.stopPropagation(); onResume(wo, op); }}
                            >
                              <Play size={13} /> Clock In
                            </button>
                          ) : op.status === "Running" && (
                            <button
                              type="button"
                              className="btn"
                              onClick={e => { e.stopPropagation(); onOpenPause(wo, op); }}
                            >
                              <Pause size={13} /> Clock Out / Pause
                            </button>
                          )}

                          <button
                            type="button"
                            className="btn"
                            onClick={e => { e.stopPropagation(); onOpenYield(wo, op); }}
                          >
                            <CheckCircle2 size={13} /> Complete Op
                          </button>

                          {canTransferNow && op.nextSeq && (
                            transferReady ? (
                              <button
                                type="button"
                                className="btn btn-primary"
                                disabled={isBusy}
                                title={`Release ${op.unreleasedGood} good pcs to OP${op.nextSeq}`}
                                onClick={e => { e.stopPropagation(); onTransfer(wo, op, op.unreleasedGood); }}
                              >
                                Release {op.unreleasedGood} <ArrowRight size={13} /> OP{op.nextSeq}
                              </button>
                            ) : (
                              <span
                                className="shop-status-pill"
                                title={`Log ${Math.max(1, (op.minSendAhead ?? 1) - op.unreleasedGood)} more good pcs to release send-ahead batch of ${op.minSendAhead} to OP${op.nextSeq}`}
                              >
                                {op.unreleasedGood}/{op.minSendAhead} toward OP{op.nextSeq}
                              </span>
                            )
                          )}

                          <button
                            type="button"
                            className="btn btn-ghost"
                            onClick={e => { e.stopPropagation(); onOpenScrap(wo, op); }}
                          >
                            <RotateCcw size={13} /> Scrap + Remake
                          </button>
                        </>
                      )}
                    </div>
                  </div>
                );
              })}
            </div>

            {docsOpen && <PartSpecPreview wo={wo} />}

            <div className="shop-bench-footer" data-testid={isFocused ? "mes-job-costing-card" : undefined}>
              <div style={{ display: "flex", flexWrap: "wrap", gap: "6px 14px", alignItems: "center" }}>
                <strong>Job costing</strong>
                {costs.started ? (
                  <>
                    <strong>{formatMoney(costs.total)}</strong>
                    <span style={{ color: "var(--ink-secondary)" }}>
                      Mat {formatMoney(costs.material)} · Lab {formatMoney(costs.labor)}
                      {costs.overhead > 0 ? ` · OH ${formatMoney(costs.overhead)}` : ""}
                    </span>
                    {costs.quoted > 0 && costs.marginPct !== null && (
                      <span className="shop-status-pill" data-tone={costs.marginPct >= 25 ? "ok" : "warn"}>
                        Quoted {formatMoney(costs.quoted)} · Margin {costs.marginPct.toFixed(1)}%
                      </span>
                    )}
                  </>
                ) : (
                  <span style={{ color: "var(--ink-muted)" }}>
                    {costs.quoted > 0 ? `Quoted ${formatMoney(costs.quoted)} · ` : ""}
                    Gross margin: — (Not started) · View job cost
                  </span>
                )}
              </div>
              {wo.heldByEco && (
                <span className="shop-status-pill" data-tone="warn" data-testid={`wo-eco-link-${wo.workOrderId}`}>
                  ECO Hold · {wo.heldByEco}
                </span>
              )}
            </div>
          </article>
        );
      })}
    </div>
  );
}
