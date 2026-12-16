import { useQuery } from "@tanstack/react-query";
import { bomcadApi } from "../../api/client";

export function useCatalog<T>(tenant: string, kind: "plants" | "items" | "boms" | "purchase-orders" | "work-orders", live: boolean) {
  return useQuery({
    queryKey: ["master", tenant, kind], enabled: live, retry: false, staleTime: live ? 0 : Infinity,
    queryFn: () => bomcadApi.listMaster<T>(tenant, kind, { include_archived: false }),
    select: data => data.items.filter(r => !r.archived).map(r => r.data),
  });
}

export function usePlantStock(tenant: string, company: string, live: boolean) {
  return useQuery({
    queryKey: ["ops-multi-plant-stock", tenant, company], enabled: live, retry: false, staleTime: live ? 0 : Infinity,
    queryFn: () => bomcadApi.getMultiPlantStock(tenant, { company }),
  });
}
