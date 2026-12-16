import { bomcadApi } from "../../api/client";
import { inBrowserSample } from "../../lib/browserSample";
import type { ItemRecord } from "../../types/domain";
import type { StockPositionRow } from "./InventoryRemnantsView";

export async function itemCatalog(tenant: string, company: string, includeArchived = false) {
  const page = (offset: number) => bomcadApi.listMaster<ItemRecord & Record<string, unknown>>(tenant, "items", {
    company, include_archived: includeArchived, offset, limit: 1000,
  });
  const first = await page(0);
  const items = [...(first.items ?? [])];
  const ids = new Set(items.map(item => item.id));
  let offset = items.length;
  while (offset < first.total) {
    const next = await page(offset);
    const previous = ids.size;
    for (const item of next.items) {
      if (!ids.has(item.id)) items.push(item);
      ids.add(item.id);
    }
    if (ids.size === previous) throw new Error("Couldn’t load the rest of the item catalog.");
    offset += next.items.length;
  }
  const catalog = items
    .filter(item => !item.data.company || item.data.company === company)
    .map(item => ({ ...item, archived: item.archived || ("status" in item && item.status === "archived") }));
  return { items: catalog, total: catalog.length };
}

export function shelfQueries(tenant: string, company: string, viewer?: string) {
  const scope = inBrowserSample ? [] : [company, viewer];
  return {
    items: {
      queryKey: ["master", tenant, "items", ...scope],
      queryFn: () => itemCatalog(tenant, company),
    },
    ledger: {
      queryKey: ["ledger-stock", tenant, ...scope],
      queryFn: () => bomcadApi.getStockLedger(tenant, { company }),
    },
    supply: {
      queryKey: ["ops-multi-plant-stock", tenant, company, ...(inBrowserSample ? [] : [viewer])],
      queryFn: () => bomcadApi.getMultiPlantStock(tenant, { company }),
    },
  };
}

type StockBucketCode = StockPositionRow["bucket"];

export function normalizeBucket(raw: unknown): { bucket: StockBucketCode; qualifier?: string } {
  const mapKindString = (rawKind: string, qualifier?: string): { bucket: StockBucketCode; qualifier?: string } => {
    const norm = rawKind.trim().toLowerCase().replace(/[\s-]+/g, "_");
    if (norm === "unrestricted") return { bucket: "Unrestricted" };
    if (norm === "quality_inspection" || norm === "qualityinspection" || norm === "qi") {
      return { bucket: "QualityInspection", qualifier };
    }
    if (norm === "quarantine") return { bucket: "Quarantine", qualifier };
    if (norm === "blocked") return { bucket: "Blocked", qualifier };
    if (norm === "project_q_stock" || norm === "projectqstock" || norm.startsWith("project_q_stock:")) {
      const q = qualifier ?? (rawKind.includes(":") ? rawKind.split(":").slice(1).join(":") : undefined);
      return { bucket: "ProjectQStock", qualifier: q };
    }
    if (
      norm === "sales_order_e_stock" ||
      norm === "salesorderestock" ||
      norm === "sales_order_e" ||
      norm.startsWith("sales_order_e:")
    ) {
      const q = qualifier ?? (rawKind.includes(":") ? rawKind.split(":").slice(1).join(":") : undefined);
      return { bucket: "SalesOrderEStock", qualifier: q };
    }
    if (norm === "at_subcontractor" || norm === "atsubcontractor" || norm.startsWith("at_subcontractor:")) {
      const q = qualifier ?? (rawKind.includes(":") ? rawKind.split(":").slice(1).join(":") : undefined);
      return { bucket: "AtSubcontractor", qualifier: q };
    }
    if (norm === "in_transit" || norm === "intransit") return { bucket: "InTransit", qualifier };
    if (
      norm === "vendor_consignment_k_stock" ||
      norm === "vendorconsignmentkstock" ||
      norm === "consignment_k_stock" ||
      norm.startsWith("vendor_consignment_k:")
    ) {
      const q = qualifier ?? (rawKind.includes(":") ? rawKind.split(":").slice(1).join(":") : undefined);
      return { bucket: "VendorConsignmentKStock", qualifier: q };
    }
    if (norm === "customer_returns" || norm === "customerreturns") {
      return { bucket: "CustomerReturns", qualifier };
    }
    return { bucket: "Unknown", qualifier: rawKind };
  };

  if (typeof raw === "string") return mapKindString(raw);
  if (raw && typeof raw === "object") {
    const obj = raw as Record<string, unknown>;
    if (typeof obj.kind === "string") {
      const qualifier =
        typeof obj.wbs_id === "string"
          ? obj.wbs_id
          : typeof obj.vendor_id === "string"
            ? obj.vendor_id
            : typeof obj.sales_order_id === "string"
              ? obj.sales_order_id
              : undefined;
      return mapKindString(obj.kind, qualifier);
    }
    const keys = Object.keys(obj);
    if (keys.length === 1) {
      const variant = keys[0];
      const inner = obj[variant];
      let qualifier: string | undefined;
      if (typeof inner === "string") qualifier = inner;
      else if (inner && typeof inner === "object") {
        const innerObj = inner as Record<string, unknown>;
        if (typeof innerObj.wbs_id === "string") qualifier = innerObj.wbs_id;
        else if (typeof innerObj.vendor_id === "string") qualifier = innerObj.vendor_id;
        else if (typeof innerObj.sales_order_id === "string") qualifier = innerObj.sales_order_id;
      }
      return mapKindString(variant, qualifier);
    }
  }
  return { bucket: "Unknown" };
}

export function extractLiveStock(raw: Record<string, unknown> | undefined): StockPositionRow[] | null {
  if (!raw || typeof raw !== "object" || !Array.isArray(raw.positions)) return null;
  return (raw.positions as Array<Record<string, unknown>>).map((pos, idx) => {
    const decoded = normalizeBucket(pos.bucket);
    return {
      id: `${String(pos.part_id ?? idx)}-${String(pos.plant ?? "")}-${String(pos.storage_location ?? "")}-${decoded.bucket}-${idx}`,
      partId: String(pos.part_id ?? ""),
      plant: String(pos.plant ?? ""),
      storageLocation: String(pos.storage_location ?? "MAIN"),
      bucket: decoded.bucket,
      bucketQualifier: decoded.qualifier,
      lotId: String(pos.lot_id ?? ""),
      serialNo: pos.serial_no ? String(pos.serial_no) : undefined,
      onHand: String(pos.on_hand ?? "0"),
      reserved: String(pos.reserved ?? "0"),
      available: String(pos.available ?? pos.on_hand ?? "0"),
      unit: String(pos.base_unit ?? "ea"),
      unitCost: String(pos.unit_cost ?? "0.00"),
      totalValue: String(pos.total_value ?? "0.00"),
    };
  });
}
