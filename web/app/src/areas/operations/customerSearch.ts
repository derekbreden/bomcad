import type { CustomerRecord, QuoteEstimateRecord } from "../../types/domain";

export function customerSearchText(c: Partial<CustomerRecord>) {
  const sites = [c.billing_address, c.shipping_address, ...(c.properties ?? [])];
  return [
    c.id, c.code, c.name, c.email, c.phone, c.phone?.replace(/\D/g, ""), c.customer_tier, c.price_list_id,
    ...sites.flatMap((site) => site ? [site.street, site.city, site.state, site.postal_code] : []),
    ...(c.properties ?? []).map((site) => site.label),
    ...(c.contacts ?? []).flatMap((contact) => [contact.name, contact.email, contact.phone]),
  ].filter(Boolean).join(" ").toLowerCase();
}

export function quoteSearchText(quote: Partial<QuoteEstimateRecord>) {
  return [
    quote.id, quote.title, quote.customer_id, quote.quote_date, quote.notes,
    ...(quote.lines ?? []).flatMap((line) => [line.item_id, line.description, line.configured_sku]),
    ...(quote.qty_options ?? []).map((option) => option.label),
  ].filter(Boolean).join(" ").toLowerCase();
}
