import { useEffect, useState } from "react";
import { DrawerModal } from "../../../components/DrawerModal";
import type { MesReasonCatalog, ReasonCatalogEntry } from "../../../api/mesClient";
import { parseDecimal } from "../../../lib/format";
import type { ShopOperationRow, ShopWorkOrder } from "./shopTypes";

export interface PauseModalProps {
  target: { wo: ShopWorkOrder; op: ShopOperationRow } | null;
  catalog: MesReasonCatalog;
  busy: boolean;
  onClose: () => void;
  onSubmit: (payload: {
    wo: ShopWorkOrder;
    op: ShopOperationRow;
    reason: string;
    category: string;
    reasonCode: string;
    reportBreakdown: boolean;
  }) => Promise<void> | void;
}

export function PauseModal({ target, catalog, busy, onClose, onSubmit }: PauseModalProps) {
  const allReasons: ReasonCatalogEntry[] = [...catalog.planned_downtime, ...catalog.unplanned_downtime];
  const [selected, setSelected] = useState<ReasonCatalogEntry>(allReasons[0]);
  const [note, setNote] = useState("");
  const [reportBreakdown, setReportBreakdown] = useState(false);

  useEffect(() => {
    if (!target) return;
    const first = catalog.planned_downtime[0] ?? catalog.unplanned_downtime[0];
    if (first) setSelected(first);
    setNote("");
    setReportBreakdown(false);
  }, [target, catalog]);

  if (!target) return null;

  return (
    <DrawerModal
      open
      onClose={onClose}
      variant="modal"
      title={`Pause ${target.wo.workOrderId} · OP${target.op.seq}`}
      subtitle="Pick up tomorrow or log a stop reason"
      ariaLabel="Pause operation"
      footer={
        <>
          <button type="button" className="btn" onClick={onClose}>Cancel</button>
          <button
            type="button"
            className="btn btn-primary"
            disabled={busy}
            data-testid="confirm-pause-op-btn"
            onClick={() => void onSubmit({
              wo: target.wo,
              op: target.op,
              reason: note.trim() ? `${selected.label}: ${note.trim()}` : selected.label,
              category: selected.category,
              reasonCode: selected.code,
              reportBreakdown,
            })}
          >
            {busy ? "Pausing…" : "Confirm Pause"}
          </button>
        </>
      }
    >
      <div style={{ display: "grid", gap: 14 }}>
        <div>
          <div style={{ fontSize: 12, fontWeight: 600, color: "var(--ink-muted)", marginBottom: 6 }}>
            Planned stops (excluded from OEE)
          </div>
          <div className="shop-reason-pills" role="group" aria-label="Planned stop reasons">
            {catalog.planned_downtime.map(entry => (
              <button
                key={entry.code}
                type="button"
                className={"shop-reason-pill" + (selected.code === entry.code ? " is-active" : "")}
                onClick={() => {
                  setSelected(entry);
                  setReportBreakdown(false);
                }}
              >
                {entry.label}
              </button>
            ))}
          </div>
        </div>

        <div>
          <div style={{ fontSize: 12, fontWeight: 600, color: "var(--ink-muted)", marginBottom: 6 }}>
            Unplanned downtime (Availability loss)
          </div>
          <div className="shop-reason-pills" role="group" aria-label="Unplanned downtime reasons">
            {catalog.unplanned_downtime.map(entry => (
              <button
                key={entry.code}
                type="button"
                className={"shop-reason-pill" + (selected.code === entry.code ? " is-active" : "")}
                onClick={() => {
                  setSelected(entry);
                  if (entry.category === "equipment_breakdown") setReportBreakdown(true);
                }}
              >
                {entry.label}
              </button>
            ))}
          </div>
        </div>

        <label style={{ display: "grid", gap: 4, fontSize: 13 }}>
          Optional handover note
          <input
            type="text"
            className="input"
            placeholder="e.g. Tool 4 needs insert swap at start of morning shift"
            value={note}
            onChange={e => setNote(e.target.value)}
          />
        </label>

        <label
          aria-hidden={selected.planned}
          style={{
            display: "inline-flex",
            alignItems: "center",
            gap: 8,
            fontSize: 13,
            cursor: selected.planned ? "default" : "pointer",
            visibility: selected.planned ? "hidden" : "visible",
          }}
        >
          <input
            type="checkbox"
            disabled={selected.planned}
            tabIndex={selected.planned ? -1 : 0}
            checked={!selected.planned && reportBreakdown}
            onChange={e => setReportBreakdown(e.target.checked)}
          />
          Report machine breakdown on {target.op.workCenterId}
        </label>
      </div>
    </DrawerModal>
  );
}

