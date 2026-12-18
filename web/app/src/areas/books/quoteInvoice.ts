import { newGuestSale, type GuestSalesRecord } from "../operations/guest/guestSalesRecord";
import { nonStock } from "../operations/SalesQuoteModel";
import type { CustomerDocument } from "./workspaceSalesCopy";

/** What a quote's invoice needs from it, in the words of either list that shows it. */
export interface QuoteToBill {
  customerName: string;
  title: string;
  notes?: string;
  tax?: string;
  lines: Array<{ description: string; qty: string; unit: string; unit_price: string; item_id?: string;
    is_configured_mto?: boolean; configured_sku?: string | null }>;
  qtyOptions?: unknown[];
  document?: CustomerDocument;
}

/** Work and materials billed straight from the quote: no part the shop makes or stocks. */
export function billsAsService(quote: QuoteToBill, kinds: ReadonlyMap<string, string | undefined>) {
  return !quote.qtyOptions?.length && quote.lines.length > 0 && quote.lines.every(line =>
    !line.is_configured_mto && !line.configured_sku && (!line.item_id || nonStock(kinds.get(line.item_id))));
}

/**
 * The customer's invoice for a quote, ready to review: from the estimate's own copy when it was
 * written with the estimate tool, else from the quote's lines.
 */
export function invoiceForQuote(quote: QuoteToBill, seller: string): GuestSalesRecord {
  const copy = quote.document?.editable_copy;
  if (copy?.kind === "estimate") {
    const record = newGuestSale("invoice", copy);
    return { ...record, draft: { ...record.draft, customer: quote.customerName } };
  }
  const blank = newGuestSale("invoice");
  const address = quote.document?.address;
  return {
    ...blank,
    draft: {
      ...blank.draft,
      seller: quote.document?.seller || seller,
      customer: quote.customerName,
      address: address
        ? { street: [address.street, address.street2].filter(Boolean).join("\n"), city: address.city, state: address.state, postalCode: address.postal_code }
        : blank.draft.address,
      job: quote.title,
      notes: quote.notes ?? "",
      tax: Number(quote.tax ?? 0) ? String(quote.tax) : "",
      lines: quote.lines.map(line => ({
        description: line.description, quantity: line.qty, unitPrice: line.unit_price, unit: line.unit,
      })),
    },
  };
}
