import React, { useState } from "react";
import { useQueryClient } from "@tanstack/react-query";
import { PackageCheck } from "lucide-react";
import { bomcadApi } from "../../../api/client";
import { DrawerModal } from "../../../components/DrawerModal";
import { countOf, parseDecimal, todayIsoDate } from "../../../lib/format";
import { useAppState } from "../../../state/AppStateContext";
import type { PoLineRecord, PurchaseOrderRecord } from "../../../types/domain";
import { formatQty } from "../shelfAvailability";
import { changePreviewOrders } from "./purchaseOrders";
import { refreshSupply } from "./supplyRecords";

function openQuantity(line: PoLineRecord) {
  return Math.max(0, parseDecimal(line.qty_ordered) - parseDecimal(line.qty_received ?? "0"));
}

function isExpenseLine(line: PoLineRecord) {
  const category = String(line.item_category ?? "stock").toLowerCase();
  return category === "non_stock" || category === "service";
}

/** Work orders whose received expense lines are charged straight to the job. */
function chargedWorkOrders(order: PurchaseOrderRecord, received: Set<number>) {
  return Array.from(
    new Set(
      (order.lines ?? [])
        .filter((line) => received.has(line.line_no) && isExpenseLine(line) && Boolean(line.work_order_id?.trim()))
        .map((line) => line.work_order_id!.trim()),
    ),
  );
}

