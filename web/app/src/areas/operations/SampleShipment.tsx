import { useState } from "react";
import { useQueryClient, type QueryClient } from "@tanstack/react-query";
import { Truck } from "lucide-react";
import type { PickupRequest } from "../../types/counter";
import type { ItemRecord, SalesOrderDiagnosticsResponse, SalesOrderRecord } from "../../types/domain";
import { todayIsoDate } from "../../lib/format";
import { sampleIssue } from "./InventorySample";
import { nonStock } from "./SalesQuoteModel";
import { refreshSampleSupply } from "./SalesSampleOrders";
import type { SampleDelivery } from "./sampleMargin";

interface Orders { items: { id: string; data: SalesOrderRecord; version: number }[] }

export function shipSampleOrder(client: QueryClient, tenant: string, company: string, orderId: string, pickup?: PickupRequest) {
  const key = ["master-sales-orders", tenant];
  const saved = client.getQueryData<Orders>(key);
  const entry = saved?.items.find(item => item.id === orderId);
  const order = entry?.data;
  const info = client.getQueryData<SalesOrderDiagnosticsResponse>(["sales-order-diagnostics", tenant, orderId, company]);
  if (!saved || !order || order.company !== company || order.status !== "confirmed" || !info?.can_ship ||
      (client.getQueryDefaults(key).initialData as Orders)?.items.some(o => o.id === orderId)) {
    throw new Error("Check this order’s availability before shipping.");
  }
  if (pickup) {
    const offer = info.pickup;
    const [line] = order.lines;
    if (info.customer.tax_exempt && Number(pickup.tax_rate)) {
      throw new Error("This customer is tax exempt. Reopen pickup to check the total.");
    }
    if (!offer || !pickup.confirmed || pickup.order_version !== entry.version ||
        pickup.line_no !== offer.line_no || pickup.customer_id !== order.customer_id || pickup.plant !== offer.plant ||
        pickup.part_id !== line.item_id || Number(pickup.quantity) !== Number(line.qty_ordered) ||
        Number(pickup.unit_price) !== Number(line.unit_price) || pickup.currency !== order.currency ||
        !offer.shelves.some(s => s.storage_location === pickup.storage_location &&
          s.lot_id === pickup.lot_id && s.serial_no === pickup.serial_no)) {
      throw new Error("Check the customer, item and price before collecting payment.");
    }
  }
  const picks = order.lines.map(line => ({
    shelf: pickup,
    line_no: line.line_no, part: line.item_id, quantity: Number(line.qty_ordered) - Number(line.qty_shipped ?? 0), unit: line.unit,
  }));
  const stock = picks.filter(p => !nonStock(info.line_availability.find(l => l.line_no === p.line_no)?.status));
  const costs = stock.length ? sampleIssue(client, tenant, company, order.plant_id, stock, order.id, pickup ? "pickup" : "shipment") : [];
  const items = client.getQueryData<{ items: { data: ItemRecord }[] }>(["master", tenant, "items"])?.items;
  const delivery: SampleDelivery = {
    id: "DEL-" + order.id, date: pickup?.date ?? todayIsoDate(),
    receipt: pickup && { id: pickup.receipt_id, total: pickup.amount_paid },
    lines: picks.map(pick => {
      const cost = costs[stock.indexOf(pick)];
      const unitCost = cost === undefined
        ? items?.find(({ data }) => data.id === pick.part)?.data.standard_unit_cost_6dp
        : (cost / pick.quantity).toFixed(6);
      return { line_no: pick.line_no, qty: String(pick.quantity), unit_cost: unitCost };
    }),
  };
  const shipped: SalesOrderRecord = {
    ...order, status: "shipped", lines: order.lines.map(line => ({ ...line, qty_shipped: line.qty_ordered })),
  };
  const deliveries = ["sample-deliveries", tenant, company, order.id];
  client.setQueryDefaults(deliveries, { gcTime: Infinity });
  client.setQueryData(deliveries, [delivery]);
  client.setQueryData(key, { ...saved, items: saved.items.map(o =>
    o.id === orderId ? { ...o, version: o.version + 1, data: shipped } : o) });
  refreshSampleSupply(client, tenant, company);
  return delivery;
}

export function SampleShipment({ tenant, order }: { tenant: string; order: SalesOrderRecord }) {
  const client = useQueryClient();
  const [reviewing, setReviewing] = useState(false);
  const [error, setError] = useState("");
  const info = client.getQueryData<SalesOrderDiagnosticsResponse>(["sales-order-diagnostics", tenant, order.id, order.company]);
  const complete = (lineNo: number) => nonStock(info?.line_availability.find(l => l.line_no === lineNo)?.status);
  const work = order.lines.some(line => complete(line.line_no));
  if (!reviewing) return <button type="button" className="btn btn-primary" onClick={() => setReviewing(true)}>
    <Truck size={14}/> {work ? "Record delivery" : "Ship order"}
  </button>;
  return <section className="sq-shipment" aria-label="Confirm shipment">
    <strong>{work ? "Complete this delivery" : "Ship from " + order.plant_id}</strong>
    {order.lines.map(line => <div key={line.line_no}>
      {work && (complete(line.line_no) ? "Complete " : "Ship ")}
      {Number(line.qty_ordered) - Number(line.qty_shipped ?? 0)} {line.unit} · {line.description}
    </div>)}
    {error && <p role="alert">{error}</p>}
    <div className="sq-actions">
      <button className="btn btn-primary" type="button" onClick={() => {
        try {
          shipSampleOrder(client, tenant, order.company, order.id);
        } catch (e) {
          setError(e instanceof Error ? e.message : "Check stock before shipping.");
        }
      }}>{work ? "Confirm delivery" : "Confirm shipment"}</button>
      <button className="btn-link" type="button" onClick={() => { setReviewing(false); setError(""); }}>Cancel</button>
    </div>
  </section>;
}
