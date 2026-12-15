import { useQueryClient } from "@tanstack/react-query";
import { bomcadApi } from "../api/client";
import { getProfileConfig } from "../lib/profiles";
import type { DestinationId, TenantSummary } from "../types/domain";
import { useAppState } from "./AppStateContext";

export function useOpenCompany() {
  const client = useQueryClient();
  const { tenants, hydrateAuthSession, setTenants, setActiveTenant, navigate, pushToast } = useAppState();

  return async (entry: TenantSummary, start?: DestinationId) => {
    const [me, list] = await Promise.allSettled([bomcadApi.authMe(), bomcadApi.listTenants()]);
    if (me.status === "fulfilled") hydrateAuthSession(me.value);
    const companies = list.status === "fulfilled" && Array.isArray(list.value.tenants) ? list.value.tenants : tenants;
    const match = companies.find(company => company.slug === entry.slug);
    const company = match ?? entry;
    setTenants(match ? companies : [...companies, entry]);
    setActiveTenant(company.slug);
    navigate(start ?? getProfileConfig(company.business_profile, {
      isLive: true, hasHanaSandbox: Boolean(company.has_hana_sandbox),
    }).defaultRoute);
    void client.invalidateQueries();
    const name = company.legal_name ?? company.slug;
    if (me.status === "rejected") {
      pushToast({ tone: "error", title: `${name} opened`, detail: "Reload to refresh your access to this company." });
    } else {
      pushToast({ tone: "ok", title: `Opened ${name}` });
    }
  };
}
