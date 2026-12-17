import { formatMoney, todayIsoDate } from "../../../lib/format";
import { blankAddress, type PostalAddress } from "../../../lib/postalAddress";
import { stockUnit } from "../../../lib/stockUnits";
import { declareKind, latestRevision, newWork, readWork, reviseWork, sameFields, type KeptWork, type WorkRevision } from "../../../kept/work";
import { decimal, lineMinorUnits, moneyString } from "../../books/receiptAmounts";

export type GuestSalesKind = "estimate" | "invoice";

export interface GuestSalesLine {
  description: string;
  quantity: string;
  unitPrice: string;
  unit: string;
}

export interface GuestSalesFields {
  seller: string;
  customer: string;
  /** Where the customer gets mail; blank parts when the estimate isn't mailed. */
  address: PostalAddress;
  job: string;
  date: string;
  dueDate: string;
  notes: string;
  tax: string;
  lines: GuestSalesLine[];
}

export function recordView(record: GuestSalesRecord): number | "edit" {
  const latest = latestRevision(record);
  return latest && sameFields(latest.fields, record.draft) ? latest.revision : "edit";
}

export type GuestSalesRevision = WorkRevision<GuestSalesFields>;
export type GuestSalesRecord = KeptWork<GuestSalesFields>;

export function emptySalesLine(): GuestSalesLine {
  return { description: "", quantity: "1", unit: "ea", unitPrice: "" };
}

const cleanDecimal = (input: string) => input.trim().replace(/^\.(?=\d)/, "0.");

export function guestLineAmount(line: GuestSalesLine) {
  const amount = lineMinorUnits(cleanDecimal(line.quantity), cleanDecimal(line.unitPrice), 2);
  return line.description.trim() && amount !== null ? amount : null;
}

export function guestSaleTotals(fields: GuestSalesFields) {
  const amounts = fields.lines.map(guestLineAmount);
  const subtotal = amounts.reduce<bigint>((sum, amount) => sum + (amount ?? 0n), 0n);
  const tax = decimal(cleanDecimal(fields.tax) || "0", 2);
  return { amounts, subtotal, tax, total: subtotal + (tax ?? 0n), complete: amounts.every(amount => amount !== null) };
}

export function formatSalesAmount(amount: bigint): string {
  return formatMoney(moneyString(amount, 2));
}

function isDate(value: string) {
  if (!/^\d{4}-\d{2}-\d{2}$/.test(value)) return false;
  const date = new Date(value + "T00:00:00Z");
  return Number.isFinite(date.valueOf()) && date.toISOString().slice(0, 10) === value;
}

export function salesReviewProblem(fields: GuestSalesFields) {
  if (!fields.customer.trim()) return "Enter the customer’s name.";
  if (!fields.job.trim()) return "Enter a job name.";
  if (!fields.lines.length) return "Add work or materials.";
  return salesTermsProblem(fields);
}

/** The seller, terms and any charges common to one or more jobs. */
export function salesTermsProblem(fields: GuestSalesFields) {
  if (!fields.seller.trim()) return "Enter your business name for the customer copy.";
  if (!isDate(fields.date) || (fields.dueDate && (!isDate(fields.dueDate) || fields.dueDate < fields.date))) {
    return "Check the issue and end dates under Dates, tax and notes.";
  }
  const { complete, tax, total } = guestSaleTotals(fields);
  if (tax === null) return "Enter sales tax in dollars and cents.";
  if (!complete) return "Enter a description, a positive quantity and a unit price for each line.";
  if (total > 100000000000000n) return "The total exceeds the largest amount this document can show.";
  return "";
}

function object(value: unknown): Record<string, unknown> | null {
  return value !== null && typeof value === "object" && !Array.isArray(value) ? value as Record<string, unknown> : null;
}

const text = (value: unknown): value is string => typeof value === "string";

/** The address a record holds, blank in every part when the record names none. */
function postalAddress(value: unknown): PostalAddress | undefined {
  if (value === undefined) return blankAddress();
  const address = object(value);
  if (!address) return;
  const { street, city, state, postalCode } = address;
  return text(street) && text(city) && text(state) && text(postalCode) ? { street, city, state, postalCode } : undefined;
}

function salesFields(value: unknown): GuestSalesFields | undefined {
  const fields = object(value);
  if (!fields) return;
  const { seller, customer, job, date, dueDate, notes, tax, lines } = fields;
  const address = postalAddress(fields.address);
  if (!text(seller) || !text(customer) || !address || !text(job) || !text(date) || !text(dueDate) || !text(notes) || !text(tax)
    || !Array.isArray(lines) || !lines.length) return;
  const cleanLines: GuestSalesLine[] = [];
  for (const raw of lines) {
    const line = object(raw);
    if (!line) return;
    const { description, quantity, unitPrice, unit } = line;
    if (!text(description) || !text(quantity) || !text(unitPrice) || !text(unit) || stockUnit(unit) !== unit) return;
    cleanLines.push({ description, quantity, unitPrice, unit });
  }
  return { seller, customer, address, job, date, dueDate, notes, tax, lines: cleanLines };
}

function revisedSale(fields: GuestSalesFields): GuestSalesFields {
  return {
    ...fields, seller: fields.seller.trim(), customer: fields.customer.trim(),
    address: {
      street: fields.address.street.split("\n").map(line => line.trim()).filter(Boolean).join("\n"),
      city: fields.address.city.trim(), state: fields.address.state.trim(), postalCode: fields.address.postalCode.trim(),
    },
    job: fields.job.trim(), notes: fields.notes.trim(), tax: cleanDecimal(fields.tax),
    lines: fields.lines.map(line => ({
      description: line.description.trim(), quantity: cleanDecimal(line.quantity),
      unitPrice: cleanDecimal(line.unitPrice), unit: line.unit,
    })),
  };
}

const saleTitle = (noun: string) => (fields: GuestSalesFields) =>
  [fields.customer, fields.address.street, fields.job].map(s => s.trim()).filter(Boolean).join(" · ") || "Untitled " + noun;

export const estimates = declareKind<GuestSalesFields>({
  name: "estimate", noun: "estimate", prefix: "EST", page: "quoting-software/", arena: "estimate-billing",
  title: saleTitle("estimate"), fields: salesFields, problem: salesReviewProblem, revised: revisedSale,
});

export const invoices = declareKind<GuestSalesFields>({
  name: "invoice", noun: "invoice", prefix: "INV", page: "invoice-maker/", arena: "estimate-billing", from: estimates,
  title: saleTitle("invoice"), fields: salesFields, problem: salesReviewProblem, revised: revisedSale,
});

export const salesKinds = [estimates, invoices] as const;

export const salesKind = (kind: string) => kind === "invoice" ? invoices : estimates;

/** An estimate or invoice from a stored or carried value, or undefined when it isn't one. */
export const readSalesWork = (value: unknown) => readWork(value, salesKinds);

export function newGuestSale(kind: GuestSalesKind, estimate?: GuestSalesRecord): GuestSalesRecord {
  const fields = estimate?.revisions.at(-1)?.fields;
  return newWork(salesKind(kind), {
    seller: fields?.seller ?? "", customer: fields?.customer ?? "",
    address: fields ? { ...fields.address } : blankAddress(), job: fields?.job ?? "",
    date: todayIsoDate(), dueDate: todayIsoDate(30), notes: fields?.notes ?? "", tax: fields?.tax ?? "",
    lines: fields?.lines.map(line => ({ ...line })) ?? [emptySalesLine()],
  }, estimate);
}

export const reviewGuestSale = (record: GuestSalesRecord) => reviseWork(salesKind(record.kind), record);
