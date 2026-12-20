import { useMemo } from "react";
import { useQuery } from "@tanstack/react-query";
import { bomcadApi } from "../../../api/client";
import { mesApi, type MesExecutionRecord, type MesGateDto } from "../../../api/mesClient";
import { useQueryErrorToast } from "../../../api/useQueryErrorToast";
import { parseDecimal } from "../../../lib/format";
import { buildShopWorkOrders, STANDARD_REASON_CATALOG, type ShopTab } from "./shopTypes";

export function useShopData(
  activeTenant: string,
  activeCompany: string,
  liveAuth: boolean,
  tab: ShopTab,
  focusedWoId: string | null,
  wcFilter: string,
) {
  const enabled = liveAuth && Boolean(activeTenant);

  const masterWosQuery = useQuery({
    queryKey: ["master", activeTenant, "work-orders"],
    queryFn: () => bomcadApi.listMaster(activeTenant, "work-orders", { company: activeCompany }),
    enabled,
  });
  const opsWosQuery = useQuery({
    queryKey: ["ops-work-orders", activeTenant],
    queryFn: () => bomcadApi.listWorkOrders(activeTenant, { company: activeCompany }),
    enabled,
  });
  const executionsQuery = useQuery({
    queryKey: ["mes-executions", activeTenant],
    queryFn: () => mesApi.listExecutions(activeTenant, { company: activeCompany }),
    enabled,
  });
  const reasonsQuery = useQuery({
    queryKey: ["mes-reasons", activeTenant],
    queryFn: () => mesApi.listReasons(activeTenant, { company: activeCompany }),
    enabled,
    staleTime: 300_000,
  });
  const gatesQuery = useQuery({
    queryKey: ["mes-gates", activeTenant],
    queryFn: () => mesApi.listGates(activeTenant, { company: activeCompany }),
    enabled,
  });
  const itemsQuery = useQuery({
    queryKey: ["master", activeTenant, "items"],
    queryFn: () => bomcadApi.listMaster(activeTenant, "items", { company: activeCompany }),
    enabled,
  });
  const plantsQuery = useQuery({
    queryKey: ["master", activeTenant, "plants"],
    queryFn: () => bomcadApi.listMaster(activeTenant, "plants", { company: activeCompany }),
    enabled,
  });
  const routingsQuery = useQuery({
    queryKey: ["master", activeTenant, "routings"],
    queryFn: () => bomcadApi.listMaster(activeTenant, "routings", { company: activeCompany }),
    enabled,
  });
  const ecosQuery = useQuery({
    queryKey: ["ecm-ecos", activeTenant],
    queryFn: () => bomcadApi.listEcos(activeTenant, { company: activeCompany }),
    enabled,
  });
  const stockQuery = useQuery({
    queryKey: ["ledger-stock", activeTenant, activeCompany],
    queryFn: () => bomcadApi.getStockLedger(activeTenant, { company: activeCompany }),
    enabled,
  });
  const stationsQuery = useQuery({
    queryKey: ["mes-stations", activeTenant],
    queryFn: () => mesApi.listStations(activeTenant, { company: activeCompany }),
    enabled: enabled && tab === "stations",
  });
  const genealogyQuery = useQuery({
    queryKey: ["mes-genealogy", activeTenant],
    queryFn: () => mesApi.listGenealogy(activeTenant, { company: activeCompany }),
    enabled: enabled && tab === "stations",
  });
  const oeeQuery = useQuery({
    queryKey: liveAuth ? ["mes-oee", activeTenant, wcFilter] : ["mes-oee", activeTenant],
    queryFn: () => mesApi.getOee(activeTenant, { company: activeCompany, work_center_id: wcFilter || undefined }),
    enabled: enabled && tab === "oee",
  });
  const outboxQuery = useQuery({
    queryKey: ["mes-external-outbox", activeTenant],
    queryFn: () => mesApi.listExternalOutbox(activeTenant, { company: activeCompany, status: "all" }),
    enabled: enabled && tab === "oee",
  });

  useQueryErrorToast("work orders", masterWosQuery.error, liveAuth);

  const stockByPart = useMemo(() => {
    const map = new Map<string, { onHand: number; available: number }>();
    const raw = (stockQuery.data as { positions?: Array<Record<string, unknown>> } | undefined)?.positions ?? [];
    for (const pos of raw) {
      const part = String(pos.part_id ?? "");
      if (!part) continue;
      const cur = map.get(part) ?? { onHand: 0, available: 0 };
      cur.onHand += parseDecimal(String(pos.on_hand ?? "0"));
      cur.available += parseDecimal(String(pos.available ?? pos.on_hand ?? "0"));
      map.set(part, cur);
    }
    return map;
  }, [stockQuery.data]);

  const workOrders = useMemo(() => {
    const masterList = ((masterWosQuery.data as { items?: Array<{ id: string; data: Record<string, unknown> }> })?.items ?? [])
      .map(entry => ({ id: entry.id, data: entry.data ?? {} }));
    const opsList = ((opsWosQuery.data as { work_orders?: Array<Record<string, unknown>> })?.work_orders ?? []);
    const execs = ((executionsQuery.data as { executions?: MesExecutionRecord[] })?.executions ?? []);
    const gates = ((gatesQuery.data as { gates?: MesGateDto[] })?.gates ?? []);
    const items = ((itemsQuery.data as { items?: Array<{ id: string; data: Record<string, unknown> }> })?.items ?? [])
      .map(entry => ({ id: entry.id, data: entry.data ?? {} }));
    const routings = ((routingsQuery.data as { items?: Array<{ id: string; data: Record<string, unknown> }> })?.items ?? [])
      .map(entry => ({ id: entry.id, data: entry.data ?? {} }));
    const ecos = ((ecosQuery.data as { ecos?: Array<Record<string, unknown>> })?.ecos ?? []);
    return buildShopWorkOrders({
      masterWos: masterList,
      opsWos: opsList,
      executions: execs,
      gates,
      items,
      routings,
      ecos,
      stockByPart,
    });
  }, [masterWosQuery.data, opsWosQuery.data, executionsQuery.data, gatesQuery.data, itemsQuery.data, routingsQuery.data, ecosQuery.data, stockByPart]);

  const activeWoId = focusedWoId && workOrders.some(w => w.workOrderId === focusedWoId)
    ? focusedWoId
    : workOrders[0]?.workOrderId ?? null;

  const costingQuery = useQuery({
    queryKey: ["wo-costing", activeTenant, activeWoId ?? "", activeCompany],
    queryFn: () => bomcadApi.getWorkOrderCosting(activeTenant, activeWoId!, { company: activeCompany }),
    enabled: enabled && Boolean(activeWoId),
    retry: false,
  });

  const costingByWo = useMemo<Record<string, Record<string, unknown> | undefined>>(() => {
    if (!activeWoId) return {};
    return { [activeWoId]: costingQuery.data as Record<string, unknown> | undefined };
  }, [activeWoId, costingQuery.data]);

  const itemsList = useMemo(
    () => ((itemsQuery.data as { items?: Array<{ id: string; data: Record<string, unknown> }> })?.items ?? []),
    [itemsQuery.data],
  );
  const routingsList = useMemo(
    () => ((routingsQuery.data as { items?: Array<{ id: string; version: number; data: Record<string, unknown> }> })?.items ?? []),
    [routingsQuery.data],
  );
  const plantIds = useMemo(() => {
    const rows = (plantsQuery.data as { items?: Array<{ id: string; data?: Record<string, unknown> }> })?.items ?? [];
    return rows.map(r => String(r.data?.plant_id ?? r.id)).filter(Boolean);
  }, [plantsQuery.data]);

  const oeeReport = useMemo(() => {
    const base = oeeQuery.data?.report ?? null;
    if (!base || liveAuth || !wcFilter) return base;
    const wc = base.by_work_center.find(row => row.work_center_id === wcFilter);
    if (!wc) return base;
    return {
      ...base,
      planned_production_minutes: wc.planned_production_minutes,
      run_minutes: wc.run_minutes,
      planned_downtime_minutes: wc.planned_downtime_minutes,
      unplanned_downtime_minutes: wc.unplanned_downtime_minutes,
      good_qty: wc.good_qty,
      scrap_qty: wc.scrap_qty,
      availability_pct: wc.availability_pct,
      performance_pct: wc.performance_pct,
      quality_pct: wc.quality_pct,
      oee_pct: wc.oee_pct,
    };
  }, [oeeQuery.data?.report, liveAuth, wcFilter]);

  return {
    workOrders,
    activeWoId,
    costingByWo,
    catalog: reasonsQuery.data?.catalog ?? STANDARD_REASON_CATALOG,
    itemsList,
    routingsList,
    plantIds,
    stations: stationsQuery.data?.stations ?? [],
    gates: gatesQuery.data?.gates ?? [],
    quarantineIntents: gatesQuery.data?.quarantine_intents ?? [],
    genealogyLinks: genealogyQuery.data?.links ?? [],
    frozenAsBuilt: genealogyQuery.data?.frozen_as_built ?? [],
    oeeReport,
    outboxEvents: outboxQuery.data?.events ?? [],
  };
}
