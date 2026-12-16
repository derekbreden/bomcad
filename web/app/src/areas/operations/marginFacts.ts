import { queryOptions } from "@tanstack/react-query";
import { apiRequest, type OpenApiSchemas } from "../../api/client";
import { currencyMinorUnits, normalizeZero } from "../../lib/format";
import type { SalesOrderRecord } from "../../types/domain";
import type { UnifiedQuoteRow } from "./SalesQuoteModel";
import { studyOf } from "./SalesStudy";

export type Margin = OpenApiSchemas["OrderMargin"];
export type Entry = OpenApiSchemas["OrderMarginEntry"];

type OrderKey = Pick<SalesOrderRecord, "id" | "company"> & Partial<Pick<SalesOrderRecord, "lines" | "billing_block">>;

export function postedMargin(tenant: string, order: OrderKey) {
  const orderPath = "/tenants/" + encodeURIComponent(tenant) + "/sales/orders/" + encodeURIComponent(order.id);
  const path = orderPath + "/margin";
  const options = queryOptions({
    queryKey: ["order-margin", tenant, order.company, order.id, order.lines, order.billing_block],
    staleTime: 0, refetchOnMount: "always", retry: false,
    queryFn: ({signal}) => apiRequest<Margin>(path, {query: { company: order.company }, signal}),
  });
  return { path, invoicePath: orderPath + "/invoice", options };
}

export function estimatedDelivery(view: Margin, sample: boolean) {
  return sample && !Number(view.invoiced);
}

export function deliverySales(view: Margin, sample: boolean) {
  return estimatedDelivery(view, sample) ? Number(view.delivered_value) : Number(view.invoiced) - Number(view.credits);
}

export function deliveryResult(view: Margin, sample: boolean) {
  if (!estimatedDelivery(view, sample)) return view.contribution != null ? Number(view.contribution) : undefined;
  const covered = view.entries.some(e => e.kind === "shipment") &&
    view.lines.every(l => Number(l.uncosted) === 0) && !view.gaps.length;
  if (covered) return Number(view.delivered_value) - Number(view.goods_cost) - Number(view.additional_cost);
}

export function cashEntry(entry: Entry) {
  return entry.kind === "receipt" || entry.kind === "refund";
}

export function batchAllowance(order: SalesOrderRecord) {
  return order.lines.reduce((sum, line) => {
    const cost = Number(line.configuration_json?.additional_batch_cost);
    return cost > 0 && Number.isFinite(cost) && Number(line.qty_ordered) > 0
      ? sum + cost * Number(line.qty_shipped ?? 0) / Number(line.qty_ordered) : sum;
  }, 0);
}

export function changes(view: Margin, order: SalesOrderRecord, sample: boolean, costTitle: string) {
  const allowance = batchAllowance(order);
  const actual = deliveryResult(view, sample);
  if (actual == null || view.delivered_estimate == null) return [];
  const delivered = Number(view.delivered_value);
  const projectedCost = delivered - Number(view.delivered_estimate);
  const unitImpact = projectedCost - allowance - Number(view.goods_cost);
  const rows = [
    { name: "Invoice price", amount: estimatedDelivery(view, sample) ? 0 : Number(view.invoiced) - delivered },
    { name: "Customer credits", amount: -Number(view.credits) },
    { name: unitImpact < 0 ? "Higher direct costs" : "Lower direct costs", amount: unitImpact },
    { name: "Returns and replacements", amount: -Number(view.return_cost_change) },
    { name: allowance ? "Other batch costs vs. estimate" : costTitle, amount: allowance - Number(view.additional_cost) },
  ];
  return rows.filter(r => normalizeZero(r.amount, currencyMinorUnits(order.currency)) !== 0);
}

export interface History {
  orders: SalesOrderRecord[];
  quotes: UnifiedQuoteRow[];
  onQuote: (id: string) => void;
  onOrder: (id: string) => void;
}

export interface Batch {
  id: string;
  date: string;
  item?: string;
  product?: string;
  unit?: string;
  count?: number;
  price?: number;
  shipped?: number;
  estimate?: number;
  materialsOnly?: boolean;
  cost?: number;
  setup?: number;
  sale: number;
  result?: number;
  sales?: number;
  expected?: number;
  cash?: number;
  status?: string;
}

