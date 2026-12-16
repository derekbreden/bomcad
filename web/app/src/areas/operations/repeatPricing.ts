import type { SalesOrderRecord } from "../../types/domain";
import { priceStudy } from "../engineering/quoteStudy";
import { batchAllowance, changes, deliveryResult, type Margin } from "./marginFacts";
import { nonStock } from "./SalesQuoteModel";
import type { QuoteEntry } from "./SalesQuoteInput";

/** Match Books' nearest-even cent when a fractional quantity lands on half a cent. */
export function quoteAmount(value: number) {
  const scaled = value * 100;
  const half = Math.abs(scaled - Math.trunc(scaled));
  return (Math.abs(half - .5) <= 4 * Number.EPSILON * Math.abs(scaled)
    ? 2 * Math.round(scaled / 2) : Math.round(scaled)) / 100;
}

const percent = (profit: number | undefined, sales: number) =>
  profit != null && sales > 0 && Number.isFinite(profit) ? quoteAmount(100 * profit / sales) : undefined;

export function previousResult(order: SalesOrderRecord, view: Margin, sample: boolean) {
  const complete = order.lines.every(l => Number(l.qty_ordered) === Number(l.qty_shipped));
  const delivered = order.lines.some(l => Number(l.qty_shipped) > 0);
  const returned = Number(view.return_cost_change) !== 0 ||
    view.entries.some(e => ["replacement", "scrapped", "restocked", "exchange"].includes(e.kind));
  const sales = sample ? Number(view.delivered_value) : Number(view.invoiced) - Number(view.credits);
  const result = deliveryResult(view, sample);
  const status = order.status === "cancelled" ? "Cancelled" : !delivered ? "No delivery recorded" :
    view.gaps.length ? view.gaps[0] : !complete ? "Partly delivered" : returned ? "Returns or replacements" :
    !sample && view.lines.some(l => Number(l.unbilled) > 0) ? "Not fully invoiced" :
    view.lines.some(l => Number(l.uncosted) > 0) ? "Some costs are missing" :
    result == null ? "Delivery cost unknown" : sales <= 0 ? "No net sales" : undefined;
  const allowance = batchAllowance(order);
  const estimated = view.delivered_estimate == null ? undefined : Number(view.delivered_estimate);
  const expected = Number(view.delivered_value);
  const direct = Number(view.goods_cost);
  const extra = Number(view.additional_cost);
  const cost = delivered && !view.gaps.length && view.lines.every(l => Number(l.uncosted) === 0)
    ? direct + Number(view.return_cost_change) + extra : undefined;
  return {
    view, sample, status, complete, returned, sales, result, allowance, estimated,
    missingAllowance: allowance > 0 && extra === 0,
    changes: changes(view, order, sample, "Other batch costs"),
    direct, extra, cost,
    achieved: percent(result, sales),
    planned: view.materials_only ? undefined : percent(estimated, expected),
  };
}

export type PreviousResult = ReturnType<typeof previousResult>;

/** A delivery supplies a rate only for the same catalog item and unit. */
export function recordedCost(order: SalesOrderRecord, entry: QuoteEntry, kind: string | undefined, previous?: PreviousResult) {
  if (order.currency !== "USD" || !previous || previous.sample || previous.status || entry.previousLine == null) return;
  const source = order.lines.find(l => l.line_no === entry.previousLine);
  const amount = previous.view.lines.find(l => l.line_no === entry.previousLine)?.delivered_cost;
  if (!source || source.item_id !== entry.part || source.unit !== entry.unit ||
    source.is_configured_mto || source.configured_sku || source.configuration_json?.study ||
    (nonStock(kind) && !["hr", "day"].includes(entry.unit)) ||
    !amount || !(Number(amount) > 0) || !(Number(source.qty_shipped) > 0)) return;
  return { amount, quantity: String(source.qty_shipped) };
}

/** Solve for one unit price, leaving every other item on the quote untouched. */
export function priceAtMargin(cost: number, quantity: number, otherSales: number, goal: string) {
  if (![cost, quantity, otherSales].every(Number.isFinite) || cost <= 0 || quantity <= 0 || otherSales < 0) return;
  const { total, targetMargin } = priceStudy(cost, 1, undefined, { by: "margin", value: goal });
  if (total === null || targetMargin === null) return;
  const required = Math.round(total * 100) - Math.round(otherSales * 100);
  const unitCents = Math.ceil(required / quantity);
  if (unitCents <= 0 || !Number.isSafeInteger(unitCents)) return;
  const price = (unitCents / 100).toFixed(2);
  const sales = quoteAmount(quoteAmount(Number(price) * quantity) + otherSales);
  if (!Number.isSafeInteger(Math.round(sales * 100))) return;
  return { price, sales, profit: quoteAmount(sales - cost), targetMargin };
}
