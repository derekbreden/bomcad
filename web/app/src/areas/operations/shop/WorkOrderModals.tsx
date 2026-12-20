import { useEffect, useState } from "react";
import { DrawerModal } from "../../../components/DrawerModal";
import { parseDecimal, todayIsoDate } from "../../../lib/format";
import type { ShopWorkOrder } from "./shopTypes";

export interface ReceiveFinishedModalProps {
  wo: ShopWorkOrder | null;
  busy: boolean;
  onClose: () => void;
  onSubmit: (wo: ShopWorkOrder, goodQty: string, serials: string[]) => Promise<void> | void;
}

export function ReceiveFinishedModal({ wo, busy, onClose, onSubmit }: ReceiveFinishedModalProps) {
  const [goodQty, setGoodQty] = useState("");
  const [serialText, setSerialText] = useState("");
  const [error, setError] = useState("");

  useEffect(() => {
    if (!wo) return;
    const rem = Math.max(1, wo.targetQty - wo.completedQty);
    setGoodQty(String(rem));
    setSerialText("");
    setError("");
  }, [wo]);

  if (!wo) return null;

  function submit() {
    if (!wo) return;
    setError("");
    const qtyNum = parseDecimal(goodQty);
    if (qtyNum <= 0) {
      setError("Enter a positive good quantity.");
      return;
    }
    const serials = serialText.split(/\r?\n/).map(s => s.trim()).filter(Boolean);
    if (serials.length > 0) {
      if (serials.length !== qtyNum) {
        setError(`${serials.length} serial numbers for ${qtyNum} good units. Enter one per unit.`);
        return;
      }
      const seen = new Set<string>();
      for (const sn of serials) {
        if (seen.has(sn)) {
          setError(`Serial number ${sn} is entered twice. Each unit needs its own.`);
          return;
        }
        seen.add(sn);
      }
    }
    void onSubmit(wo, String(qtyNum), serials);
  }

  return (
    <DrawerModal
      open
      onClose={onClose}
      variant="modal"
      title={`Receive Finished Goods · ${wo.workOrderId}`}
      subtitle={`${wo.partId} Rev ${wo.revision}`}
      ariaLabel="Receive finished goods"
    >
      <div data-testid="wo-complete-modal" style={{ display: "grid", gap: 12 }}>
        {error && <div className="banner banner-error" role="alert">{error}</div>}
        <label style={{ display: "grid", gap: 4, fontSize: 13 }}>
          Good Quantity Completed
          <input type="text" className="input" value={goodQty} onChange={e => setGoodQty(e.target.value)} />
        </label>
        <label style={{ display: "grid", gap: 4, fontSize: 13 }}>
          Serial numbers (optional)
          <textarea
            className="textarea"
            rows={4}
            placeholder="One serial number per line"
            value={serialText}
            onChange={e => setSerialText(e.target.value)}
          />
        </label>
        <div style={{ display: "flex", justifyContent: "flex-end", gap: 8, paddingTop: 8, borderTop: "1px solid var(--line-subtle)" }}>
          <button type="button" className="btn" onClick={onClose}>Cancel</button>
          <button type="button" className="btn btn-primary" disabled={busy} data-testid="confirm-complete-wo-btn" onClick={submit}>
            {busy ? "Receiving…" : "Receive Finished Goods"}
          </button>
        </div>
      </div>
    </DrawerModal>
  );
}

export interface NewWorkOrderModalProps {
  open: boolean;
  items: Array<{ id: string; data: Record<string, unknown> }>;
  plants: string[];
  busy: boolean;
  onClose: () => void;
  onSubmit: (payload: {
    item_id: string;
    revision: string;
    plant_id: string;
    qty_ordered: string;
    due_date: string;
    auto_release: boolean;
  }) => Promise<void> | void;
}

