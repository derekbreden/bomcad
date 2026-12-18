import { stockUnit, unitOptions } from "../../lib/stockUnits";
import type { CustomerRecord, ItemRecord, QuoteLineRecord } from "../../types/domain";
import type { CustomerDocument } from "../books/workspaceSalesCopy";

export type QuoteStart = "change" | "blank" | "sheet" | "inquiry" | "design" | "tiers";
export type QuoteSeed = { customerId: string; title: string };
export const estimateRequestKind = "estimate_request";

export function estimateRequestsKey(tenant: string, company: string) {
  return ["crm-follow-ups", tenant, company, "estimates"];
}

export type SalesCustomer = Pick<CustomerRecord, "id" | "name" | "email" | "payment_terms_days">;
export type SalesItem = Partial<Pick<ItemRecord, "kind">> & Pick<ItemRecord, "id" | "sku" | "name" | "base_unit" | "default_sell_price" | "standard_unit_cost_6dp" | "cad_file" | "cad_part_id">;

export interface UnifiedQuoteRow {
  id: string;
  /** Revisions keep the quote's number and count up from 1. */
  revision: number;
  customerId: string;
  customerName: string;
  title: string;
  date: string;
  validUntil?: string;
  mode: "standard_lines" | "mutually_exclusive_qty_breaks";
  status: string;
  totalDisplay: string;
  convertedSoId?: string;
  /** The invoice that billed the quote's service work. */
  invoiceId?: string;
  customerPo?: string;
  sentByMe?: boolean;
  qtyOptions: Array<{ qty: string; unitPrice: string; setupFee: string; totalPrice: string; label?: string; leadDays?: number; selected?: boolean; batch?: QuoteLineRecord }>;
  lines: Array<{
    line_no: number;
    item_id?: string;
    description: string;
    qty: string;
    unit: string;
    unit_price: string;
    line_total?: string;
    configuration_json?: Record<string, unknown> | null;
    configured_sku?: string | null;
    configured_file_id?: string | null;
    is_configured_mto?: boolean;
    configured_bom_json?: Record<string, unknown> | null;
    configured_routing_json?: Record<string, unknown> | null;
  }>;
  notes?: string;
  currency?: string;
  tax?: string;
  paymentDays?: number;
  offerKey?: string;
  seller?: string;
  customerDocument?: CustomerDocument;
  printableJob?: string;
  customerRequest?: string;
  buyerNote?: string;
}

export const VALID_UNITS = unitOptions.map(option => option.value);

export function normalizeOrderUnit(raw?: string | null): string {
  return stockUnit(raw || "") ?? "ea";
}

export function nonStock(kind?: string) {
  return kind === "service" || kind === "non_inventory";
}

export function serviceVisitId(line: {configuration_json?: Record<string, unknown> | null}) {
  const id = line.configuration_json?.service_visit_id;
  return typeof id === "string" && id.trim() ? id : undefined;
}
