import { useEffect, useState } from "react";
import { ArrowRight, PackageCheck, Plus, Save, ShieldAlert, Trash2, Truck } from "lucide-react";
import { DrawerModal } from "../../../components/DrawerModal";
import { formatMoney, parseDecimal } from "../../../lib/format";
import { computeJobCosts, type ShopOperationRow, type ShopRoutingOpDraft, type ShopWorkOrder } from "./shopTypes";

export interface OperationRowDrawerProps {
  wo: ShopWorkOrder | null;
  costing?: Record<string, unknown>;
  canClock: boolean;
  canRelease: boolean;
  canEditRouting: boolean;
  busy: boolean;
  onClose: () => void;
  onTransfer: (wo: ShopWorkOrder, op: ShopOperationRow, qty: number) => Promise<void> | void;
  onSaveRouting: (wo: ShopWorkOrder, ops: ShopRoutingOpDraft[]) => Promise<void> | void;
  onKit: (wo: ShopWorkOrder) => Promise<void> | void;
  onOutsideSend: (wo: ShopWorkOrder, vendorId: string, qty: string) => Promise<void> | void;
  onOutsideReceive: (wo: ShopWorkOrder, qty: string) => Promise<void> | void;
  onRemnantReturn: (wo: ShopWorkOrder, partId: string, lengthIn: string) => Promise<void> | void;
}

function toDrafts(wo: ShopWorkOrder): ShopRoutingOpDraft[] {
  return wo.operations.map(op => ({
    seq: op.seq,
    description: op.description,
    workCenterId: op.workCenterId,
    setupMinutes: String(op.setupMinutes || 15),
    runMinutesPerUnit: String(op.runMinutesPerUnit || 10),
    minSendAhead: op.minSendAhead ? String(op.minSendAhead) : "",
  }));
}

