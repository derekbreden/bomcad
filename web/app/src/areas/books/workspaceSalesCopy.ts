import type { QueryClient } from "@tanstack/react-query";
import { bomcadApi } from "../../api/client";
import { latestRevision, sameFields, workLimit } from "../../kept/work";
import { zipCode } from "../../lib/postalAddress";
import { stockUnit } from "../../lib/stockUnits";
import {
  guestSaleTotals,
  readSalesWork,
  salesReviewProblem,
  type GuestSalesFields,
  type GuestSalesLine,
  type GuestSalesRecord,
} from "../operations/guest/guestSalesRecord";
import { extractMasterContacts, newContactId } from "./components/ContactsBookPanel";
import { contactKey, personKey } from "./customerMatch";
import { decimal, lineMinorUnits, moneyString } from "./receiptAmounts";

export interface CustomerDocument {
  job: string;
  seller: string;
  notes: string;
  units: string[];
  /** Where the customer gets mail, as the estimate or invoice was addressed. */
  address?: { street: string; street2?: string; city: string; state: string; postal_code: string; country_iso2: string };
  /** The estimate or invoice as the person kept it, the same record its PDF and link carry. */
  editable_copy?: GuestSalesRecord;
}

export function readCustomerDocument(raw: unknown): CustomerDocument | undefined {
  if (!raw || typeof raw !== "object") return;
  const document = raw as Partial<CustomerDocument>;
  if (typeof document.job !== "string" || typeof document.seller !== "string" ||
    typeof document.notes !== "string" || !Array.isArray(document.units)) return;
  const { editable_copy, ...rest } = document as CustomerDocument;
  const copy = readSalesWork(editable_copy);
  return copy ? { ...rest, editable_copy: copy } : rest;
}

/** Whether the draft has changes the latest revision doesn't hold yet. */
export function needsSalesReview(record: GuestSalesRecord) {
  const review = latestRevision(record);
  return !review || !sameFields(record.draft, review.fields);
}

/**
 * The estimate or invoice to bring into a workspace, checked. A draft is brought in to finish
 * there when `allowDraft` is set; only a reviewed copy is saved.
 */
export function workspaceSalesCopy(value: unknown, { allowDraft = false }: { allowDraft?: boolean } = {}) {
  if (new TextEncoder().encode(JSON.stringify(value) ?? "").length > workLimit) {
    throw new Error("This estimate is too large to bring into a workspace.");
  }
  const record = readSalesWork(value);
  if (!record) throw new Error("Choose the PDF of an estimate or invoice made with Bomcad.");
  if (needsSalesReview(record)) {
    if (allowDraft) return record;
    throw new Error("Review the latest changes before saving them to the workspace.");
  }
  const problem = salesReviewProblem(record.draft);
  if (problem) throw new Error(problem);
  if (record.kind === "invoice" && guestSaleTotals(record.draft).total <= 0n) {
    throw new Error("Enter a total above $0 before posting the invoice.");
  }
  return record;
}

export interface WorkspaceSalesCustomer {
  id: string;
  name?: string;
}

/** A company item the line names, by its name, ID, or SKU, sold in the same unit. */
export interface CatalogItem {
  id: string;
  sku?: string;
  name: string;
  kind?: string;
  base_unit?: string;
}

export function catalogMatch(line: GuestSalesLine, items: readonly CatalogItem[]) {
  const named = line.description.trim().toLowerCase();
  const firstToken = named.split(/[^a-z0-9_-]+/).find(Boolean) ?? "";
  return items.find(item => {
    if (stockUnit(item.base_unit ?? "ea") !== stockUnit(line.unit)) return false;
    const labels = [item.name, item.sku, item.id]
      .map(label => label?.trim().toLowerCase())
      .filter((label): label is string => Boolean(label));
    if (labels.some(label => label === named)) return true;
    const codeLabels = [item.sku, item.id]
      .map(label => label?.trim().toLowerCase())
      .filter((label): label is string => Boolean(label));
    return Boolean(firstToken && codeLabels.some(code => code === firstToken));
  });
}

function amount(value: string, digits: number) {
  const units = decimal(value.trim().replace(/^\./, "0."), digits);
  if (units === null) throw new Error("Check the line quantities and prices.");
  return moneyString(units, digits);
}

/** Where the copy is mailed, or nothing when it names no address. */
function mailingAddress({ address }: GuestSalesFields) {
  if (!Object.values(address).some(part => part.trim())) return;
  const [street = "", ...more] = address.street.split("\n");
  return {
    street: street.trim(), ...(more.length && { street2: more.join(", ").trim() }), city: address.city.trim(),
    state: address.state.trim(), postal_code: zipCode(address.postalCode), country_iso2: "US",
  };
}

function customerDocument(record: GuestSalesRecord) {
  const fields = record.draft;
  const address = mailingAddress(fields);
  return {
    job: fields.job.trim(),
    seller: fields.seller.trim(),
    notes: fields.notes.trim(),
    units: fields.lines.map(line => line.unit),
    ...(address && { address }),
    editable_copy: record,
  };
}

