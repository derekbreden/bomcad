import { bomcadApi } from "../../api/client";
import { triggerBlobDownload } from "../../lib/format";

export interface CounterCredit {
  credit_id: string;
  customer_id: string;
  customer_name: string;
  amount: string;
  available: string;
}

export interface CounterSale {
  returns?: { credit_id: string; date: string; quantity: string }[];
  company: string;
  currency: string;
  part_id: string;
  plant: string;
  storage_location: string;
  lot_id?: string;
  serial_no?: string;
  stock_event_id: string;
  unit: string;
  unit_cost: string;
  total_cost: string;
  payment: "cash" | "card" | "credit";
  credit?: CounterCredit;
  cash_tendered?: string;
  tax_rate: string;
}

type DocumentKind = "invoice" | "credit-memo" | "exchange" | "receipt" | "gift-receipt";

export async function downloadInvoicePdf(tenant: string, invoiceId: string, asOf: string, kind: DocumentKind, company?: string) {
  const result = await bomcadApi.booksOp<{ pdf_base64: string }>(tenant, "books.invoices.pdf", {
    invoice_id: invoiceId, as_of: asOf, company, gift: kind === "gift-receipt",
  });
  if (!result.pdf_base64) throw new Error("No PDF was returned. Try downloading it again.");
  const bytes = Uint8Array.from(atob(result.pdf_base64), c => c.charCodeAt(0));
  triggerBlobDownload(new Blob([bytes], { type: "application/pdf" }), `${kind}-${invoiceId}.pdf`);
}