export function orderBatch(order: SalesOrderRecord, view: Margin, sample: boolean): Batch {
  const study = studyOf(order);
  const single = order.lines.length === 1 ? order.lines[0] : undefined;
  const e = study?.evidence;
  const product = !single ? undefined : study ? e && JSON.stringify([
    study.partId, study.toRevision, e.currentPart, e.proposedPart, e.proposedQty, e.unit, e.basis, e.layout?.resultDigest,
  ]) : single.item_id;
  const payments = view.entries.filter(cashEntry);
  const result = deliveryResult(view, sample);
  const unbilled = !sample && view.lines.some(l => Number(l.unbilled) !== 0);
  const uncosted = view.lines.some(l => Number(l.uncosted) !== 0);
  const delivered = order.lines.some(line => Number(line.qty_shipped) > 0);
  return {
    id: order.id, date: order.order_date, sale: Number(view.order_value),
    item: single && (study ? study.partId + " · Rev " + study.toRevision : single.item_id),
    product, unit: single?.unit, count: single && Number(single.qty_ordered),
    shipped: single && Number(single.qty_shipped ?? 0), price: single && Number(single.unit_price),
    cost: view.estimated_cost == null ? undefined : Number(view.estimated_cost),
    estimate: view.estimated_margin == null ? undefined : Number(view.estimated_margin),
    materialsOnly: view.materials_only, expected: delivered && view.delivered_estimate != null ? Number(view.delivered_estimate) : undefined,
    result, sales: result == null ? undefined : deliverySales(view, sample),
    cash: payments.length ? payments.reduce((sum, e) => sum + Number(e.amount), 0) : undefined,
    status: order.status === "cancelled" ? "Cancelled" : view.gaps.length ? "Review records" : !delivered ? "Unshipped"
      : unbilled ? "Unbilled" : uncosted ? "Missing cost" : undefined,
  };
}

export function bidBatch(quote: UnifiedQuoteRow, tier?: UnifiedQuoteRow["qtyOptions"][number]): Batch {
  const lines = tier?.batch ? [tier.batch] : quote.lines;
  const study = studyOf({...quote, lines});
  const single = lines.length === 1 ? lines[0] : undefined;
  const result: Batch = {
    id: quote.id, date: quote.date, sale: 0, item: single && (study ? study.partId + " · Rev " + study.toRevision : single.item_id),
    unit: single?.unit, count: single && Number(single.qty), price: single && Number(single.unit_price),
    status: "Quote only",
  };
  if (tier && !tier.batch) return { ...result, sale: Number(tier.totalPrice), count: Number(tier.qty),
    price: Number(tier.unitPrice), setup: Number(tier.setupFee) };
  let cost: number | undefined = 0;
  for (const line of lines) {
    const basis = line.configuration_json;
    const unit = basis?.estimated_unit_cost;
    result.sale += Number((Number(line.qty) * Number(line.unit_price)).toFixed(2));
    if (typeof unit !== "string" || !unit.trim() || !Number.isFinite(Number(unit)) || Number(unit) < 0) cost = undefined;
    else if (cost != null) cost += Number((Number(line.qty) * Number(unit)).toFixed(2));
    if (basis?.study && !basis.additional_batch_cost) result.materialsOnly = true;
  }
  if (cost !== undefined && lines.length) {
    result.cost = cost;
    result.estimate = result.sale - cost;
  }
  return result;
}

// Compare per shipped unit only for a single, matching product and unit of measure.
export function unitDifference(current: Batch, other: Batch) {
  if (!current.product || current.product !== other.product || !current.unit || current.unit !== other.unit ||
    !current.shipped || !other.shipped || current.result == null || other.result == null) return;
  return current.result / current.shipped - other.result / other.shipped;
}

export function comparisons(order: SalesOrderRecord, history: History) {
  const source = order.lines[0]?.configuration_json?.repeat_order_id;
  const quoteId = order.lines[0]?.configuration_json?.quote_id;
  const item = studyOf(order)?.partId ?? order.lines[0]?.item_id;
  const rank = (other: SalesOrderRecord) => other.id === source ? 2 :
    item && (studyOf(other)?.partId === item || other.lines.some(l => l.item_id === item)) ? 1 : 0;
  const orders = history.orders.filter(o => o.id !== order.id && o.company === order.company &&
    o.currency === order.currency && o.customer_id === order.customer_id && o.status !== "cancelled")
    .sort((a, b) => rank(b) - rank(a) || b.order_date.localeCompare(a.order_date) || b.id.localeCompare(a.id))
    .map(other => ({ key: "order/" + other.id, order: other }));
  const quotes = history.quotes.filter(q => q.customerId === order.customer_id && q.source === "sales_quote" &&
    order.currency === "USD" && (q.lines.length || q.qtyOptions.length))
    .sort((a, b) => Number(b.id === quoteId) - Number(a.id === quoteId) || b.date.localeCompare(a.date) || b.id.localeCompare(a.id))
    .flatMap(quote => {
      const selected = quote.qtyOptions.find(o => o.selected);
      const tiers = quote.qtyOptions.length ? quote.qtyOptions : [undefined];
      return tiers.map((tier, i) => ({
        key: "bid/" + quote.id + "/" + i, quote, tier,
        status: selected ? (tier === selected ? "Accepted" : "Not chosen") : quote.status,
      })).sort((a, b) => Number(!!b.tier?.selected) - Number(!!a.tier?.selected));
    });
  return { orders, quotes };
}
