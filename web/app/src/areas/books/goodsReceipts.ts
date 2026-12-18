import { bomcadApi } from "../../api/client";
import { parseDecimal } from "../../lib/format";

/** A delivery received against a purchase order, as procurement records it. */
export interface GoodsReceipt {
  gr_id: string;
  po_id: string;
  company?: string;
  plant: string;
  vendor_id: string;
  receipt_date: string;
  currency?: string;
  delivery_note?: string;
  lines: {
    po_line_no?: number;
    part_id: string;
    quantity_received: string;
    unit: string;
    unit_price?: string;
    extended_value: { amount: string; currency: string };
    lot_id?: string;
    storage_location?: string;
  }[];
}

function withLines(list: GoodsReceipt[]) {
  return Array.isArray(list) ? list.filter((receipt) => receipt.gr_id && receipt.po_id && receipt.lines?.length) : [];
}

/** The goods received that this person may see, the same list for bills and for landed cost. */
export function goodsReceipts(tenant: string) {
  return {
    queryKey: ["books-po-receipts", tenant],
    queryFn: () => bomcadApi.booksOp<GoodsReceipt[]>(tenant, "books.receipts_po.list", {}),
    select: withLines,
    retry: false,
  };
}

export function receiptValue(receipt: GoodsReceipt): { amount: number; currency: string } {
  return {
    amount: receipt.lines.reduce((sum, line) => sum + parseDecimal(line.extended_value.amount), 0),
    currency: receipt.lines[0]?.extended_value.currency ?? receipt.currency ?? "USD",
  };
}

/** Each line as received: the part, then how many and in what unit. */
export function receiptItems(receipt: GoodsReceipt): string[] {
  return receipt.lines.map((line) => `${line.part_id} × ${line.quantity_received} ${line.unit}`);
}
