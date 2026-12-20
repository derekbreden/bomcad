import type { QueryClient } from "@tanstack/react-query";
import type { CapabilityMap, SalesOrderDiagnosticsResponse } from "../../types/domain";
import type { BasketRequest, SaleRequest } from "../../types/counter";
import type { CounterItem } from "./CounterSale";
import { decimal } from "../books/receiptAmounts";

export function canTakePayment(caps: CapabilityMap) {
  return !caps.is_agent && caps.can_post_stock && caps.can_write_sales && caps.can_post_invoice && (caps.can_collect_payment || caps.can_post_journal);
}

export interface PickupCheckout {
  key: string;
  orderId: string;
  orderVersion: number;
  lineNo: number;
  customerId: string;
  customerName: string;
  taxExempt: boolean;
  taxRate?: string;
  quantity: string;
  company: string;
  currency: string;
  item: CounterItem;
}

export function counterKey(tenant: string, company: string, user?: string) {
  return JSON.stringify(["counter-sale", tenant, company, user]);
}

interface PendingSale {
  request: SaleRequest | BasketRequest;
  pickup?: PickupCheckout;
  creditIssued?: string;
}

export function pendingSale(key: string): PendingSale | undefined {
  try {
    const raw = sessionStorage.getItem(key);
    if (!raw) return;
    const sale: PendingSale = JSON.parse(raw);
    if (sale.request?.receipt_id && (!sale.pickup || sale.pickup.key === key)) return sale;
  } catch {
    return;
  }
}

export function rememberSale(key: string, sale?: PendingSale) {
  try {
    if (sale) sessionStorage.setItem(key, JSON.stringify(sale));
    else sessionStorage.removeItem(key);
  } catch {
    // A device without tab storage can still retry while the receipt is open.
  }
}

export function orderCheckout(
  tenant: string, company: string, email: string | undefined, orderId: string,
  diagnostics: SalesOrderDiagnosticsResponse | null, sample: boolean,
) {
  const key = JSON.stringify(["order-pickup", tenant, company, email, orderId]);
  const pending = sample ? undefined : pendingSale(key)?.pickup;
  const current = diagnostics?.order.id === orderId && diagnostics.order.company === company &&
    diagnostics.pickup ? checkoutFromHold(key, diagnostics) : undefined;
  return { current, pending, offer: pending ?? current };
}

function checkoutFromHold(key: string, diagnostics: SalesOrderDiagnosticsResponse): PickupCheckout | undefined {
  const { order, pickup, customer } = diagnostics;
  const line = order.lines.find(row => row.line_no === pickup?.line_no);
  if (!line || !pickup || !customer?.name || order.customer_id !== customer.id) return;
  const quantity = decimal(line.qty_ordered, 6);
  if (!quantity) return;
  const shelves = pickup.shelves.filter(row => (decimal(row.available, 6) ?? 0n) >= quantity).map(row => ({
    plant: pickup.plant, storageLocation: row.storage_location, lotId: row.lot_id ?? "",
    serialNo: row.serial_no || undefined, available: row.available,
  }));
  if (!shelves.length) return;
  return {
    key, orderId: order.id, company: order.company, currency: order.currency,
    customerId: order.customer_id, customerName: customer.name, taxExempt: !!customer.tax_exempt,
    orderVersion: pickup.order_version, taxRate: pickupHold(order)?.taxRate,
    lineNo: line.line_no, quantity: line.qty_ordered,
    item: { partId: line.item_id, name: line.description || line.item_id, unit: line.unit, price: line.unit_price, shelves },
  };
}

export function pickupHold(order?: { lines: { configuration_json?: Record<string, unknown> | null }[] } | null) {
  const hold = order?.lines.length === 1 && order.lines[0].configuration_json?.pickup_hold;
  if (!hold || typeof hold !== "object" || Array.isArray(hold)) return;
  return {
    taxRate: "tax_rate" in hold && typeof hold.tax_rate === "string" ? hold.tax_rate : undefined,
    staffNote: "staff_note" in hold && typeof hold.staff_note === "string" ? hold.staff_note : undefined,
  };
}

export function samePickup(checkout: PickupCheckout, current?: PickupCheckout) {
  if (current?.key !== checkout.key || current.orderVersion !== checkout.orderVersion ||
      current.customerId !== checkout.customerId || current.lineNo !== checkout.lineNo ||
      current.quantity !== checkout.quantity || current.currency !== checkout.currency ||
      current.item.partId !== checkout.item.partId || current.item.price !== checkout.item.price) return false;
  return checkout.item.shelves.every(source => current.item.shelves.some(shelf =>
    source.plant === shelf.plant && source.storageLocation === shelf.storageLocation &&
    source.lotId === shelf.lotId && source.serialNo === shelf.serialNo,
  ));
}

export function refreshShipment(client: QueryClient, tenant: string) {
  return Promise.all([
    "master-sales-orders", "sales-order-diagnostics", "sales-orders-readiness", "sales-escalations",
    "sales-customer-360", "order-margin", "ledger-stock", "ledger-movements", "ledger-reconcile",
    "ops-multi-plant-stock", "overview",
  ].map(name => client.invalidateQueries({ queryKey: [name, tenant] })));
}
