import type { QueryClient } from "@tanstack/react-query";
import sample from "./SalesSample.json";

export function loadSalesRecords(client: QueryClient, tenant: string, company: string) {
  const { order } = sample.diagnostics;
  function supply(key: string[], data: unknown) {
    client.setQueryDefaults(key, { initialData: data, staleTime: Infinity, gcTime: Infinity });
  }
  client.setQueryDefaults(["sales-order-diagnostics", tenant], { gcTime: Infinity });
  supply(["master-sales-orders", tenant], { items: [{ id: order.id, data: order, version: 1, archived: false }] });
  supply(["master-customers-cpq", tenant], { items: [sample.customer] });
  supply(["sales-orders-readiness", tenant, company], sample.readiness);
  supply(["sales-order-diagnostics", tenant, order.id, company], sample.diagnostics);
  supply(["sales-quotes", tenant, company], sample.quotes);
  client.setQueryDefaults(["sales-sample-prices", tenant], { gcTime: Infinity });
  client.setQueryDefaults(["sales-sample-stock", tenant], { gcTime: Infinity });
  client.setQueryData(["sales-sample-prices", tenant], sample.prices);
  client.setQueryData(["sales-sample-stock", tenant], {
    "14": { ...sample.stock, ...sample.onHand },
    "26": { ...sample.stock, ...sample.scheduled },
    "30": { ...sample.stock, sales_order_id: order.id },
    capacity: { ...sample.stock, ...sample.capacity },
  });
}
