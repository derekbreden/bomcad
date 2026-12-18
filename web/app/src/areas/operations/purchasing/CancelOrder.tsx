import React, { useState } from "react";
import { useQueryClient } from "@tanstack/react-query";
import { XCircle } from "lucide-react";
import { bomcadApi } from "../../../api/client";
import { DrawerModal } from "../../../components/DrawerModal";
import { useAppState } from "../../../state/AppStateContext";
import type { PurchaseOrderRecord } from "../../../types/domain";
import { changePreviewOrders } from "./purchaseOrders";
import { refreshSupply } from "./supplyRecords";

/** Cancels what is still open on a purchase order. */
export function CancelOrder({ order, onClose }: { order: PurchaseOrderRecord; onClose: () => void }) {
  const { activeTenant, activeCompany, isLiveServerConnected, pushToast, reportApiError } = useAppState();
  const client = useQueryClient();
  const [reason, setReason] = useState("Order no longer needed");
  const [submitting, setSubmitting] = useState(false);

  const submit = async (e: React.FormEvent) => {
    e.preventDefault();
    setSubmitting(true);
    try {
      if (isLiveServerConnected) {
        await bomcadApi.cancelPurchaseOrder(activeTenant, order.id, {
          company: activeCompany,
          reason: reason.trim() || "Cancelled by buyer",
        });
        await refreshSupply(client, activeTenant);
      } else {
        changePreviewOrders(client, activeTenant, (orders) =>
          orders.map((po) => (po.id === order.id ? { ...po, status: "cancelled" } : po)),
        );
      }
      pushToast({ tone: "info", title: `Cancelled Purchase Order ${order.id}` });
      onClose();
    } catch (err) {
      reportApiError(`Cancel ${order.id}`, err);
    } finally {
      setSubmitting(false);
    }
  };

  return (
    <DrawerModal
      open
      onClose={onClose}
      title={`Cancel Purchase Order ${order.id}`}
      subtitle="Cancels all remaining open quantities on this supplier order."
      variant="modal"
      width="sm"
      testId="cancel-po-modal"
      footer={
        <div style={{ display: "flex", gap: 8, justifyContent: "flex-end" }}>
          <button type="button" className="btn" onClick={onClose}>
            Keep Open
          </button>
          <button
            type="submit"
            form="cancel-po-form"
            className="btn btn-danger"
            disabled={submitting}
          >
            <XCircle size={13} />
            <span>{submitting ? "Cancelling…" : "Cancel Purchase Order"}</span>
          </button>
        </div>
      }
    >
      <form id="cancel-po-form" onSubmit={(e) => void submit(e)} style={{ display: "flex", flexDirection: "column", gap: 12 }}>
        <div className="field">
          <label htmlFor="cancel-po-reason">Cancellation Reason</label>
          <input
            id="cancel-po-reason"
            className="input"
            value={reason}
            onChange={(e) => setReason(e.target.value)}
          />
        </div>
      </form>
    </DrawerModal>
  );
}
