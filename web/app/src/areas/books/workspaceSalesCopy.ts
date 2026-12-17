import type { QueryClient } from "@tanstack/react-query";
import { bomcadApi } from "../../api/client";
import { latestRevision, sameFields, workLimit } from "../../kept/work";
import { zipCode } from "../../lib/postalAddress";
import {
  guestSaleTotals,
  readSalesWork,
  salesReviewProblem,
  type GuestSalesRecord,
} from "../operations/guest/guestSalesRecord";
import { decimal, moneyString } from "./receiptAmounts";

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
 * there when `allowDraft` is set; only a reviewed copy is saved to Books.
 */
export function workspaceSalesCopy(value: unknown, { allowDraft = false }: { allowDraft?: boolean } = {}) {
  if (new TextEncoder().encode(JSON.stringify(value) ?? "").length > workLimit) {
    throw new Error("This estimate is too large to bring into a workspace.");
  }
  const record = readSalesWork(value);
  if (!record) throw new Error("Choose the PDF of an estimate or invoice made with Bomcad.");
  if (needsSalesReview(record)) {
    if (allowDraft) return record;
    throw new Error("Review the latest changes before saving them to Books.");
  }
  const problem = salesReviewProblem(record.draft);
  if (problem) throw new Error(problem);
  if (record.kind === "invoice" && guestSaleTotals(record.draft).total <= 0n) {
    throw new Error("Enter a total above $0 before posting the invoice to Books.");
  }
  return record;
}

export interface WorkspaceSalesCustomer {
  id: string;
  name?: string;
}

export function workspaceSalesRequest(record: GuestSalesRecord, company: string, customer?: WorkspaceSalesCustomer) {
  const fields = record.draft;
  const tax = moneyString(guestSaleTotals(fields).tax ?? 0n, 2);
  const amount = (value: string, digits: number) => {
    const units = decimal(value.trim().replace(/^\./, "0."), digits);
    if (units === null) throw new Error("Check the line quantities and prices.");
    return moneyString(units, digits);
  };
  const [street = "", ...more] = fields.address.street.split("\n");
  const addressed = Object.values(fields.address).some(part => part.trim());
  const payload = {
    company,
    date: fields.date,
    customer_name: customer?.name ?? fields.customer.trim(),
    customer_id: customer?.id ?? "GUEST-" + (record.from ?? record.id),
    lines: fields.lines.map(line => ({
      description: line.description.trim(),
      quantity: amount(line.quantity, 6),
      unit_price: amount(line.unitPrice, 2),
      is_service: true,
    })),
    customer_document: {
      job: fields.job.trim(),
      seller: fields.seller.trim(),
      notes: fields.notes.trim(),
      units: fields.lines.map(line => line.unit),
      ...(addressed && { address: {
        street: street.trim(), ...(more.length && { street2: more.join(", ").trim() }), city: fields.address.city.trim(),
        state: fields.address.state.trim(), postal_code: zipCode(fields.address.postalCode), country_iso2: "US",
      } }),
      editable_copy: record,
    },
  };
  return record.kind === "estimate"
    ? { operation: "books.estimates.create", payload: {
      ...payload, estimate_id: record.id, valid_until: fields.dueDate || undefined, estimated_tax: tax,
    } }
    : { operation: "books.invoices.create", payload: {
      ...payload, invoice_id: record.id, due_date: fields.dueDate || undefined, tax_amount: tax,
      estimate_id: record.from,
    } };
}

export async function saveWorkspaceSale(client: QueryClient, tenant: string, company: string, record: GuestSalesRecord, customer?: WorkspaceSalesCustomer) {
  workspaceSalesCopy(record);
  const { operation, payload } = workspaceSalesRequest(record, company, customer);
  await bomcadApi.booksOp(tenant, operation, payload);
  const keys = record.kind === "invoice"
    ? ["books-invoices", "books-estimates", "statements", "overview", "sales-quotes", "master-quotes"]
    : ["books-estimates", "sales-quotes", "master-quotes"];
  await Promise.all(keys.map(key => client.invalidateQueries({ queryKey: [key, tenant] })));
}
