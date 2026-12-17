import { useMemo } from "react";
import { useQuery } from "@tanstack/react-query";
import { bomcadApi } from "../api/client";
import { useAppState } from "./AppStateContext";

const text = (...values: unknown[]) =>
  values.find((value): value is string => typeof value === "string" && value.trim().length > 0)?.trim();

/** The company open in the workspace: its code, its name and the currency its books keep. */
export function useCompany() {
  const { activeTenant, activeTenantObj, liveAuthenticated } = useAppState();
  const companies = useQuery({
    queryKey: ["master-companies", activeTenant],
    queryFn: () => bomcadApi.listMaster(activeTenant, "companies", { limit: 20 }),
    enabled: liveAuthenticated,
    retry: false,
  });
  return useMemo(() => {
    const active = (companies.data?.items ?? []).find(company => !company.archived);
    const code = active?.id?.trim() || activeTenantObj?.companies?.[0] || "US01";
    const currency = text(active?.data?.currency, active?.data?.base_currency)?.toUpperCase() ?? "USD";
    const name = text(active?.data?.legal_name, activeTenantObj?.legal_name) ?? code;
    return { code, currency, name, pending: companies.isPending };
  }, [companies.data, companies.isPending, activeTenantObj]);
}