export function ReceiveDelivery({ order, onClose }: { order: PurchaseOrderRecord; onClose: () => void }) {
  const { activeTenant, activeCompany, isLiveServerConnected, pushToast, reportApiError } = useAppState();
  const client = useQueryClient();
  const [quantities, setQuantities] = useState<Record<number, string>>(() =>
    Object.fromEntries((order.lines ?? []).map((line) => {
      const remaining = openQuantity(line);
      return [line.line_no, remaining > 0 ? String(remaining) : "0"];
    })),
  );
  const [location, setLocation] = useState("MAIN");
  const [note, setNote] = useState("");
  const [submitting, setSubmitting] = useState(false);

  const submit = async (e: React.FormEvent) => {
    e.preventDefault();
    const linesToReceive = (order.lines ?? [])
      .map((line) => ({
        po_line_no: line.line_no,
        quantity_received: quantities[line.line_no] ?? "0",
      }))
      .filter((l) => parseDecimal(l.quantity_received) > 0);

    if (linesToReceive.length === 0) {
      pushToast({ tone: "error", title: "Enter a positive quantity on at least one line to receive" });
      return;
    }

    const received = new Set(linesToReceive.map((l) => l.po_line_no));
    setSubmitting(true);
    try {
      if (isLiveServerConnected) {
        const res = await bomcadApi.receivePurchaseOrder(activeTenant, order.id, {
          company: activeCompany,
          posting_date: todayIsoDate(),
          storage_location: location.trim() || "MAIN",
          delivery_note: note.trim() || undefined,
          lines: linesToReceive,
        });
        await refreshSupply(client, activeTenant);
        const nonStockExpensed = Boolean(res.non_stock_expensed);
        const charged =
          res.work_order_wip_charged && typeof res.work_order_wip_charged === "object"
            ? Object.keys(res.work_order_wip_charged as Record<string, unknown>).filter((k) => k.trim().length > 0)
            : [];
        const wipWoIds = charged.length > 0 ? charged : chargedWorkOrders(order, received);
        const glEntries = Array.isArray(res.non_stock_gl_entries)
          ? (res.non_stock_gl_entries as Array<Record<string, unknown>>)
          : [];
        const glIds = glEntries
          .map((g) => String(g.journal_entry_id ?? g.id ?? "").trim())
          .filter(Boolean);
        pushToast({
          tone: "ok",
          title:
            wipWoIds.length > 0
              ? `Received & posted directly to Work Order ${wipWoIds.join(", ")} WIP (1310)`
              : nonStockExpensed
                ? `Received ${order.id} — Non-stock expensed directly`
                : `Received ${order.id} into shelf stock`,
          detail:
            wipWoIds.length > 0
              ? `Direct material/service cost charged to Work Order ${wipWoIds.join(", ")} WIP (1310)${glIds.length > 0 ? ` (${glIds.join(", ")})` : ""} with no shelf inventory added.`
              : nonStockExpensed
                ? `Expense posted directly to books${glIds.length > 0 ? ` (${glIds.join(", ")})` : ""} with no shelf inventory added.`
                : `${countOf(linesToReceive.length, "line")} added to available inventory.`,
        });
      } else {
        const wipWoIds = chargedWorkOrders(order, received);
        const hasNonStock = (order.lines ?? []).some(isExpenseLine);
        changePreviewOrders(client, activeTenant, (orders) =>
          orders.map((po) =>
            po.id === order.id
              ? { ...po, status: "received", lines: po.lines.map((l) => ({ ...l, qty_received: l.qty_ordered })) }
              : po,
          ),
        );
        pushToast({
          tone: "ok",
          title:
            wipWoIds.length > 0
              ? `Received & posted directly to Work Order ${wipWoIds.join(", ")} WIP (1310)`
              : hasNonStock
                ? `Received ${order.id} — Non-stock expensed directly`
                : `Received ${order.id} into shelf stock`,
        });
      }
      onClose();
    } catch (err) {
      reportApiError(`Receive ${order.id}`, err);
    } finally {
      setSubmitting(false);
    }
  };

  return (
    <DrawerModal
      open
      onClose={onClose}
      title={`Receive Delivery · ${order.id}`}
      subtitle="Stock lines are added to shelf inventory. Work-order non-stock/service lines post directly to WIP (1310); overhead lines expense directly."
      variant="modal"
      width="md"
      testId="receive-po-modal"
      footer={
        <div style={{ display: "flex", gap: 8, justifyContent: "flex-end" }}>
          <button type="button" className="btn" onClick={onClose}>
            Cancel
          </button>
          <button
            type="submit"
            form="receive-po-form"
            className="btn btn-primary"
            data-testid="confirm-receive-po-btn"
            disabled={submitting}
          >
            <PackageCheck size={13} />
            <span>{submitting ? "Receiving…" : "Confirm Receipt"}</span>
          </button>
        </div>
      }
    >
      <form id="receive-po-form" onSubmit={(e) => void submit(e)} style={{ display: "flex", flexDirection: "column", gap: 12 }}>
        <div className="form-grid">
          <div className="field">
            <label htmlFor="rcv-po-sloc">Storage Location</label>
            <input
              id="rcv-po-sloc"
              className="input mono"
              value={location}
              onChange={(e) => setLocation(e.target.value)}
            />
          </div>
          <div className="field">
            <label htmlFor="rcv-po-note">Packing Slip / Delivery Note</label>
            <input
              id="rcv-po-note"
              className="input"
              placeholder="Optional carrier or packing slip #"
              value={note}
              onChange={(e) => setNote(e.target.value)}
            />
          </div>
        </div>

        <div className="table-wrap">
          <table className="data-table stack-on-phone">
            <thead>
              <tr>
                <th>Line / Item</th>
                <th>Category</th>
                <th className="align-right">Open Qty</th>
                <th className="align-right">Receive Now</th>
              </tr>
            </thead>
            <tbody>
              {(order.lines ?? []).map((line) => {
                const cat = String(line.item_category ?? "stock");
                return (
                  <tr key={line.line_no}>
                    <td>
                      <div style={{ fontWeight: 600 }}>{line.description || line.item_id}</div>
                      <div className="mono" style={{ fontSize: "var(--text-xs)", color: "var(--text-muted)" }}>
                        #{line.line_no} · {line.item_id}
                      </div>
                    </td>
                    <td data-label="Category">
                      {cat === "non_stock" && line.work_order_id ? (
                        <span className="badge badge-teal mono">WO WIP (1310) · {line.work_order_id}</span>
                      ) : cat === "service" && line.work_order_id ? (
                        <span className="badge badge-teal mono">Service WIP · {line.work_order_id}</span>
                      ) : cat === "non_stock" ? (
                        <span className="badge badge-amber">Non-Stock Expense</span>
                      ) : cat === "service" ? (
                        <span className="badge badge-blue">Service</span>
                      ) : (
                        <span className="badge badge-green">Stock</span>
                      )}
                    </td>
                    <td data-label="Open Qty" className="align-right mono num">
                      {formatQty(openQuantity(line))} {line.unit}
                    </td>
                    <td data-label="Receive Now" className="align-right">
                      <input
                        className="input mono num"
                        style={{ width: 92, textAlign: "right" }}
                        aria-label={`Receive now: ${line.description || line.item_id}`}
                        value={quantities[line.line_no] ?? "0"}
                        onChange={(e) => setQuantities((prev) => ({ ...prev, [line.line_no]: e.target.value }))}
                      />
                    </td>
                  </tr>
                );
              })}
            </tbody>
          </table>
        </div>
      </form>
    </DrawerModal>
  );
}
