import React, { useState } from "react";
import { useQueryClient } from "@tanstack/react-query";
import { Pencil } from "lucide-react";
import { bomcadApi } from "../../../api/client";
import { DrawerModal } from "../../../components/DrawerModal";
import { countOf, formatMoney, parseDecimal } from "../../../lib/format";
import { useAppState } from "../../../state/AppStateContext";
import type { PurchaseOrderRecord } from "../../../types/domain";
import { changePreviewOrders } from "./purchaseOrders";
import { refreshSupply, useSapTerms } from "./supplyRecords";

interface LineEdit {
  line_no: number;
  item_id: string;
  description: string;
  unit: string;
  qty_ordered: string;
  qty_received: string;
  unit_cost: string;
  cost_center: string;
  work_order_id: string;
}

/** Changes cost, quantity, cost center or work order on an open purchase order's lines. */
export function EditOrderLines({ order, onClose }: { order: PurchaseOrderRecord; onClose: () => void }) {
  const { activeTenant, activeCompany, isLiveServerConnected, pushToast, reportApiError } = useAppState();
  const client = useQueryClient();
  const sapTerms = useSapTerms();
  const [edits, setEdits] = useState<LineEdit[]>(() =>
    (order.lines ?? []).map((l) => ({
      line_no: l.line_no,
      item_id: l.item_id,
      description: l.description || l.item_id,
      unit: l.unit || "ea",
      qty_ordered: String(l.qty_ordered ?? "1"),
      qty_received: String(l.qty_received ?? "0"),
      unit_cost: String(l.unit_cost ?? "0.00"),
      cost_center: String(l.cost_center ?? ""),
      work_order_id: String(l.work_order_id ?? ""),
    })),
  );
  const [submitting, setSubmitting] = useState(false);
  const changeEdit = (index: number, patch: Partial<LineEdit>) =>
    setEdits((prev) => prev.map((l, i) => (i === index ? { ...l, ...patch } : l)));

  const submit = async (e: React.FormEvent) => {
    e.preventDefault();
    setSubmitting(true);
    try {
      if (isLiveServerConnected) {
        for (const edit of edits) {
          const qtyNum = parseDecimal(edit.qty_ordered);
          const recNum = parseDecimal(edit.qty_received);
          const costNum = Math.max(0, parseDecimal(edit.unit_cost));
          if (qtyNum <= 0) {
            pushToast({ tone: "error", title: `Line #${edit.line_no} quantity must be positive` });
            setSubmitting(false);
            return;
          }
          const payload: Record<string, unknown> = {
            company: activeCompany,
            qty_ordered: String(qtyNum),
            cost_center: edit.cost_center.trim(),
            work_order_id: edit.work_order_id.trim(),
          };
          if (recNum <= 0) {
            payload.unit_cost = costNum.toFixed(6).replace(/0+$/, "").replace(/\.$/, ".00");
          }
          await bomcadApi.patchPurchaseOrderLine(activeTenant, order.id, edit.line_no, payload);
        }
        await refreshSupply(client, activeTenant);
      } else {
        changePreviewOrders(client, activeTenant, (orders) =>
          orders.map((po) =>
            po.id === order.id
              ? {
                  ...po,
                  lines: po.lines.map((l) => {
                    const edit = edits.find((x) => x.line_no === l.line_no);
                    if (!edit) return l;
                    return {
                      ...l,
                      qty_ordered: String(Math.max(1, parseDecimal(edit.qty_ordered))),
                      unit_cost: parseDecimal(edit.qty_received) <= 0 ? edit.unit_cost : l.unit_cost,
                      cost_center: edit.cost_center.trim() || undefined,
                      work_order_id: edit.work_order_id.trim() || undefined,
                    };
                  }),
                }
              : po,
          ),
        );
      }
      pushToast({
        tone: "ok",
        title: `Updated lines on Purchase Order ${order.id}`,
        detail: `${countOf(edits.length, "line")} saved.`,
      });
      onClose();
    } catch (err) {
      reportApiError(`Edit lines on ${order.id}`, err);
    } finally {
      setSubmitting(false);
    }
  };

  return (
    <DrawerModal
      open
      onClose={onClose}
      title={`Edit PO Lines · ${order.id}`}
      subtitle={`Adjust unit cost, quantity, cost center, or Work Order assignment before goods receipt (${order.currency}).`}
      variant="drawer"
      width="lg"
      testId="po-edit-line-modal"
      footer={
        <div style={{ display: "flex", gap: 8, justifyContent: "flex-end" }}>
          <button type="button" className="btn" onClick={onClose}>
            Cancel
          </button>
          <button
            type="submit"
            form="po-edit-line-form"
            className="btn btn-primary"
            data-testid="po-edit-line-save-btn"
            disabled={submitting}
          >
            <Pencil size={13} />
            <span>{submitting ? "Saving…" : "Save Line Changes"}</span>
          </button>
        </div>
      }
    >
      <form
        id="po-edit-line-form"
        onSubmit={(e) => void submit(e)}
        style={{ display: "flex", flexDirection: "column", gap: 12 }}
      >
        {edits.map((line, idx) => {
          const alreadyReceived = parseDecimal(line.qty_received) > 0;
          const lineTotal = Math.max(0, parseDecimal(line.qty_ordered)) * Math.max(0, parseDecimal(line.unit_cost));
          return (
            <div
              key={line.line_no}
              style={{
                padding: 12,
                borderRadius: "var(--radius-md)",
                border: "1px solid var(--border-hairline)",
                background: "var(--bg-panel)",
                display: "flex",
                flexDirection: "column",
                gap: 10,
              }}
            >
              <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", gap: 8, flexWrap: "wrap" }}>
                <div style={{ display: "inline-flex", alignItems: "center", gap: 6 }}>
                  <span className="badge badge-neutral mono">Line #{line.line_no}</span>
                  <strong className="mono">{line.item_id}</strong>
                  <span style={{ fontSize: "var(--text-xs)", color: "var(--text-secondary)" }}>
                    {line.description}
                  </span>
                </div>
                <span className="money" style={{ fontWeight: 700 }}>
                  {formatMoney(lineTotal, order.currency)}
                </span>
              </div>
              <div className="form-grid">
                <div className="field">
                  <label htmlFor={`po-edit-cost-${line.line_no}`}>
                    Unit Cost ({order.currency})
                  </label>
                  <input
                    id={`po-edit-cost-${line.line_no}`}
                    className="input mono num"
                    data-testid={`po-edit-line-cost-${line.line_no}`}
                    disabled={alreadyReceived}
                    value={line.unit_cost}
                    onChange={(e) => changeEdit(idx, { unit_cost: e.target.value })}
                  />
                  {alreadyReceived && (
                    <span style={{ fontSize: "var(--text-xs)", color: "var(--text-muted)" }}>
                      Price locked after partial receipt ({line.qty_received} received)
                    </span>
                  )}
                </div>
                <div className="field">
                  <label htmlFor={`po-edit-qty-${line.line_no}`}>Qty Ordered ({line.unit})</label>
                  <input
                    id={`po-edit-qty-${line.line_no}`}
                    className="input mono num"
                    data-testid={`po-edit-line-qty-${line.line_no}`}
                    required
                    value={line.qty_ordered}
                    onChange={(e) => changeEdit(idx, { qty_ordered: e.target.value })}
                  />
                </div>
                <div className="field">
                  <label htmlFor={`po-edit-cc-${line.line_no}`}>Cost Center</label>
                  <input
                    id={`po-edit-cc-${line.line_no}`}
                    className="input mono"
                    data-testid={`po-edit-line-cc-${line.line_no}`}
                    placeholder="e.g. SHOP-CNC"
                    value={line.cost_center}
                    onChange={(e) => changeEdit(idx, { cost_center: e.target.value })}
                  />
                </div>
                <div className="field">
                  <label htmlFor={`po-edit-wo-${line.line_no}`}>
                    Work Order{sapTerms ? " (Account F)" : ""}
                  </label>
                  <input
                    id={`po-edit-wo-${line.line_no}`}
                    className="input mono"
                    data-testid={`po-edit-line-wo-${line.line_no}`}
                    placeholder="Optional WO #"
                    value={line.work_order_id}
                    onChange={(e) => changeEdit(idx, { work_order_id: e.target.value })}
                  />
                </div>
              </div>
            </div>
          );
        })}
      </form>
    </DrawerModal>
  );
}
