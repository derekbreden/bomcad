import { parseDecimal, todayIsoDate, validDate } from "../../../lib/format";
import { stockUnit } from "../../../lib/stockUnits";
import type { ItemRecord, VendorRecord } from "../../../types/domain";

export type LineCategory = "stock" | "non_stock" | "service";

/** A part someone means to buy, how many, and what is already known of its price, dates and job. */
export interface StartingLine {
  item_id: string;
  description?: string;
  qty: number;
  unit?: string;
  unit_cost?: string;
  needed_by?: string;
  /** The delivery date the supplier offered. */
  promised?: string;
  /** The work order the part is bought for. */
  work_order_id?: string;
}

/** What a new purchase order starts from: whatever the screen that asked for it already knows. */
export interface PurchaseOrderStart {
  /** The supplier's id. */
  supplier?: string;
  plant?: string;
  status?: "draft" | "issued";
  isSubcontract?: boolean;
  fxRate?: string;
  lines: StartingLine[];
}

export interface DraftLine {
  item_category: LineCategory;
  item_id: string;
  description: string;
  qty_ordered: string;
  unit: string;
  unit_cost: string;
  expense_account: string;
  cost_center: string;
  work_order_id: string;
  vendor_promise_date: string;
}

/** A purchase order as it is written, before it is placed. */
export interface OrderDraft {
  /** Empty for the company's next number. */
  id: string;
  /** The chosen supplier's id; empty while `supplier` names no supplier yet. */
  supplierId: string;
  /** The supplier as shown or typed; a name no supplier has is a new supplier. */
  supplier: string;
  plantId: string;
  status: "draft" | "issued";
  neededBy: string;
  isSubcontract: boolean;
  fxRate: string;
  lines: DraftLine[];
}

export function blankLine(): DraftLine {
  return {
    item_category: "stock",
    item_id: "",
    description: "",
    qty_ordered: "10",
    unit: "ea",
    unit_cost: "",
    expense_account: "6320",
    cost_center: "",
    work_order_id: "",
    vendor_promise_date: "",
  };
}

const priceText = (value: number) => value.toFixed(6).replace(/(\.\d\d\d*?)0+$/, "$1");

/** A known unit price as a field shows it, with two to six decimals; empty when none is known. */
export function shownPrice(cost: string | number | undefined) {
  const value = Number(cost);
  return String(cost ?? "").trim() && Number.isFinite(value) && value > 0 ? priceText(value) : "";
}

const decimalText = /^(\d+\.?\d{0,6}|\.\d{1,6})$/;
export const validPrice = (text: string) => decimalText.test(text.trim());
export const validQuantity = (text: string) => decimalText.test(text.trim()) && Number(text) > 0;
export const validFxRate = validQuantity;

/** The written form of a start: its parts, supplier and plant, needed by the earliest date any part is. */
export function startingDraft(start: PurchaseOrderStart, canApprovePo: boolean): OrderDraft {
  return {
    id: "",
    supplierId: start.supplier ?? "",
    supplier: start.supplier ?? "",
    plantId: start.plant ?? "",
    status: canApprovePo ? (start.status ?? "issued") : "draft",
    neededBy: start.lines.map((line) => line.needed_by).filter(validDate).sort()[0] ?? todayIsoDate(7),
    isSubcontract: Boolean(start.isSubcontract),
    fxRate: start.fxRate ?? "",
    lines: start.lines.length
      ? start.lines.map((line) => ({
          ...blankLine(),
          item_id: line.item_id,
          description: line.description ?? line.item_id,
          qty_ordered: String(line.qty),
          unit: line.unit ? stockUnit(line.unit) ?? line.unit.toLowerCase() : "",
          unit_cost: shownPrice(line.unit_cost),
          work_order_id: line.work_order_id ?? "",
          vendor_promise_date: validDate(line.promised) ? line.promised : "",
        }))
      : [blankLine()],
  };
}

/** The order a handoff of missing parts asks for, or nothing when it names none. */
export function shortageStart(raw: string): PurchaseOrderStart | null {
  try {
    const parsed = JSON.parse(raw) as Array<{
      part_id?: string;
      description?: string;
      shortfall?: string;
      unit?: string;
      required_date?: string;
      plant_id?: string;
    }>;
    if (!Array.isArray(parsed) || parsed.length === 0) return null;
    return {
      plant: parsed.find((part) => part.plant_id)?.plant_id,
      lines: parsed.map((part) => ({
        item_id: String(part.part_id ?? ""),
        description: String(part.description ?? part.part_id ?? ""),
        qty: Math.max(1, parseDecimal(String(part.shortfall ?? "1"))),
        unit: String(part.unit ?? "ea"),
        needed_by: part.required_date,
      })),
    };
  } catch {
    return null;
  }
}

