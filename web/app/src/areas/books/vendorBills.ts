import { bomcadApi } from "../../api/client";
import type { DemoVendorBill } from "../../data/demoWorkspace";

export interface RichBillRow extends DemoVendorBill {
  internalId?: string;
  description?: string;
  vendorId?: string;
  currency?: string;
  fxRateToFunctional?: string;
  functionalAmount?: string;
  openFunctionalAmount?: string;
  openAmount: string;
  form1099Type?: string;
  lineAccounts?: string[];
  attachmentId?: string;
  /** The goods received this bill pays for. */
  receiptId?: string;
}

export function vendorBillQuery(tenant: string, viewer: string | undefined, day: string) {
  return {
    queryKey: ["books-bills", tenant, day, viewer],
    queryFn: () => bomcadApi.booksOp<unknown>(tenant, "books.bills.list", { as_of: day }),
    retry: false,
  };
}

export function extractLiveBills(raw: unknown): RichBillRow[] | null {
  const bills = Array.isArray(raw) ? raw : (raw as { bills?: unknown } | null)?.bills;
  const list = Array.isArray(bills) ? bills as Record<string, unknown>[] : null;
  if (!list) return null;
  return list.map((b, idx) => {
    const st = String(b.status ?? "open").toLowerCase();
    const amount = String(b.amount ?? "0.00");
    const lineAccounts = Array.isArray(b.lines)
      ? (b.lines as Array<Record<string, unknown>>).map((l) => String(l.account_code ?? l.account ?? "").trim()).filter(Boolean)
      : undefined;
    return {
      id: String(b.bill_id ?? b.internal_bill_id ?? `BILL-${idx + 1}`),
      internalId: typeof b.internal_bill_id === "string" ? b.internal_bill_id : undefined,
      description: typeof b.description === "string" ? b.description : undefined,
      vendorId: typeof b.vendor_id === "string" ? b.vendor_id : undefined,
      currency: typeof b.currency === "string" && b.currency ? b.currency : undefined,
      fxRateToFunctional:
        typeof b.fx_rate_to_functional === "string" && b.fx_rate_to_functional
          ? b.fx_rate_to_functional
          : undefined,
      functionalAmount:
        typeof b.functional_amount === "string" && b.functional_amount
          ? b.functional_amount
          : undefined,
      openFunctionalAmount:
        typeof b.open_functional_amount === "string" && b.open_functional_amount
          ? b.open_functional_amount
          : undefined,
      vendor: String(b.vendor_name ?? b.vendor_id ?? "Vendor"),
      billDate: String(b.date ?? ""),
      dueDate: String(b.due_date ?? ""),
      amount,
      openAmount: String(b.open_amount ?? (st === "paid" ? "0.00" : amount)),
      status: st === "paid" ? "Paid" : "Open",
      poRef: String(b.printed_reference || b.po_id || "—"),
      category: String(b.offset_account ?? "5000"),
      is1099: Boolean(b.is_1099 ?? false),
      form1099Type: typeof b.form_1099_type === "string" ? b.form_1099_type : undefined,
      lineAccounts,
      attachmentId: typeof b.attachment_id === "string" ? b.attachment_id : undefined,
      receiptId: typeof b.receipt_id === "string" && b.receipt_id ? b.receipt_id : undefined,
    };
  });
}

export function billVendorKey(b: RichBillRow): string {
  return (b.vendorId?.trim() || b.vendor.trim()).toLowerCase();
}

/** The reference a bill is known by: the vendor's printed number when there is one. */
export function billReference(bill: RichBillRow): string {
  return bill.poRef && bill.poRef !== "—" ? bill.poRef : bill.id;
}

export function billKey(bill: RichBillRow) {
  return bill.internalId || JSON.stringify([billVendorKey(bill), bill.id]);
}

export function billSearchText(bill: RichBillRow) {
  return [bill.vendor, bill.vendorId, bill.id, bill.poRef, bill.description].join(" ");
}

export function billStatus(bill: RichBillRow, day: string) {
  if (bill.status === "Paid") return "Paid";
  return bill.dueDate && bill.dueDate < day ? "Past due" : "Open";
}
