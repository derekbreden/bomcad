import { useState } from "react";
import { useQueryClient, type QueryClient } from "@tanstack/react-query";
import { Truck } from "lucide-react";
import type { SalesOrderDiagnosticsResponse, SalesOrderRecord } from "../../types/domain";
import { todayIsoDate } from "../../lib/format";
import { sampleIssue } from "./InventorySample";
import { refreshSampleSupply } from "./SalesSampleOrders";
import type { SampleDelivery } from "./sampleMargin";

interface Orders { items: { id: string; data: SalesOrderRecord; version: number }[] }

export function shipSampleOrder(client: QueryClient, tenant: string, company: string, orderId: string) {
  const key = ["master-sales-orders", tenant];
  const saved = client.getQueryData<Orders>(key);
  const entry = saved?.items.find(item => item.id === orderId);
  const order = entry?.data;
  const info = client.getQueryData<SalesOrderDiagnosticsResponse>(["sales-order-diagnostics", tenant, orderId, company]);
  if (!saved || !order || order.company !== company || order.status !== "confirmed" || !info?.can_ship ||
      (client.getQueryDefaults(key).initialData as Orders)?.items.some(o => o.id === orderId)) {
    throw new Error("Check this order’s availability before shipping.");
  }
  const picks = order.lines.map(line => ({
    part: line.item_id, quantity: Number(line.qty_ordered) - Number(line.qty_shipped ?? 0), unit: line.unit,
  }));
  const costs = sampleIssue(client, tenant, company, order.plant_id, picks, order.id, "shipment");
  const delivery: SampleDelivery = {
    id: "DEL-" + order.id, date: todayIsoDate(),
    lines: picks.map(({ quantity }, i) => ({
      line_no: order.lines[i].line_no, qty: String(quantity), unit_cost: (costs[i] / quantity).toFixed(6),
    })),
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
  if (!reviewing) return <button type="button" className="btn btn-primary" onClick={() => setReviewing(true)}>
    <Truck size={14}/> Ship order
  </button>;
  return <section className="sq-shipment" aria-label="Confirm shipment">
    <strong>Ship from {order.plant_id}</strong>
    {order.lines.map(line => <div key={line.line_no}>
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
      }}>Confirm shipment</button>
      <button className="btn-link" type="button" onClick={() => { setReviewing(false); setError(""); }}>Cancel</button>
    </div>
  </section>;
}