const tax = (fields: GuestSalesFields) => moneyString(guestSaleTotals(fields).tax ?? 0n, 2);

/** An arriving estimate as a quote: its own number, real customer, catalog parts where the lines name them. */
export function estimateQuoteRequest(record: GuestSalesRecord, company: string, customerId: string, items: readonly CatalogItem[] = []) {
  const fields = record.draft;
  return {
    id: record.id, company, customer_id: customerId, title: fields.job.trim(),
    quote_date: fields.date, valid_until: fields.dueDate || undefined,
    notes: fields.notes.trim() || undefined, tax_amount: tax(fields), mode: "standard_lines",
    lines: fields.lines.map((line, index) => ({
      line_no: index + 1,
      item_id: catalogMatch(line, items)?.id,
      description: line.description.trim(),
      qty: amount(line.quantity, 6).replace(/\.0*$|(\.\d*?)0+$/, "$1"),
      unit: line.unit,
      unit_price: amount(line.unitPrice, 2),
      line_total: moneyString(lineMinorUnits(line.quantity.trim(), line.unitPrice.trim(), 2) ?? 0n, 2),
    })),
    customer_document: customerDocument(record),
  };
}

/** The invoice's own copy, billed from the quote it came from. */
export function quoteInvoiceRequest(record: GuestSalesRecord, company: string) {
  const fields = record.draft;
  return {
    company, invoice_id: record.id, date: fields.date, due_date: fields.dueDate || undefined,
    tax_amount: tax(fields),
    lines: fields.lines.map(line => ({
      description: line.description.trim(), quantity: amount(line.quantity, 6), unit_price: amount(line.unitPrice, 2),
    })),
    customer_document: customerDocument(record),
  };
}

/** An invoice no quote in the workspace bills: posted to open balances on its own. */
export function invoiceRequest(
  record: GuestSalesRecord,
  company: string,
  customer: WorkspaceSalesCustomer,
  items: readonly CatalogItem[] = [],
) {
  const fields = record.draft;
  return {
    company, invoice_id: record.id, date: fields.date, due_date: fields.dueDate || undefined,
    customer_id: customer.id, customer_name: customer.name ?? fields.customer.trim(),
    tax_amount: tax(fields), estimate_id: record.from,
    lines: fields.lines.map(line => {
      const matched = catalogMatch(line, items);
      const isStocked = Boolean(matched && matched.kind !== "service");
      return {
        ...(matched && { part_id: matched.id }),
        description: line.description.trim(),
        quantity: amount(line.quantity, 6),
        unit_price: amount(line.unitPrice, 2),
        is_service: !isStocked,
      };
    }),
    customer_document: customerDocument(record),
  };
}

/** The customer the copy names: the one chosen, else the same name at the same address, else a new customer. */
async function realCustomer(tenant: string, company: string, fields: GuestSalesFields, chosen?: WorkspaceSalesCustomer) {
  if (chosen) return chosen;
  const contacts = extractMasterContacts(await bomcadApi.listMaster(tenant, "customers", { company, limit: 500 }));
  const same = contacts.filter(contact => contactKey(contact) === personKey(fields.customer, fields.address));
  if (same.length === 1) return { id: same[0].id, name: same[0].name };
  const id = newContactId("customers", fields.customer, contacts.map(contact => contact.id));
  const address = mailingAddress(fields);
  await bomcadApi.createMaster(tenant, "customers", {
    id, company, code: id, name: fields.customer.trim(),
    ...(address && { billing_address: { ...address, state: address.state.toUpperCase() } }),
  });
  return { id, name: fields.customer.trim() };
}

/**
 * Saves a reviewed estimate as a quote, or posts a reviewed invoice: through the quote it bills
 * when there is one, else to open balances.
 */
export async function saveWorkspaceSale(client: QueryClient, tenant: string, company: string, record: GuestSalesRecord,
  { customer, items, quote }: { customer?: WorkspaceSalesCustomer; items?: readonly CatalogItem[]; quote?: string } = {}) {
  workspaceSalesCopy(record);
  if (record.kind === "estimate") {
    const buyer = await realCustomer(tenant, company, record.draft, customer);
    await bomcadApi.createSalesQuote(tenant, estimateQuoteRequest(record, company, buyer.id, items));
  } else if (quote) {
    await bomcadApi.invoiceSalesQuote(tenant, quote, quoteInvoiceRequest(record, company));
  } else {
    await bomcadApi.booksOp(
      tenant,
      "books.invoices.create",
      invoiceRequest(record, company, await realCustomer(tenant, company, record.draft, customer), items),
    );
  }
  const keys = record.kind === "invoice"
    ? ["books-invoices", "statements", "overview", "sales-quotes", "master-contacts"]
    : ["sales-quotes", "master-contacts"];
  await Promise.all(keys.map(key => client.invalidateQueries({ queryKey: [key, tenant] })));
}
