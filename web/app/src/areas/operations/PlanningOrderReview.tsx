import { useState } from "react";
import { RecordLink } from "../../components/RecordLink";
import { DrawerModal } from "../../components/DrawerModal";
import { formatShortDate } from "../../lib/format";
import { stockQty } from "./planningStock";

export interface OrderReview {
  action: string;
  part: string;
  plant: string;
  source?: string;
  qty: number;
  due: string;
  earliest?: string;
  purchaseOrder?: string;
  cancelTransfer?: boolean;
  start?: string;
  reason?: string;
  blocker?: string;
  demand?: string;
  submit: () => Promise<void>;
}

export function PlanningOrderReview({ order, onClose }: { order: OrderReview; onClose: () => void }) {
  const [busy, setBusy] = useState(false);
  const submit = async () => {
    if (busy || order.blocker) return;
    setBusy(true);
    try {
      await order.submit();
    } finally {
      onClose();
    }
  };
  const fields = [
    [order.purchaseOrder ? "Line quantity" : "Quantity", stockQty(order.qty)],
    ["Plant", order.source ? `${order.source} to ${order.plant}` : order.plant],
    ["Start", order.start && formatShortDate(order.start, true)],
    ["Due", formatShortDate(order.due, true)],
    ["Earliest arrival", order.earliest && order.earliest > order.due ? formatShortDate(order.earliest, true) : undefined],
  ];
  return (
    <DrawerModal
      open
      onClose={() => { if (!busy) onClose(); }}
      variant="modal"
      width="sm"
      title={`${order.action}?`}
      subtitle={order.part}
      footer={
        <>
          <button type="button" className="btn" onClick={onClose} disabled={busy}>
            {order.purchaseOrder ? "Keep order" : order.cancelTransfer ? "Keep transfer" : "Cancel"}
          </button>
          <button type="button" className={order.purchaseOrder || order.cancelTransfer ? "btn btn-danger" : "btn btn-primary"} onClick={() => void submit()} disabled={busy || !!order.blocker}>
            {busy ? "Submitting…" : order.action}
          </button>
        </>
      }
    >
      <dl style={{ display: "grid", gridTemplateColumns: "auto 1fr", gap: "8px 16px", margin: 0 }}>
        {fields.map(([label, value]) => value && (
          <div key={label} style={{ display: "contents" }}>
            <dt className="cell-muted">{label}</dt>
            <dd className="num" style={{ margin: 0, textAlign: "right", fontWeight: 600 }}>{value}</dd>
          </div>
        ))}
      </dl>
      {order.blocker && <div className="blocker-banner blocker-banner--warn" role="alert" style={{ marginTop: 16 }}>{order.blocker}</div>}
      {order.reason && <div style={{ marginTop: 16 }}>{order.reason}</div>}
      {order.purchaseOrder && (
        <RecordLink kind="purchase_order" id={order.purchaseOrder} onOpen={onClose}>Review purchase order</RecordLink>
      )}
      {order.demand && <div className="cell-muted" style={{ marginTop: 4 }}>{order.demand}</div>}
    </DrawerModal>
  );
}