export interface LogYieldModalProps {
  target: { wo: ShopWorkOrder; op: ShopOperationRow } | null;
  catalog: MesReasonCatalog;
  busy: boolean;
  onClose: () => void;
  onSubmit: (payload: {
    wo: ShopWorkOrder;
    op: ShopOperationRow;
    goodQty: string;
    scrapQty: string;
    scrapCategory?: string;
    scrapReasonCode?: string;
    scrapReason?: string;
    releaseToNext: boolean;
  }) => Promise<void> | void;
}

export function LogYieldModal({ target, catalog, busy, onClose, onSubmit }: LogYieldModalProps) {
  const [goodQty, setGoodQty] = useState("1");
  const [scrapQty, setScrapQty] = useState("0");
  const [scrapEntry, setScrapEntry] = useState<ReasonCatalogEntry>(catalog.scrap_reasons[0]);
  const [scrapNote, setScrapNote] = useState("");
  const [releaseToNext, setReleaseToNext] = useState(false);

  useEffect(() => {
    if (!target) return;
    const remaining = Math.max(1, target.wo.targetQty - target.op.confirmedGood);
    const defaultGood = target.op.minSendAhead ? Math.min(remaining, target.op.minSendAhead) : remaining;
    setGoodQty(String(defaultGood));
    setScrapQty("0");
    if (catalog.scrap_reasons[0]) setScrapEntry(catalog.scrap_reasons[0]);
    setScrapNote("");
    setReleaseToNext(Boolean(target.op.nextSeq && target.op.allowsDownstream));
  }, [target, catalog]);

  if (!target) return null;
  const hasScrap = parseDecimal(scrapQty) > 0;
  const canTransfer = Boolean(target.op.nextSeq && target.op.allowsDownstream && !target.op.blocked);

  return (
    <DrawerModal
      open
      onClose={onClose}
      variant="modal"
      title={`Log Yield · ${target.wo.workOrderId} OP${target.op.seq}`}
      subtitle={`${target.op.description} on ${target.op.workCenterId}`}
      ariaLabel="Log operation yield"
      footer={
        <>
          <button type="button" className="btn" onClick={onClose}>Cancel</button>
          <button
            type="button"
            className="btn btn-primary"
            disabled={busy}
            data-testid="confirm-complete-op-btn"
            onClick={() => void onSubmit({
              wo: target.wo,
              op: target.op,
              goodQty: goodQty.trim() || "0",
              scrapQty: scrapQty.trim() || "0",
              ...(hasScrap && {
                scrapCategory: scrapEntry.category,
                scrapReasonCode: scrapEntry.code,
                scrapReason: scrapNote.trim() ? `${scrapEntry.label}: ${scrapNote.trim()}` : scrapEntry.label,
              }),
              releaseToNext: canTransfer && releaseToNext,
            })}
          >
            {busy ? "Recording…" : "Confirm Completion"}
          </button>
        </>
      }
    >
      <div style={{ display: "grid", gap: 14 }}>
        <div className="shop-form-grid">
          <label>
            Good pieces
            <input type="number" min={0} step="any" className="input" value={goodQty} onChange={e => setGoodQty(e.target.value)} />
          </label>
          <label>
            Scrap pieces
            <input type="number" min={0} step="any" className="input" value={scrapQty} onChange={e => setScrapQty(e.target.value)} />
          </label>
        </div>

        {hasScrap && (
          <div style={{ display: "grid", gap: 8 }}>
            <div style={{ fontSize: 12, fontWeight: 600, color: "var(--ink-muted)" }}>Scrap reason</div>
            <div className="shop-reason-pills" role="group" aria-label="Scrap reason categories">
              {catalog.scrap_reasons.map(entry => (
                <button
                  key={entry.code}
                  type="button"
                  className={"shop-reason-pill" + (scrapEntry.code === entry.code ? " is-active" : "")}
                  onClick={() => setScrapEntry(entry)}
                >
                  {entry.label}
                </button>
              ))}
            </div>
            <input
              type="text"
              className="input"
              placeholder="Optional scrap note"
              value={scrapNote}
              onChange={e => setScrapNote(e.target.value)}
            />
          </div>
        )}

        {canTransfer && target.op.nextSeq && (
          <label style={{ display: "inline-flex", alignItems: "center", gap: 8, fontSize: 13, cursor: "pointer" }}>
            <input type="checkbox" checked={releaseToNext} onChange={e => setReleaseToNext(e.target.checked)} />
            Release good pieces immediately to OP{target.op.nextSeq}
            {target.op.minSendAhead ? ` (send-ahead min ${target.op.minSendAhead})` : ""}
          </label>
        )}
      </div>
    </DrawerModal>
  );
}