export function OperationRowDrawer({
  wo,
  costing,
  canClock,
  canRelease,
  canEditRouting,
  busy,
  onClose,
  onTransfer,
  onSaveRouting,
  onKit,
  onOutsideSend,
  onOutsideReceive,
  onRemnantReturn,
}: OperationRowDrawerProps) {
  const [transferQty, setTransferQty] = useState<Record<number, string>>({});
  const [editingRouting, setEditingRouting] = useState(false);
  const [routingDrafts, setRoutingDrafts] = useState<ShopRoutingOpDraft[]>([]);
  const [ospVendor, setOspVendor] = useState("V-COAT-01");
  const [ospQty, setOspQty] = useState("1");
  const [remnantPart, setRemnantPart] = useState("");
  const [remnantLen, setRemnantLen] = useState("18");

  useEffect(() => {
    setEditingRouting(false);
    setRoutingDrafts(wo ? toDrafts(wo) : []);
  }, [wo?.workOrderId]);

  if (!wo) return null;
  const costs = computeJobCosts(wo, costing);
  const isTerminal = wo.statusLabel === "Completed" || wo.statusLabel === "Cancelled";
  const allowRoutingEdit = canEditRouting && !isTerminal;

  function beginAddOperation() {
    if (!wo) return;
    const base = editingRouting ? routingDrafts : toDrafts(wo);
    const nextSeq = base.length > 0 ? Math.max(...base.map(o => o.seq)) + 10 : 10;
    const updatedBase = base.map((op, idx) =>
      idx === base.length - 1 && !op.minSendAhead
        ? { ...op, minSendAhead: String(Math.max(1, Math.min(3, Math.floor(wo.targetQty / 2) || 1))) }
        : op,
    );
    setRoutingDrafts([
      ...updatedBase,
      {
        seq: nextSeq,
        description: nextSeq === 20 ? "Deburr & Inspect" : `Operation ${nextSeq}`,
        workCenterId: nextSeq === 20 ? "WC-BENCH" : `WC-OP${nextSeq}`,
        setupMinutes: "10",
        runMinutesPerUnit: "5",
        minSendAhead: "",
      },
    ]);
    setEditingRouting(true);
  }

  function updateDraft(index: number, patch: Partial<ShopRoutingOpDraft>) {
    setRoutingDrafts(prev => prev.map((op, idx) => (idx === index ? { ...op, ...patch } : op)));
  }

  function removeDraft(index: number) {
    if (routingDrafts.length <= 1) return;
    setRoutingDrafts(prev => prev.filter((_, idx) => idx !== index));
  }

  return (
    <DrawerModal
      open
      onClose={onClose}
      variant="drawer"
      width="lg"
      title={`${wo.workOrderId} · ${wo.partId} Rev ${wo.revision}`}
      subtitle={`${wo.partName} · Qty ${wo.targetQty} · ${wo.statusLabel}`}
      ariaLabel={`Operations for ${wo.workOrderId}`}
    >
      <div style={{ display: "grid", gap: 18 }}>
        <section style={{ display: "grid", gap: 10 }}>
          <div style={{ display: "flex", flexWrap: "wrap", alignItems: "center", justifyContent: "space-between", gap: 8 }}>
            <h3 style={{ margin: 0, fontSize: 14 }}>Routing operations &amp; partial transfer</h3>
            {allowRoutingEdit && (
              <div style={{ display: "flex", gap: 6 }}>
                {!editingRouting && (
                  <button
                    type="button"
                    className="btn btn-ghost"
                    onClick={() => {
                      setRoutingDrafts(toDrafts(wo));
                      setEditingRouting(true);
                    }}
                  >
                    Edit routing
                  </button>
                )}
                <button
                  type="button"
                  className="btn"
                  data-testid="drawer-add-op-btn"
                  disabled={busy}
                  onClick={beginAddOperation}
                >
                  <Plus size={14} /> Add operation
                </button>
              </div>
            )}
          </div>

          {editingRouting ? (
            <div style={{ display: "grid", gap: 10 }}>
              <div className="table-wrap">
                <table className="data-table">
                  <thead>
                    <tr>
                      <th>Op</th>
                      <th>Description</th>
                      <th>Work Center</th>
                      <th>Setup (m)</th>
                      <th>Run (m/ea)</th>
                      <th>Send-ahead</th>
                      <th aria-label="Remove" />
                    </tr>
                  </thead>
                  <tbody>
                    {routingDrafts.map((op, idx) => {
                      const isLast = idx === routingDrafts.length - 1;
                      return (
                        <tr key={`${op.seq}-${idx}`}>
                          <td><strong>OP{op.seq}</strong></td>
                          <td>
                            <input
                              type="text"
                              className="input"
                              aria-label={`Routing OP${op.seq} description`}
                              value={op.description}
                              onChange={e => updateDraft(idx, { description: e.target.value })}
                            />
                          </td>
                          <td>
                            <input
                              type="text"
                              className="input"
                              aria-label={`Routing OP${op.seq} work center`}
                              style={{ width: 108 }}
                              value={op.workCenterId}
                              onChange={e => updateDraft(idx, { workCenterId: e.target.value })}
                            />
                          </td>
                          <td>
                            <input
                              type="number"
                              min={0}
                              step="any"
                              className="input"
                              aria-label={`Routing OP${op.seq} setup minutes`}
                              style={{ width: 64 }}
                              value={op.setupMinutes}
                              onChange={e => updateDraft(idx, { setupMinutes: e.target.value })}
                            />
                          </td>
                          <td>
                            <input
                              type="number"
                              min={0}
                              step="any"
                              className="input"
                              aria-label={`Routing OP${op.seq} run minutes`}
                              style={{ width: 64 }}
                              value={op.runMinutesPerUnit}
                              onChange={e => updateDraft(idx, { runMinutesPerUnit: e.target.value })}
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
                                className="input"
                                aria-label={`Routing OP${op.seq} send-ahead batch`}
                                placeholder="Full"
                                style={{ width: 68 }}
                                value={op.minSendAhead}
                                onChange={e => updateDraft(idx, { minSendAhead: e.target.value })}
                              />
                            )}
                          </td>
                          <td>
                            <button
                              type="button"
                              className="btn btn-ghost"
                              disabled={routingDrafts.length <= 1}
                              aria-label={`Remove OP${op.seq}`}
                              onClick={() => removeDraft(idx)}
                            >
                              <Trash2 size={13} />
                            </button>
                          </td>
                        </tr>
                      );
                    })}
                  </tbody>
                </table>
              </div>
              <div style={{ display: "flex", justifyContent: "flex-end", gap: 8 }}>
                <button type="button" className="btn" onClick={() => setEditingRouting(false)}>Cancel</button>
                <button
                  type="button"
                  className="btn btn-primary"
                  data-testid="save-routing-btn"
                  disabled={busy || routingDrafts.length === 0}
                  onClick={() => {
                    void Promise.resolve(onSaveRouting(wo, routingDrafts)).then(() => setEditingRouting(false));
                  }}
                >
                  <Save size={14} /> {busy ? "Saving…" : "Save routing"}
                </button>
              </div>
            </div>
          ) : (
            <div className="table-wrap">
              <table className="data-table">
                <thead>
                  <tr>
                    <th>Op</th>
                    <th>Work Center</th>
                    <th style={{ textAlign: "right" }}>Input</th>
                    <th style={{ textAlign: "right" }}>Good</th>
                    <th style={{ textAlign: "right" }}>Released</th>
                    <th>Release to Next Op</th>
                  </tr>
                </thead>
                <tbody>
                  {wo.operations.map(op => {
                    const defaultQty = String(op.unreleasedGood || 0);
                    const entered = transferQty[op.seq] ?? defaultQty;
                    const qtyNum = parseDecimal(entered);
                    const blocked = op.blocked || !op.allowsDownstream;
                    const canSend = Boolean(
                      canClock && op.nextSeq && !blocked && qtyNum > 0 && qtyNum <= op.unreleasedGood,
                    );

                    return (
                      <tr key={op.key}>
                        <td>
                          <strong>OP{op.seq}</strong> {op.description}
                          {op.minSendAhead && (
                            <div style={{ fontSize: 11, color: "var(--ink-muted)" }}>Min send-ahead {op.minSendAhead}</div>
                          )}
                        </td>
                        <td>{op.workCenterId}</td>
                        <td style={{ textAlign: "right", fontVariantNumeric: "tabular-nums" }}>{op.inputAvailable}</td>
                        <td style={{ textAlign: "right", fontVariantNumeric: "tabular-nums" }}>{op.confirmedGood}</td>
                        <td style={{ textAlign: "right", fontVariantNumeric: "tabular-nums" }}>
                          {op.nextSeq ? op.releasedToNext : "Final"}
                        </td>
                        <td>
                          {blocked ? (
                            <span className="shop-status-pill" data-tone="err">
                              <ShieldAlert size={12} /> {op.blockingNcrId ?? "QA hold"}
                            </span>
                          ) : op.nextSeq ? (
                            <div style={{ display: "inline-flex", gap: 6, alignItems: "center" }}>
                              <input
                                type="number"
                                min={0}
                                max={op.unreleasedGood}
                                step="any"
                                aria-label={`Release qty from OP${op.seq}`}
                                className="input"
                                style={{ width: 64, textAlign: "right" }}
                                value={entered}
                                onChange={e => setTransferQty(prev => ({ ...prev, [op.seq]: e.target.value }))}
                              />
                              <button
                                type="button"
                                className="btn"
                                disabled={busy || !canSend}
                                onClick={() => void onTransfer(wo, op, qtyNum)}
                              >
                                <ArrowRight size={13} /> OP{op.nextSeq}
                              </button>
                            </div>
                          ) : (
                            <span style={{ fontSize: 12, color: "var(--ink-muted)" }}>Final step</span>
                          )}
                        </td>
                      </tr>
                    );
                  })}
                </tbody>
              </table>
            </div>
          )}
        </section>

        <section style={{ display: "grid", gap: 10 }}>
          <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between" }}>
            <h3 style={{ margin: 0, fontSize: 14 }}>Components &amp; kitting</h3>
            {canClock && wo.components.length > 0 && (
              <button type="button" className="btn" disabled={busy} onClick={() => void onKit(wo)}>
                <PackageCheck size={14} /> Issue kit to WIP
              </button>
            )}
          </div>
          {wo.components.length === 0 ? (
            <p style={{ margin: 0, fontSize: 13, color: "var(--ink-muted)" }}>No BOM components attached.</p>
          ) : (
            <div className="table-wrap">
              <table className="data-table">
                <thead>
                  <tr>
                    <th>Part</th>
                    <th style={{ textAlign: "right" }}>Required</th>
                    <th style={{ textAlign: "right" }}>Issued</th>
                    <th style={{ textAlign: "right" }}>Available</th>
                  </tr>
                </thead>
                <tbody>
                  {wo.components.map(comp => (
                    <tr key={comp.part_id}>
                      <td><strong>{comp.part_id}</strong> {comp.description ?? ""}</td>
                      <td style={{ textAlign: "right", fontVariantNumeric: "tabular-nums" }}>{comp.qty_required}</td>
                      <td style={{ textAlign: "right", fontVariantNumeric: "tabular-nums" }}>{comp.qty_issued ?? "0"}</td>
                      <td style={{ textAlign: "right", fontVariantNumeric: "tabular-nums" }}>{comp.available ?? "—"}</td>
                    </tr>
                  ))}
                </tbody>
              </table>
            </div>
          )}
        </section>

        <section style={{ display: "grid", gap: 8 }}>
          <h3 style={{ margin: 0, fontSize: 14 }}>Quoted vs. actual job cost</h3>
          <div className="table-wrap">
            <table className="data-table">
              <tbody>
                <tr><td>Material</td><td style={{ textAlign: "right" }}>{formatMoney(costs.material)}</td></tr>
                <tr><td>Direct labor</td><td style={{ textAlign: "right" }}>{formatMoney(costs.labor)}</td></tr>
                <tr><td>Machine overhead</td><td style={{ textAlign: "right" }}>{formatMoney(costs.overhead)}</td></tr>
                <tr><td>Outside processing</td><td style={{ textAlign: "right" }}>{formatMoney(costs.outside)}</td></tr>
                <tr><td>Scrap</td><td style={{ textAlign: "right" }}>{formatMoney(costs.scrap)}</td></tr>
                <tr>
                  <td><strong>Total actual cost</strong></td>
                  <td style={{ textAlign: "right" }}><strong>{formatMoney(costs.total)}</strong></td>
                </tr>
                {costs.quoted > 0 && (
                  <tr>
                    <td><strong>Quoted revenue</strong></td>
                    <td style={{ textAlign: "right" }}>
                      <strong>{formatMoney(costs.quoted)}</strong>
                      {costs.marginPct !== null ? ` (${costs.marginPct.toFixed(1)}% margin)` : ""}
                    </td>
                  </tr>
                )}
              </tbody>
            </table>
          </div>
        </section>

        {(canClock || canRelease) && (
          <details>
            <summary style={{ cursor: "pointer", fontSize: 13, fontWeight: 600 }}>
              Outside processing &amp; bar remnant return
            </summary>
            <div style={{ display: "grid", gap: 12, marginTop: 10 }}>
              <div className="shop-form-grid">
                <label>
                  Subcontract vendor ID
                  <input type="text" className="input" value={ospVendor} onChange={e => setOspVendor(e.target.value)} />
                </label>
                <label>
                  Outside process qty
                  <input type="number" min={1} className="input" value={ospQty} onChange={e => setOspQty(e.target.value)} />
                </label>
              </div>
              <div style={{ display: "flex", gap: 8 }}>
                <button type="button" className="btn" disabled={busy} onClick={() => void onOutsideSend(wo, ospVendor, ospQty)}>
                  <Truck size={14} /> Send to vendor
                </button>
                <button type="button" className="btn" disabled={busy} onClick={() => void onOutsideReceive(wo, ospQty)}>
                  Receive from vendor
                </button>
              </div>
              <div className="shop-form-grid">
                <label>
                  Remnant bar stock part
                  <input
                    type="text"
                    className="input"
                    placeholder={wo.components[0]?.part_id ?? "BAR-6061"}
                    value={remnantPart}
                    onChange={e => setRemnantPart(e.target.value)}
                  />
                </label>
                <label>
                  Returned length (in)
                  <input type="number" min={1} className="input" value={remnantLen} onChange={e => setRemnantLen(e.target.value)} />
                </label>
              </div>
              <div>
                <button
                  type="button"
                  className="btn"
                  disabled={busy}
                  onClick={() => void onRemnantReturn(wo, remnantPart.trim() || wo.components[0]?.part_id || "BAR-6061", remnantLen)}
                >
                  Return bar remnant to rack
                </button>
              </div>
            </div>
          </details>
        )}
      </div>
    </DrawerModal>
  );
}
