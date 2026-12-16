import { bomcadApi } from "../../api/client";
import { triggerBlobDownload } from "../../lib/format";

type DocumentKind = "invoice" | "credit-memo" | "exchange" | "receipt" | "gift-receipt";

export async function downloadInvoicePdf(tenant: string, invoiceId: string, asOf: string, kind: DocumentKind, company?: string) {
  const result = await bomcadApi.booksOp<{ pdf_base64: string }>(tenant, "books.invoices.pdf", {
    invoice_id: invoiceId, as_of: asOf, company, gift: kind === "gift-receipt",
  });
  if (!result.pdf_base64) throw new Error("No PDF was returned. Try downloading it again.");
  const bytes = Uint8Array.from(atob(result.pdf_base64), c => c.charCodeAt(0));
  triggerBlobDownload(new Blob([bytes], { type: "application/pdf" }), `${kind}-${invoiceId}.pdf`);
}
