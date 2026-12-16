import { formatMoney, todayIsoDate } from "../../../lib/format";
import { stockUnit } from "../../../lib/stockUnits";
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
  job: string;
  date: string;
  dueDate: string;
  notes: string;
  tax: string;
  lines: GuestSalesLine[];
}

export interface GuestSalesRevision {
  revision: number;
  savedAt: string;
  fields: GuestSalesFields;
}

export interface GuestSalesRecord {
  id: string;
  kind: GuestSalesKind;
  sourceEstimate?: string;
  updatedAt: string;
  draft: GuestSalesFields;
  revisions: GuestSalesRevision[];
}

const format = "bomcad-sales";
const documentId = /^(EST|INV)-\d{8}-[0-9A-F]{8}$/;

export function emptySalesLine(): GuestSalesLine {
  return { description: "", quantity: "1", unit: "ea", unitPrice: "" };
}

export function newGuestSale(kind: GuestSalesKind, estimate?: GuestSalesRecord): GuestSalesRecord {
  const date = todayIsoDate();
  const suffix = crypto.getRandomValues(new Uint32Array(1))[0].toString(16).toUpperCase().padStart(8, "0");
  const prefix = kind === "estimate" ? "EST" : "INV";
  const draft = estimate?.revisions.at(-1)?.fields;
  return {
    id: `${prefix}-${date.replaceAll("-", "")}-${suffix}`,
    kind,
    ...(estimate && { sourceEstimate: estimate.id }),
    updatedAt: new Date().toISOString(),
    draft: {
      seller: draft?.seller ?? "", customer: draft?.customer ?? "", job: draft?.job ?? "",
      date, dueDate: todayIsoDate(30), notes: draft?.notes ?? "", tax: draft?.tax ?? "",
      lines: draft?.lines.map(line => ({ ...line })) ?? [emptySalesLine()],
    },
    revisions: [],
  };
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
  if (!fields.seller.trim()) return "Enter your business name for the customer copy.";
  if (!isDate(fields.date) || (fields.dueDate && (!isDate(fields.dueDate) || fields.dueDate < fields.date))) {
    return "Check the issue and end dates under Dates, tax and notes.";
  }
  const { complete, tax, total } = guestSaleTotals(fields);
  if (tax === null) return "Enter sales tax in dollars and cents.";
  if (!fields.lines.length || !complete) return "Enter a description, a positive quantity and a unit price for each line.";
  if (total > 100000000000000n) return "The total exceeds the largest amount this document can show.";
  return "";
}

export function salesFieldsEqual(a: GuestSalesFields, b: GuestSalesFields) {
  return a === b || (a.seller === b.seller && a.customer === b.customer
    && a.job === b.job && a.date === b.date && a.dueDate === b.dueDate
    && a.notes === b.notes && a.tax === b.tax && a.lines.length === b.lines.length
    && a.lines.every((line, index) => {
      const other = b.lines[index];
      return line.description === other.description && line.quantity === other.quantity
        && line.unitPrice === other.unitPrice && line.unit === other.unit;
    }));
}

export function reviewGuestSale(record: GuestSalesRecord): GuestSalesRecord {
  const problem = salesReviewProblem(record.draft);
  if (problem) throw new Error(problem);
  const existing = record.revisions.at(-1);
  if (existing && salesFieldsEqual(existing.fields, record.draft)) return record;
  const savedAt = new Date().toISOString();
  const fields = {
    ...record.draft, seller: record.draft.seller.trim(), customer: record.draft.customer.trim(),
    job: record.draft.job.trim(), notes: record.draft.notes.trim(),
    tax: cleanDecimal(record.draft.tax),
    lines: record.draft.lines.map(line => ({
      description: line.description.trim(), quantity: cleanDecimal(line.quantity),
      unitPrice: cleanDecimal(line.unitPrice), unit: line.unit,
    })),
  };
  return {
    ...record,
    draft: fields,
    updatedAt: savedAt,
    revisions: [...record.revisions, { revision: record.revisions.length + 1, savedAt, fields }],
  };
}

export function guestSalesFile(record: GuestSalesRecord): string {
  return JSON.stringify({ format, record });
}

function object(value: unknown): Record<string, unknown> | null {
  return value !== null && typeof value === "object" && !Array.isArray(value) ? value as Record<string, unknown> : null;
}

const text = (value: unknown): value is string => typeof value === "string";
const timestamp = (value: unknown): value is string => text(value)
  && /^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}\.\d{3}Z$/.test(value) && Number.isFinite(Date.parse(value));

function salesFields(value: unknown): GuestSalesFields | null {
  const fields = object(value);
  if (!fields) return null;
  const { seller, customer, job, date, dueDate, notes, tax, lines } = fields;
  if (!text(seller) || !text(customer) || !text(job) || !text(date) || !text(dueDate) || !text(notes) || !text(tax)
    || !Array.isArray(lines) || !lines.length) return null;
  const cleanLines: GuestSalesLine[] = [];
  for (const raw of lines) {
    const line = object(raw);
    if (!line) return null;
    const { description, quantity, unitPrice, unit } = line;
    if (!text(description) || !text(quantity) || !text(unitPrice) || !text(unit) || stockUnit(unit) !== unit) return null;
    cleanLines.push({ description, quantity, unitPrice, unit });
  }
  return { seller, customer, job, date, dueDate, notes, tax, lines: cleanLines };
}

export function parseGuestSalesFile(source: string): GuestSalesRecord {
  const invalid = new Error("Choose an editable estimate or invoice saved by Bomcad.");
  let envelope: Record<string, unknown> | null;
  try {
    envelope = object(JSON.parse(source));
  } catch {
    throw invalid;
  }
  if (envelope?.format !== format) throw invalid;
  const record = object(envelope.record);
  if (!record) throw invalid;
  const { id, kind, sourceEstimate, updatedAt, draft, revisions } = record;
  if (kind !== "estimate" && kind !== "invoice") throw invalid;
  if (!text(id) || !documentId.test(id) || !id.startsWith(kind === "estimate" ? "EST-" : "INV-")
    || !timestamp(updatedAt) || !Array.isArray(revisions)
    || (sourceEstimate !== undefined && (kind !== "invoice" || !text(sourceEstimate)
      || !sourceEstimate.startsWith("EST-") || !documentId.test(sourceEstimate)))) throw invalid;
  const fields = salesFields(draft);
  if (!fields) throw invalid;
  const history: GuestSalesRevision[] = [];
  for (const candidate of revisions) {
    const row = object(candidate);
    const reviewed = row && salesFields(row.fields);
    if (!row || row.revision !== history.length + 1 || !timestamp(row.savedAt) || !reviewed || salesReviewProblem(reviewed)) throw invalid;
    history.push({ revision: row.revision, savedAt: row.savedAt, fields: reviewed });
  }
  return { id, kind, ...(sourceEstimate && { sourceEstimate }), updatedAt, draft: fields, revisions: history };
}