const catalogItem = (items: ItemRecord[], id: string) =>
  items.find((item) => item.id === id || (item.sku && item.sku === id));

/** The supplier a part is usually bought from at the plant, else at any plant. */
export function usualSupplier(item: ItemRecord | undefined, plant?: string) {
  const mrp = item?.plant_mrp ?? {};
  return (plant && mrp[plant]?.preferred_vendor_id?.trim())
    || Object.values(mrp).map((settings) => settings.preferred_vendor_id?.trim()).find(Boolean)
    || undefined;
}

/** The supplier every listed part is usually bought from; none when a part has none or they
 * differ, so one part's usual supplier is never another part's. */
export function sharedSupplier(itemIds: string[], items: ItemRecord[], plant?: string) {
  const usual = new Set(itemIds.map((id) => usualSupplier(catalogItem(items, id), plant)));
  return usual.size === 1 ? [...usual][0] : undefined;
}

/** One purchase order for each supplier the parts are usually bought from, then one for the
 * parts no supplier usually sells. A start that names its supplier stays whole. */
export function ordersBySupplier(start: PurchaseOrderStart, items: ItemRecord[]): PurchaseOrderStart[] {
  if (start.supplier || start.lines.length < 2) return [start];
  const bySupplier = new Map<string | undefined, StartingLine[]>();
  for (const line of start.lines) {
    const supplier = usualSupplier(catalogItem(items, line.item_id), start.plant);
    bySupplier.set(supplier, [...(bySupplier.get(supplier) ?? []), line]);
  }
  const orders = [...bySupplier].map(([supplier, lines]) => ({ ...start, supplier, lines }));
  return [...orders.filter((order) => order.supplier), ...orders.filter((order) => !order.supplier)];
}

export const supplierLabel = (supplier: VendorRecord) => supplier.name || supplier.code || supplier.id;

/** The supplier a typed id, name or code stands for. */
export function findSupplier(suppliers: VendorRecord[], typed: string) {
  const text = typed.trim().toLowerCase();
  if (!text) return undefined;
  return suppliers.find((supplier) => supplier.id.toLowerCase() === text)
    ?? suppliers.find((supplier) => [supplier.name, supplier.code].some((name) => name?.trim().toLowerCase() === text));
}

/** What procurement is asked to record when a draft is placed with this supplier. Lines with no
 * part and no description are left off; a supplier's latest promised date is the expected delivery. */
export function orderRequest(
  draft: OrderDraft,
  vendorId: string,
  company: string,
  currency: string,
  functionalCurrency?: string,
) {
  const lines = draft.lines
    .filter((line) => line.item_id.trim() || line.description.trim())
    .map((line, index) => {
      const expense = line.item_category !== "stock";
      const item = line.item_id.trim() ||
        `${line.item_category === "service" ? "SVC" : "NS"}-${String(index + 1).padStart(2, "0")}`;
      return {
        line_no: (index + 1) * 10,
        item_id: item,
        description: line.description.trim() || item,
        qty_ordered: line.qty_ordered.trim(),
        unit: (line.unit || "ea").toLowerCase(),
        unit_cost: priceText(Number(line.unit_cost)),
        item_category: line.item_category,
        ...(expense && line.expense_account.trim() ? { expense_account: line.expense_account.trim() } : {}),
        ...(expense && line.cost_center.trim() ? { cost_center: line.cost_center.trim() } : {}),
        ...(line.work_order_id.trim() ? { work_order_id: line.work_order_id.trim() } : {}),
        ...(validDate(draft.neededBy) ? { required_date: draft.neededBy } : {}),
        ...(validDate(line.vendor_promise_date) ? { vendor_promise_date: line.vendor_promise_date } : {}),
      };
    });
  const promised = lines.map((line) => line.vendor_promise_date).filter(validDate).sort().pop();
  const expected = promised ?? (validDate(draft.neededBy) ? draft.neededBy : undefined);
  const foreign = Boolean(functionalCurrency && currency.trim().toUpperCase() !== functionalCurrency.trim().toUpperCase());
  const fxRate = foreign && draft.fxRate.trim() ? draft.fxRate.trim() : undefined;
  return {
    ...(draft.id.trim() ? { id: draft.id.trim() } : {}),
    company,
    plant_id: draft.plantId,
    vendor_id: vendorId,
    order_date: todayIsoDate(),
    ...(expected ? { expected_date: expected } : {}),
    ...(validDate(draft.neededBy) ? { required_date: draft.neededBy } : {}),
    currency,
    ...(fxRate ? { fx_rate_to_functional: fxRate } : {}),
    is_subcontract: draft.isSubcontract,
    status: draft.status,
    lines,
  };
}
