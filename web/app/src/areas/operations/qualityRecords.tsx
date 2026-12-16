import { useMemo } from "react";
import { useQuery, type QueryClient } from "@tanstack/react-query";
import { bomcadApi } from "../../api/client";
import { useAppState } from "../../state/AppStateContext";
import type { PlantRecord, QualityCapaDto, QualityNcrDto, WorkOrderRecord } from "../../types/domain";

export function readRecordPlant(rec: { plant?: unknown; plant_id?: unknown } | null | undefined): string {
  if (!rec) return "";
  const raw = rec.plant ?? rec.plant_id;
  return typeof raw === "string" ? raw.trim() : "";
}

export function useQualityPlants() {
  const { activeTenant, liveAuthenticated } = useAppState();
  const plantsQuery = useQuery({
    queryKey: ["master", activeTenant, "plants"],
    queryFn: () =>
      bomcadApi.listMaster<PlantRecord>(activeTenant, "plants", { include_archived: false }),
    enabled: liveAuthenticated,
    retry: false,
  });

  return useMemo(() => {
    const byId = new Map<string, { id: string; name: string }>();
    for (const entry of plantsQuery.data?.items ?? []) {
      if (entry.archived) continue;
      const rec = entry.data as Partial<PlantRecord> & { id?: string };
      const id = String(rec?.plant_id ?? rec?.id ?? entry.id ?? "").trim();
      if (!id || byId.has(id)) continue;
      byId.set(id, { id, name: String(rec?.name ?? "").trim() });
    }
    return Array.from(byId.values()).sort((a, b) => a.id.localeCompare(b.id));
  }, [plantsQuery.data]);
}

export function useQualityReports() {
  const { activeTenant, activeTenantObj, liveAuthenticated } = useAppState();
  const activeCompany = activeTenantObj?.companies?.[0] ?? "US01";
  const ncrsQuery = useQuery({
    queryKey: ["quality-ncrs", activeTenant, activeCompany],
    queryFn: () => bomcadApi.listQualityNcrs(activeTenant, { company: activeCompany }),
    enabled: liveAuthenticated,
    retry: false,
  });

  const capasQuery = useQuery({
    queryKey: ["quality-capas", activeTenant, activeCompany],
    queryFn: () => bomcadApi.listQualityCapas(activeTenant, { company: activeCompany }),
    enabled: liveAuthenticated,
    retry: false,
  });

  return { ncrsQuery, capasQuery };
}

export function useQualityOrders() {
  const { activeTenant, activeTenantObj, liveAuthenticated } = useAppState();
  const activeCompany = activeTenantObj?.companies?.[0] ?? "US01";
  const workOrdersQuery = useQuery({
    queryKey: ["master-work-orders", activeTenant, activeCompany],
    queryFn: () =>
      bomcadApi.listMaster<WorkOrderRecord>(activeTenant, "work-orders", {
        company: activeCompany,
      }),
    enabled: liveAuthenticated,
    retry: false,
  });

  return useMemo(
    () => (workOrdersQuery.data?.items ?? []).map((item) => item.data),
    [workOrdersQuery.data],
  );
}

export function refreshQualityLinks(client: QueryClient, tenant: string) {
  return Promise.all(["quality-ncrs", "quality-capas", "ecm-ecos", "ecm-eco-detail"].map((key) =>
    client.invalidateQueries({ queryKey: [key, tenant] }),
  ));
}

export function QualityPlantField(opts: {
  tenantPlants: ReturnType<typeof useQualityPlants>;
  id: string;
  testId: string;
  value: string;
  onChange: (next: string) => void;
}) {
  const { tenantPlants } = opts;
  const primaryPlantId = tenantPlants[0]?.id ?? "";
  const resolvedValue = opts.value || primaryPlantId;
  const hasCustom = Boolean(
    resolvedValue.trim() && !tenantPlants.some((p) => p.id === resolvedValue.trim()),
  );
  return (
    <div className="field">
      <label htmlFor={opts.id}>Plant</label>
      {tenantPlants.length > 0 ? (
        <select
          id={opts.id}
          className="select mono"
          data-testid={opts.testId}
          value={resolvedValue}
          onChange={(e) => opts.onChange(e.target.value)}
        >
          {hasCustom && <option value={resolvedValue}>{resolvedValue}</option>}
          {tenantPlants.map((p) => (
            <option key={p.id} value={p.id}>
              {p.name && p.name !== p.id ? `${p.id} — ${p.name}` : p.id}
            </option>
          ))}
        </select>
      ) : (
        <input
          id={opts.id}
          className="input mono"
          data-testid={opts.testId}
          placeholder="Primary plant"
          value={resolvedValue}
          onChange={(e) => opts.onChange(e.target.value)}
        />
      )}
    </div>
  );
}

export function reportsFor(action?: QualityCapaDto) {
  return action?.ncr_ids?.length ? action.ncr_ids : action?.ncr_id ? [action.ncr_id] : [];
}

export function CapaChangeField({ capa, reports, value, onChange }: {
  capa: QualityCapaDto;
  reports: QualityNcrDto[];
  value: string;
  onChange: (id: string) => void;
}) {
  const { activeTenant, activeTenantObj } = useAppState();
  const company = activeTenantObj?.companies?.[0] ?? "US01";
  const { data, error } = useQuery({
    queryKey: ["ecm-ecos", activeTenant, company],
    queryFn: () => bomcadApi.listEcos(activeTenant, { company }),
    enabled: !capa.linked_eco_id,
    retry: false,
  });
  const ids = reportsFor(capa);
  const changes = (data?.ecos ?? []).filter((eco) =>
    ["draft", "changes_requested", "in_review"].includes(eco.status) &&
    !eco.source_capa_id && (!ids.length || reports.some((ncr) =>
      ids.includes(ncr.ncr_id) && ncr.part_id === eco.part_id &&
      (!eco.source_ncr_id || ncr.ncr_id === eco.source_ncr_id) &&
      (!ncr.linked_eco_id || ncr.linked_eco_id === eco.eco_id))),
  );
  return (
    <div className="field" style={{ gridColumn: "1 / -1" }}>
      <label htmlFor="capa-8d-eco">Engineering change</label>
      {capa.linked_eco_id ? (
        <input id="capa-8d-eco" className="input mono" readOnly value={capa.linked_eco_id} />
      ) : (
        <select id="capa-8d-eco" className="select" value={value} onChange={(e) => onChange(e.target.value)}>
          <option value="">No change linked</option>
          {changes.map((eco) => <option key={eco.eco_id} value={eco.eco_id}>{eco.eco_id} · {eco.title}</option>)}
        </select>
      )}
      {error && <span role="alert">Couldn’t load engineering changes.</span>}
    </div>
  );
}
