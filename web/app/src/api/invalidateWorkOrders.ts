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
