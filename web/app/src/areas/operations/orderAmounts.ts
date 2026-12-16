import { parseDecimal } from "../../lib/format";
import type { SalesOrderRecord, SalesOrdersReadinessSummaryResponse } from "../../types/domain";
import { saleTotals } from "../books/receiptAmounts";
import { pickupHold } from "./counterCheckout";

export type PickupReceipts = NonNullable<SalesOrdersReadinessSummaryResponse["pickup_receipts"]>;

export interface PickupSummary {
  state: "Held" | "Picked up" | "Released";
  label?: "Receipt total" | "Before tax" | "Due at pickup";
  receipt?: PickupReceipts[string];
  amount?: string;
  tax?: string;
  subtotal?: string;
  rate?: string;
  staffNote?: string;
}

export function computeOrderTotal(order: SalesOrderRecord): number {
  return (order.lines ?? []).reduce(
    (sum, line) => sum + parseDecimal(line.qty_ordered) * parseDecimal(line.unit_price), 0,
  );
}

export function pickupSummary(order: SalesOrderRecord, exempt?: boolean, receipt?: PickupReceipts[string]): PickupSummary | undefined {
  const hold = pickupHold(order);
  if (!hold) return;
  const rate = exempt ? "0" : hold.taxRate?.trim() || undefined;
  const line = order.lines[0];
  const totals = saleTotals(line.qty_ordered, line.unit_price, rate ?? "0", order.currency);
  if (order.status === "cancelled") return { state: "Released" };
  if (order.status === "shipped" || order.status === "invoiced" || order.status === "closed") {
    return {
      state: "Picked up", label: "Receipt total", receipt,
      amount: receipt?.grand_total, tax: receipt?.tax_amount, subtotal: totals?.subtotal,
    };
  }
  return {
    state: "Held", label: rate === undefined ? "Before tax" : "Due at pickup",
    amount: totals?.paid, tax: rate === undefined ? undefined : totals?.tax, subtotal: totals?.subtotal,
    rate, staffNote: hold.staffNote,
  };
}

export function orderAmount(order: SalesOrderRecord, pickup?: PickupSummary) {
  if (!pickup) return computeOrderTotal(order);
  return pickup.amount === undefined ? undefined : Number(pickup.amount);
}
