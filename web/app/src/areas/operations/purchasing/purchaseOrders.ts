import { useMemo, useState } from "react";
import { useQuery, useQueryClient, type QueryClient } from "@tanstack/react-query";
import { bomcadApi } from "../../../api/client";
import { inBrowserSample } from "../../../lib/browserSample";
import { formatStatusLabel } from "../../../lib/enumLabels";
import { parseDecimal } from "../../../lib/format";
import { useAppState, useCapabilities } from "../../../state/AppStateContext";
import type { CompanyRecord, PurchaseOrderRecord, StatusTone, VendorRecord } from "../../../types/domain";
import { partNumber, unused } from "../InventoryCount";
import { findSupplier, orderRequest, type OrderDraft } from "./orderDraft";
import { activeRecords, currencyOf, masterRecords, refreshSupply } from "./supplyRecords";

const PREVIEW_ORDERS: PurchaseOrderRecord[] = [
  {
    id: "PO-4418",
    company: "US01",
    plant_id: "US01-01",
    vendor_id: "VEND-TK-01",
    order_date: "2026-05-04",
    expected_date: "2026-05-21",
    currency: "USD",
    status: "issued",
    lines: [
      {
        line_no: 10,
        item_id: "PRT-CVR-402",
        description: "Bearing Seal Cover Plate (304SS Blank)",
        unit_cost: "52.10",
        unit: "ea",
        qty_ordered: "40",
        qty_received: "0",
        item_category: "stock",
        vendor_promise_date: "2026-05-21",
      },
    ],
  },
];

export function formatPoStatus(status?: string): { label: string; badgeClass: string; tone: StatusTone } {
  const s = (status ?? "issued").toLowerCase();
  const label = formatStatusLabel(s);
  if (s === "received" || s === "closed") return { label, badgeClass: "badge-green", tone: "green" };
  if (s === "partially_received") return { label, badgeClass: "badge-amber", tone: "amber" };
  if (s === "cancelled" || s === "canceled") return { label, badgeClass: "badge-red", tone: "red" };
  if (s === "draft") return { label, badgeClass: "badge-neutral", tone: "neutral" };
  return { label: s === "issued" ? "Open" : label, badgeClass: "badge-teal", tone: "teal" };
}

export function isOpenPoStatus(status?: string): boolean {
  const s = (status ?? "issued").trim().toLowerCase();
  return s !== "received" && s !== "closed" && s !== "cancelled" && s !== "canceled";
}

export function sumPoLines(po: PurchaseOrderRecord, basis: "ordered" | "outstanding" = "ordered"): number {
  return (po.lines ?? []).reduce((sum, line) => {
    const ordered = parseDecimal(line.qty_ordered);
    const qty = basis === "ordered" ? ordered : Math.max(0, ordered - parseDecimal(line.qty_received ?? "0"));
    return sum + qty * parseDecimal(line.unit_cost);
  }, 0);
}

/** What this person may do with purchase orders. A preview with no company allows all of it, the sample none. */
export function usePurchasingRights() {
  const { isLiveServerConnected } = useAppState();
  const caps = useCapabilities();
  const allowed = (granted: boolean) => !inBrowserSample && (!isLiveServerConnected || granted);
  return {
    canApprovePo: allowed(caps.can_approve_po),
    canCreateDraftPo: allowed(caps.can_create_draft_po || caps.can_approve_po || caps.can_manage_procurement),
    canPostStock: allowed(caps.can_post_stock),
  };
}

const previewKey = (tenant: string) => ["purchase-orders-preview", tenant];

/** The company's purchase orders; a preview with no company connected keeps its own. */
export function usePurchaseOrders(enabled: boolean) {
  const { activeTenant, isLiveServerConnected, liveAuthenticated } = useAppState();
  const hasRecords = isLiveServerConnected || inBrowserSample;
  const query = useQuery({
    ...masterRecords<PurchaseOrderRecord>(activeTenant, "purchase-orders"),
    enabled: liveAuthenticated && enabled,
    retry: false,
  });
  const preview = useQuery({
    queryKey: previewKey(activeTenant),
    queryFn: () => PREVIEW_ORDERS,
    initialData: PREVIEW_ORDERS,
    staleTime: Infinity,
    enabled: false,
  });
  const orders = useMemo(
    () => (hasRecords ? activeRecords(query.data) : preview.data),
    [hasRecords, query.data, preview.data],
  );
  return { orders, query };
}