export interface ScrapRemakeModalProps {
  target: { wo: ShopWorkOrder; op: ShopOperationRow } | null;
  catalog: MesReasonCatalog;
  busy: boolean;
  onClose: () => void;
  onSubmit: (payload: { wo: ShopWorkOrder; op: ShopOperationRow; scrapQty: string; reason: string }) => Promise<void> | void;
}

export function ScrapRemakeModal({ target, catalog, busy, onClose, onSubmit }: ScrapRemakeModalProps) {
  const [qty, setQty] = useState("1");
  const [selected, setSelected] = useState<ReasonCatalogEntry>(catalog.scrap_reasons[0]);
  const [note, setNote] = useState("");

  useEffect(() => {
    if (!target) return;
    setQty("1");
    if (catalog.scrap_reasons[0]) setSelected(catalog.scrap_reasons[0]);
    setNote("");
  }, [target, catalog]);

  if (!target) return null;

  return (
    <DrawerModal
      open
      onClose={onClose}
      variant="modal"
      title={`Scrap & Remake · ${target.wo.workOrderId} OP${target.op.seq}`}
      subtitle="Logs scrap against the operation and queues replacement material"
      ariaLabel="Scrap and remake"
      footer={
        <>
          <button type="button" className="btn" onClick={onClose}>Cancel</button>
          <button
            type="button"
            className="btn btn-primary"
            disabled={busy || parseDecimal(qty) <= 0}
            data-testid="confirm-scrap-remake-btn"
            onClick={() => void onSubmit({
              wo: target.wo,
              op: target.op,
              scrapQty: qty.trim() || "1",
              reason: note.trim() ? `${selected.label}: ${note.trim()}` : selected.label,
            })}
          >
            {busy ? "Recording…" : "Log Scrap + Remake"}
          </button>
        </>
      }
    >
      <div style={{ display: "grid", gap: 12 }}>
        <label style={{ display: "grid", gap: 4, fontSize: 13 }}>
          Scrap quantity
          <input type="number" min={1} step="any" className="input" value={qty} onChange={e => setQty(e.target.value)} />
        </label>
        <div className="shop-reason-pills" role="group" aria-label="Scrap categories">
          {catalog.scrap_reasons.map(entry => (
            <button
              key={entry.code}
              type="button"
              className={"shop-reason-pill" + (selected.code === entry.code ? " is-active" : "")}
              onClick={() => setSelected(entry)}
            >
              {entry.label}
            </button>
          ))}
        </div>
        <input
          type="text"
          className="input"
          placeholder="Optional detail"
          value={note}
          onChange={e => setNote(e.target.value)}
        />
      </div>
    </DrawerModal>
  );
}
