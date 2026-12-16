import type { QueryClient } from "@tanstack/react-query";
import { bomcadApi } from "../../api/client";
import { downloadEditableSale } from "../operations/guest/guestSalesCopy";
import {
  guestSaleTotals,
  guestSalesFile,
  parseGuestSalesFile,
  salesFieldsEqual,
  salesReviewProblem,
  type GuestSalesRecord,
} from "../operations/guest/guestSalesRecord";
import { decimal, moneyString } from "./receiptAmounts";

const workingCopyLimit = 1_000_000;

export interface CustomerDocument {
  job: string;
  seller: string;
  notes: string;
  units: string[];
  editable_copy?: { format: string; record: GuestSalesRecord };
}

export function readCustomerDocument(raw: unknown): CustomerDocument | undefined {
  if (!raw || typeof raw !== "object") return;
  const document = raw as Partial<CustomerDocument>;
  if (typeof document.job !== "string" || typeof document.seller !== "string" ||
    typeof document.notes !== "string" || !Array.isArray(document.units)) return;
  return document as CustomerDocument;
}

export function workspaceSalesCopy(source: string) {
  if (new TextEncoder().encode(source).length > workingCopyLimit) {
    throw new Error("This editable copy is too large to bring into a workspace.");
  }
  const record = parseGuestSalesFile(source);
  const reviewed = record.revisions.at(-1);
  if (!reviewed || !salesFieldsEqual(record.draft, reviewed.fields)) {
    throw new Error("Review the latest changes in the browser tool and save its editable copy.");
  }
  const problem = salesReviewProblem(reviewed.fields);
  if (problem) throw new Error(problem);
  if (record.kind === "invoice" && guestSaleTotals(reviewed.fields).total <= 0n) {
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
    if (units === null) throw new Error("Check the line quantities and prices in the editable copy.");
    return moneyString(units, digits);
  };
  const payload = {
    company,
    date: fields.date,
    customer_name: customer?.name ?? fields.customer.trim(),
    customer_id: customer?.id ?? "GUEST-" + (record.sourceEstimate ?? record.id),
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
      editable_copy: JSON.parse(guestSalesFile(record)),
    },
  };
  return record.kind === "estimate"
    ? { operation: "books.estimates.create", payload: {
      ...payload, estimate_id: record.id, valid_until: fields.dueDate || undefined, estimated_tax: tax,
    } }
    : { operation: "books.invoices.create", payload: {
      ...payload, invoice_id: record.id, due_date: fields.dueDate || undefined, tax_amount: tax,
      estimate_id: record.sourceEstimate,
    } };
}

export function downloadWorkspaceSalesCopy(document: CustomerDocument) {
  if (document.editable_copy) downloadEditableSale(document.editable_copy.record);
}

export async function saveWorkspaceSale(client: QueryClient, tenant: string, company: string, record: GuestSalesRecord, customer?: WorkspaceSalesCustomer) {
  workspaceSalesCopy(guestSalesFile(record));
  const { operation, payload } = workspaceSalesRequest(record, company, customer);
  await bomcadApi.booksOp(tenant, operation, payload);
  const keys = record.kind === "invoice"
    ? ["books-invoices", "books-estimates", "statements", "overview", "sales-quotes", "master-quotes"]
    : ["books-estimates", "sales-quotes", "master-quotes"];
  await Promise.all(keys.map(key => client.invalidateQueries({ queryKey: [key, tenant] })));
}
