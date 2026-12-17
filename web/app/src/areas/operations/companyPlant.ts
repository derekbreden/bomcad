import { useQuery } from "@tanstack/react-query";
import { bomcadApi } from "../../api/client";
import type { PlantRecord } from "../../types/domain";

/** The plant work arriving in a company goes to: its first plant, or the one a new company starts with. */
export function useCompanyPlant(tenant: string, company: string) {
  const plants = useQuery({
    queryKey: ["receive-plants", tenant],
    queryFn: () => bomcadApi.listMaster<PlantRecord>(tenant, "plants", { include_archived: false }),
    retry: false,
  });
  const plant = plants.data?.items.find(row => !row.archived && row.data.company === company)?.data.plant_id ?? company + "-01";
  return { plant, pending: plants.isPending };
}