export function NewWorkOrderModal({ open, items, plants, busy, onClose, onSubmit }: NewWorkOrderModalProps) {
  const firstItem = items[0];
  const revOf = (itemId: string) => {
    const found = items.find(i => i.id === itemId)?.data;
    return String(found?.current_revision ?? found?.revision ?? "A");
  };
  const [partId, setPartId] = useState(firstItem?.id ?? "");
  const [revision, setRevision] = useState(firstItem ? revOf(firstItem.id) : "A");
  const [plantId, setPlantId] = useState(plants[0] ?? "US01-01");
  const [qty, setQty] = useState("10");
  const [dueDate, setDueDate] = useState(todayIsoDate());
  const [autoRelease, setAutoRelease] = useState(false);

  useEffect(() => {
    if (!open) return;
    const initial = items[0]?.id ?? "";
    setPartId(initial);
    setRevision(initial ? revOf(initial) : "A");
    setPlantId(plants[0] ?? "US01-01");
    setQty("10");
    setDueDate(todayIsoDate());
    setAutoRelease(false);
  }, [open, items, plants]);

  if (!open) return null;

  return (
    <DrawerModal
      open
      onClose={onClose}
      variant="modal"
      title="New Work Order"
      ariaLabel="New work order"
      footer={
        <>
          <button type="button" className="btn" onClick={onClose}>Cancel</button>
          <button
            type="button"
            className="btn btn-primary"
            disabled={busy || !partId.trim()}
            data-testid="submit-new-wo-btn"
            onClick={() => void onSubmit({
              item_id: partId.trim(),
              revision: revision.trim() || "A",
              plant_id: plantId.trim() || "US01-01",
              qty_ordered: qty.trim() || "1",
              due_date: dueDate,
              auto_release: autoRelease,
            })}
          >
            {busy ? "Creating…" : "Create Work Order"}
          </button>
        </>
      }
    >
      <div className="shop-form-grid">
        <label className="shop-form-span">
          Part
          <input
            type="text"
            className="input"
            list="shop-new-wo-parts"
            data-testid="new-wo-part-input"
            value={partId}
            onChange={e => {
              const next = e.target.value;
              setPartId(next);
              const match = items.find(i => i.id === next);
              if (match) setRevision(revOf(match.id));
            }}
          />
          <datalist id="shop-new-wo-parts">
            {items.map(item => (
              <option key={item.id} value={item.id}>{String(item.data.name ?? item.id)}</option>
            ))}
          </datalist>
        </label>
        <label>
          Revision
          <input type="text" className="input" data-testid="new-wo-revision-input" value={revision} onChange={e => setRevision(e.target.value)} />
        </label>
        <label>
          Quantity
          <input type="number" min={1} className="input" value={qty} onChange={e => setQty(e.target.value)} />
        </label>
        <label>
          Plant
          <input type="text" className="input" value={plantId} onChange={e => setPlantId(e.target.value)} />
        </label>
        <label>
          Due date
          <input type="date" className="input" value={dueDate} onChange={e => setDueDate(e.target.value)} />
        </label>
        <label className="shop-form-span" style={{ display: "inline-flex", alignItems: "center", gap: 8 }}>
          <input type="checkbox" data-testid="new-wo-auto-release-checkbox" checked={autoRelease} onChange={e => setAutoRelease(e.target.checked)} />
          Release to shop floor immediately
        </label>
      </div>
    </DrawerModal>
  );
}

export interface SplitAndRescheduleModalsProps {
  splitWo: ShopWorkOrder | null;
  rescheduleWos: ShopWorkOrder[];
  busy: boolean;
  onCloseSplit: () => void;
  onCloseReschedule: () => void;
  onSubmitSplit: (wo: ShopWorkOrder, splitQty: string, dueDate: string, isRush: boolean, reason: string) => Promise<void> | void;
  onSubmitReschedule: (wos: ShopWorkOrder[], dueDate: string, reason: string) => Promise<void> | void;
}