/** Changes the preview's purchase orders, which stand in for the server's when no company is connected. */
export function changePreviewOrders(
  client: QueryClient,
  tenant: string,
  change: (orders: PurchaseOrderRecord[]) => PurchaseOrderRecord[],
) {
  client.setQueryData<PurchaseOrderRecord[]>(previewKey(tenant), (orders) => change(orders ?? PREVIEW_ORDERS));
}

/** Sends a draft purchase order to its supplier. */
export function useIssueOrder() {
  const { activeTenant, activeCompany, isLiveServerConnected, pushToast, reportApiError } = useAppState();
  const client = useQueryClient();
  const [issuing, setIssuing] = useState<string | null>(null);
  const issue = async (po: PurchaseOrderRecord) => {
    setIssuing(po.id);
    try {
      if (isLiveServerConnected) {
        await bomcadApi.issuePurchaseOrder(activeTenant, po.id, { company: activeCompany });
        await refreshSupply(client, activeTenant);
      } else {
        changePreviewOrders(client, activeTenant, (orders) =>
          orders.map((order) => (order.id === po.id ? { ...order, status: "issued" } : order)),
        );
      }
      pushToast({
        tone: "ok",
        title: `Issued Purchase Order ${po.id}`,
        detail: "Order is now open and included in planning supply schedules.",
      });
    } catch (err) {
      reportApiError(`Issue ${po.id}`, err);
    } finally {
      setIssuing(null);
    }
  };
  return { issuing, issue };
}

/** Places a written purchase order with procurement, adding its supplier first when the draft
 * names one the company does not have. `suppliers` are the ones the draft was written against. */
export function usePlaceOrder() {
  const { activeTenant, activeCompany, isLiveServerConnected, liveAuthenticated } = useAppState();
  const client = useQueryClient();
  const companies = useQuery({
    ...masterRecords<CompanyRecord>(activeTenant, "companies"),
    enabled: liveAuthenticated,
    retry: false,
  });
  return async (draft: OrderDraft, suppliers: VendorRecord[]): Promise<PurchaseOrderRecord> => {
    const known = draft.supplierId
      ? suppliers.find((s) => s.id === draft.supplierId)
      : findSupplier(suppliers.filter((s) => !s.company || s.company === activeCompany), draft.supplier);
    const functionalCurrency = currencyOf(companies.data, activeCompany);
    const currency = known?.currency?.trim().toUpperCase() || functionalCurrency;
    const name = draft.supplier.trim();
    let vendorId = draft.supplierId || known?.id;
    if (!isLiveServerConnected) {
      const request = orderRequest(draft, vendorId ?? name, activeCompany, currency, functionalCurrency);
      const record: PurchaseOrderRecord = {
        ...request,
        id: request.id ?? `PO-${new Date().getFullYear()}-${String(Date.now()).slice(-4)}`,
        lines: request.lines.map((line) => ({ ...line, qty_received: "0" })),
      };
      changePreviewOrders(client, activeTenant, (orders) => [record, ...orders]);
      return record;
    }
    if (!vendorId) {
      vendorId = unused("V-" + (partNumber(name) || "SUPPLIER"), (code) => suppliers.some((s) => s.id.toLowerCase() === code));
      await bomcadApi.createMaster(activeTenant, "vendors", {
        id: vendorId, company: activeCompany, code: vendorId, name, currency, payment_terms_days: 30,
      });
      await client.invalidateQueries({ queryKey: ["master", activeTenant, "vendors"] });
    }
    const { record } = await bomcadApi.createProcurePurchaseOrder(
      activeTenant, orderRequest(draft, vendorId, activeCompany, currency, functionalCurrency));
    await refreshSupply(client, activeTenant);
    return record;
  };
}
