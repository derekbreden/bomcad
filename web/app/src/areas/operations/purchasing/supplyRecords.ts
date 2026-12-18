import { useMemo } from "react";
import { useQuery, type QueryClient } from "@tanstack/react-query";
import { bomcadApi } from "../../../api/client";
import { DEMO_ENGINEERING_PARTS } from "../../../data/demoWorkspace";
import { isHanaSandboxTenant } from "../../../data/hanaSandboxData";
import { inBrowserSample } from "../../../lib/browserSample";
import { getProfileConfig } from "../../../lib/profiles";
import { useAppState } from "../../../state/AppStateContext";
import type {
  CompanyRecord,
  ItemRecord,
  MasterEntitySlug,
  PlantRecord,
  VendorRecord,
  WorkOrderRecord,
} from "../../../types/domain";

export interface MasterList<T> {
  items: Array<{ id: string; version: number; archived: boolean; data: T }>;
  total: number;
}

/** One kind of master record, read the same way on every screen so they all share one copy. */
export function masterRecords<T>(tenant: string, kind: MasterEntitySlug) {
  return {
    queryKey: ["master", tenant, kind],
    queryFn: () => bomcadApi.listMaster<T>(tenant, kind, { include_archived: false }),
  };
}

export function activeRecords<T>(list: { items: Array<{ archived: boolean; data: T }> } | undefined): T[] {
  return (list?.items ?? []).filter((entry) => !entry.archived).map((entry) => entry.data);
}

const PREVIEW_SUPPLIERS: VendorRecord[] = [
  { id: "VEND-TK-01", company: "US01", code: "TK-METAL", name: "OnlineMetals / ThyssenKrupp", currency: "USD" },
  { id: "VEND-ANO-02", company: "US01", code: "MW-ANO", name: "Midwest Anodize & Plating LLC", currency: "USD" },
];

/** The company's suppliers and their names, and whether they are still loading; a preview with no
 * company connected shows its own. */
export function useSuppliers(enabled: boolean) {
  const { activeTenant, isLiveServerConnected, liveAuthenticated } = useAppState();
  const query = useQuery({
    ...masterRecords<VendorRecord>(activeTenant, "vendors"),
    enabled: liveAuthenticated && enabled,
    retry: false,
  });
  const hasRecords = isLiveServerConnected || inBrowserSample;
  return useMemo(() => {
    const suppliers = hasRecords ? activeRecords(query.data) : PREVIEW_SUPPLIERS;
    const names = new Map(suppliers.map((vendor) => [vendor.id, vendor.name || vendor.code || vendor.id]));
    return { suppliers, supplierName: (id: string) => names.get(id) ?? id, loading: query.isLoading };
  }, [hasRecords, query.data, query.isLoading]);
}

export function plantList(list: MasterList<PlantRecord> | undefined, hasRecords: boolean, company: string): PlantRecord[] {
  const plants: PlantRecord[] = hasRecords
    ? activeRecords(list)
    : [{
        plant_id: "US01-01",
        company,
        name: "Main Shop",
        country_iso2: "US",
        timezone: "America/Chicago",
        calendar_code: "US_STD",
      }];
  return [...plants].sort((a, b) =>
    String(a.plant_id ?? "").localeCompare(String(b.plant_id ?? ""), undefined, { numeric: true, sensitivity: "base" }),
  );
}

export function catalogItems(
  catalog: { items: Array<{ archived: boolean; data: ItemRecord }> } | undefined,
  hasRecords: boolean,
  company: string,
): ItemRecord[] {
  if (hasRecords) return activeRecords(catalog);
  return DEMO_ENGINEERING_PARTS.map((p) => ({
    id: p.id,
    company,
    sku: p.id,
    name: p.name,
    kind: p.category === "Purchased" ? "purchased" : "manufactured",
    base_unit: "ea",
    standard_unit_cost_6dp: p.unitCost,
    default_sell_price: p.unitCost,
    plant_mrp: {
      "US01-01": {
        reorder_point: p.id === "PRT-CVR-402" ? "12" : p.id === "PRT-SHF-405" ? "8" : "5",
        safety_stock: "5",
      },
    },
  }));
}

export function isOpenWorkOrderStatus(status?: string): boolean {
  const s = String(status ?? "planned").trim().toLowerCase();
  return s !== "completed" && s !== "closed" && s !== "cancelled" && s !== "canceled";
}

export function openWorkOrderList(
  list: MasterList<WorkOrderRecord> | undefined,
  hasRecords: boolean,
  company: string,
  plant: string,
): WorkOrderRecord[] {
  if (!hasRecords) {
    return [{
      id: "WO-8821",
      company,
      plant_id: plant,
      item_id: "PRT-MNT-401",
      revision: "C",
      qty_ordered: "12",
      start_date: "2026-05-12",
      due_date: "2026-05-18",
      status: "in_progress",
    }];
  }
  return activeRecords(list).filter((order) => isOpenWorkOrderStatus(order.status));
}

export function currencyOf(list: MasterList<CompanyRecord> | undefined, company: string): string {
  const companies = activeRecords(list);
  const matched = companies.find((c) => c.company_code === company) ?? companies[0];
  return matched?.base_currency?.trim().toUpperCase() || "USD";
}

/** Whether this company reads Purchasing in SAP's terms: a HANA sandbox, or its offline preview. */
export function useSapTerms(): boolean {
  const { activeTenant, activeTenantProfile, hanaMeta, isLiveServerConnected } = useAppState();
  return getProfileConfig(activeTenantProfile, {
    isLive: isLiveServerConnected,
    hasHanaSandbox: hanaMeta.active,
    isOfflineHanaTenant: isHanaSandboxTenant(activeTenant),
  }).showHanaTabs;
}

/** Everything that buying, receiving or moving stock can change, wherever a screen shows it. */
export function refreshSupply(client: QueryClient, tenant: string) {
  const keys = [
    ["ops-work-orders", tenant],
    ["wo-availability", tenant],
    ["ledger-stock", tenant],
    ["ledger-movements", tenant],
    ["ledger-reconcile", tenant],
    ["ledger-remnants", tenant],
    ["ops-multi-plant-stock", tenant],
    ["sales-order-diagnostics", tenant],
    ["sales-orders-readiness", tenant],
    ["ops-transfers", tenant],
    ["master", tenant, "purchase-orders"],
    ["master", tenant, "requisitions"],
    ["master", tenant, "vendors"],
    ["master", tenant, "items"],
    ["procure-buyer-queue", tenant],
    ["procure-otv-requests", tenant],
    ["procure-non-stock-trace", tenant],
    ["mrp-md04", tenant],
    ["mrp-md07", tenant],
    ["mrp-cm25", tenant],
    ["books-po-receipts", tenant],
    ["statements", tenant],
    ["overview", tenant],
  ];
  return Promise.all(keys.map((queryKey) => client.invalidateQueries({ queryKey }))).then(() => undefined);
}