export function SplitAndRescheduleModals({
  splitWo,
  rescheduleWos,
  busy,
  onCloseSplit,
  onCloseReschedule,
  onSubmitSplit,
  onSubmitReschedule,
}: SplitAndRescheduleModalsProps) {
  const [splitQty, setSplitQty] = useState("1");
  const [splitDue, setSplitDue] = useState(todayIsoDate());
  const [splitRush, setSplitRush] = useState(false);
  const [splitReason, setSplitReason] = useState("");
  const [reschedDue, setReschedDue] = useState(todayIsoDate());
  const [reschedReason, setReschedReason] = useState("");

  useEffect(() => {
    if (!splitWo) return;
    setSplitQty(String(Math.max(1, Math.floor(splitWo.targetQty / 2))));
    setSplitDue(splitWo.dueDate || todayIsoDate());
    setSplitRush(false);
    setSplitReason("");
  }, [splitWo]);

  useEffect(() => {
    if (rescheduleWos.length === 0) return;
    setReschedDue(rescheduleWos[0].dueDate || todayIsoDate());
    setReschedReason("");
  }, [rescheduleWos]);

  return (
    <>
      {splitWo && (
        <DrawerModal
          open
          onClose={onCloseSplit}
          variant="modal"
          title={`Split ${splitWo.workOrderId}`}
          ariaLabel="Split work order"
          footer={
            <>
              <button type="button" className="btn" onClick={onCloseSplit}>Cancel</button>
              <button
                type="button"
                className="btn btn-primary"
                disabled={busy}
                data-testid="wo-split-confirm-btn"
                onClick={() => void onSubmitSplit(splitWo, splitQty, splitDue, splitRush, splitReason)}
              >
                Split Order
              </button>
            </>
          }
        >
          <div className="shop-form-grid">
            <label>
              Split quantity
              <input type="number" min={1} className="input" data-testid="wo-split-qty-input" value={splitQty} onChange={e => setSplitQty(e.target.value)} />
            </label>
            <label>
              New due date
              <input type="date" className="input" data-testid="wo-split-due-date" value={splitDue} onChange={e => setSplitDue(e.target.value)} />
            </label>
            <label className="shop-form-span">
              Reason
              <input type="text" className="input" data-testid="wo-split-reason-input" value={splitReason} onChange={e => setSplitReason(e.target.value)} />
            </label>
            <label className="shop-form-span" style={{ display: "inline-flex", alignItems: "center", gap: 8 }}>
              <input type="checkbox" data-testid="wo-split-rush-checkbox" checked={splitRush} onChange={e => setSplitRush(e.target.checked)} />
              Mark split child as Rush
            </label>
          </div>
        </DrawerModal>
      )}
      {rescheduleWos.length > 0 && (
        <DrawerModal
          open
          onClose={onCloseReschedule}
          variant="modal"
          title={rescheduleWos.length === 1 ? `Reschedule ${rescheduleWos[0].workOrderId}` : `Reschedule ${rescheduleWos.length} work orders`}
          ariaLabel="Reschedule work orders"
          footer={
            <>
              <button type="button" className="btn" onClick={onCloseReschedule}>Cancel</button>
              <button
                type="button"
                className="btn btn-primary"
                disabled={busy}
                data-testid="wo-bulk-reschedule-submit-btn"
                onClick={() => void onSubmitReschedule(rescheduleWos, reschedDue, reschedReason)}
              >
                Save Schedule
              </button>
            </>
          }
        >
          <div className="shop-form-grid">
            <label className="shop-form-span">
              New due date
              <input type="date" className="input" data-testid="wo-bulk-resched-due-input" value={reschedDue} onChange={e => setReschedDue(e.target.value)} />
            </label>
            <label className="shop-form-span">
              Reason
              <input type="text" className="input" value={reschedReason} onChange={e => setReschedReason(e.target.value)} />
            </label>
          </div>
        </DrawerModal>
      )}
    </>
  );
}

export function WorkOrderModals(props: {
  completeWo: ShopWorkOrder | null;
  newWoOpen: boolean;
  splitWo: ShopWorkOrder | null;
  rescheduleWos: ShopWorkOrder[];
  items: Array<{ id: string; data: Record<string, unknown> }>;
  plants: string[];
  busy: boolean;
  onCloseComplete: () => void;
  onSubmitComplete: ReceiveFinishedModalProps["onSubmit"];
  onCloseNew: () => void;
  onSubmitNew: NewWorkOrderModalProps["onSubmit"];
  onCloseSplit: () => void;
  onSubmitSplit: SplitAndRescheduleModalsProps["onSubmitSplit"];
  onCloseReschedule: () => void;
  onSubmitReschedule: SplitAndRescheduleModalsProps["onSubmitReschedule"];
}) {
  return (
    <>
      <ReceiveFinishedModal wo={props.completeWo} busy={props.busy} onClose={props.onCloseComplete} onSubmit={props.onSubmitComplete} />
      <NewWorkOrderModal open={props.newWoOpen} items={props.items} plants={props.plants} busy={props.busy} onClose={props.onCloseNew} onSubmit={props.onSubmitNew} />
      <SplitAndRescheduleModals
        splitWo={props.splitWo}
        rescheduleWos={props.rescheduleWos}
        busy={props.busy}
        onCloseSplit={props.onCloseSplit}
        onCloseReschedule={props.onCloseReschedule}
        onSubmitSplit={props.onSubmitSplit}
        onSubmitReschedule={props.onSubmitReschedule}
      />
    </>
  );
}
