import type { QueryClient } from "@tanstack/react-query";

// The inspection response also carries certificate eligibility for each work order.
export function invalidateWorkOrders(queryClient: QueryClient, tenant: string) {
  return Promise.all([
    queryClient.invalidateQueries({ queryKey: ["quality-inspections", tenant] }),
    queryClient.invalidateQueries({ queryKey: ["master-work-orders", tenant] }),
    queryClient.invalidateQueries({ queryKey: ["master", tenant, "work-orders"] }),
    queryClient.invalidateQueries({ queryKey: ["ops-work-orders", tenant] }),
    queryClient.invalidateQueries({ queryKey: ["overview", tenant] }),
  ]);
}

export function invalidateProduction(client: QueryClient, tenant: string) {
  return Promise.all([
    invalidateWorkOrders(client, tenant),
    ...["ledger-stock", "ledger-movements", "ops-multi-plant-stock", "sales-orders-readiness",
      "sales-order-diagnostics", "order-margin", "work-order-availability", "item-where-used",
      "mes-executions", "mes-stations", "mes-gates", "mes-genealogy", "mes-oee", "mes-external-outbox"].map(key =>
      client.invalidateQueries({ queryKey: [key, tenant] })),
  ]);
}
