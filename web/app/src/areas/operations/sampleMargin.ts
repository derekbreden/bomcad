import type { OpenApiSchemas } from "../../api/client";
import type { SalesOrderRecord } from "../../types/domain";

export interface SampleDelivery {
  id: string;
  date: string;
  receipt?: {
    id: string;
    paid: string;
    subtotal: string;
    returns?: { id: string; date: string; subtotal: string; cost: string }[];
  };
  lines: { line_no: number; qty: string; unit_cost?: string }[];
}

export function sampleMargin(
  order: SalesOrderRecord,
  deliveries: SampleDelivery[],
  extra: OpenApiSchemas["OrderMarginEntry"][],
): OpenApiSchemas["OrderMargin"] {
  let materialsOnly = false;
  let hasEstimate = true;
  let estimatedCost = 0, orderValue = 0, deliveredValue = 0, deliveredEstimate = 0;
  const lines = order.lines.map(line => {
    const basis = line.configuration_json;
    const qty = Number(line.qty_ordered);
    const shipped = Number(line.qty_shipped ?? 0);
    const unitCost = basis?.estimated_unit_cost;
    if (basis?.study && !basis.additional_batch_cost) materialsOnly = true;
    const valid = typeof unitCost === "string" && !!unitCost.trim() && Number(unitCost) >= 0;
    if (!valid) hasEstimate = false;
    else {
      estimatedCost += qty * Number(unitCost);
      deliveredEstimate += shipped * (Number(line.unit_price) - Number(unitCost));
    }
    orderValue += qty * Number(line.unit_price);
    deliveredValue += shipped * Number(line.unit_price);
    return { line_no: line.line_no, estimated_unit_cost: valid ? unitCost : undefined, unbilled: String(shipped), uncosted: String(shipped) };
  });
  let goods = 0;
  const entries = deliveries.map(delivery => {
    const details = [];
    let value = 0;
    for (const item of delivery.lines) {
      const line = lines.find(l => l.line_no === item.line_no);
      if (!line) continue;
      const original = order.lines.find(l => l.line_no === item.line_no)!;
      const allowance = Number(original.configuration_json?.additional_batch_cost ?? 0);
      const cost = item.unit_cost || Number(line.estimated_unit_cost) - allowance / Number(original.qty_ordered);
      if (!cost || Number(cost) <= 0) continue;
      line.uncosted = String(Math.max(0, Number(line.uncosted) - Number(item.qty)));
      value += Number(cost) * Number(item.qty);
      details.push(`${original.item_id} × ${item.qty}${item.unit_cost ? "" : " at quote cost"}`);
    }
    goods += value;
    return { kind: "shipment", reference: delivery.id, date: delivery.date, detail: details.join(", "), amount: String(value) };
  });
  const pickup = deliveries.find(delivery => delivery.receipt);
  const receipt = pickup?.receipt;
  const invoiced = Number(receipt?.subtotal ?? 0);
  let credits = 0;
  let restocked = 0;
  const direct = extra.reduce((sum, e) => sum + Number(e.amount), 0);
  if (pickup && receipt) {
    for (const line of lines) line.unbilled = "0";
    entries.push({
      kind: "invoice", reference: receipt.id, date: pickup.date, detail: "Paid at pickup", amount: receipt.subtotal,
    });
    if (Number(receipt.paid)) entries.push({
      kind: "receipt", reference: receipt.id, date: pickup.date, detail: "Paid at pickup", amount: receipt.paid,
    });
    for (const { id, date, subtotal, cost } of receipt.returns ?? []) {
      credits += Number(subtotal);
      restocked += Number(cost);
      entries.push(
        { kind: "credit", reference: id, date, detail: "Return on " + receipt.id, amount: "-" + subtotal },
        { kind: "restocked", reference: id, date, detail: "Returned item", amount: "-" + cost },
      );
    }
  }
  return {
    customer_name: "", version: 0, can_edit: true, can_invoice: false, materials_only: materialsOnly, gaps: [],
    order_value: String(orderValue), estimated_cost: hasEstimate ? String(estimatedCost) : undefined,
    estimated_margin: hasEstimate ? String(orderValue - estimatedCost) : undefined, delivered_value: String(deliveredValue),
    delivered_estimate: hasEstimate ? String(deliveredEstimate) : undefined, invoiced: String(invoiced), credits: String(credits),
    goods_cost: String(goods), return_cost_change: String(-restocked),
    additional_cost: String(direct),
    contribution: receipt && lines.every(l => !Number(l.uncosted)) ? String(invoiced - credits - goods + restocked - direct) : undefined,
    entries: [...entries, ...extra], lines, available: [],
  };
}
