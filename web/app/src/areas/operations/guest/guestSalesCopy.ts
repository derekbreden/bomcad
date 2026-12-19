import { salesCopyStem, type SalesCustomerCopy } from "../SalesCustomerCopy";
import { formatMoney } from "../../../lib/format";
import { postalLines } from "../../../lib/postalAddress";
import { customerWorkLink, workLink } from "../../../kept/link";
import { workAt } from "../../../kept/work";
import { formatSalesAmount, guestSaleTotals, salesKind, type GuestSalesRecord, type GuestSalesRevision } from "./guestSalesRecord";

export function guestCustomerCopy(record: GuestSalesRecord, revision: GuestSalesRevision, link?: string): SalesCustomerCopy {
  const { fields } = revision;
  const amounts = guestSaleTotals(fields);
  const estimate = record.kind === "estimate";
  const totals = amounts.tax ? [
    { label: "Subtotal", amount: formatSalesAmount(amounts.subtotal) },
    { label: "Sales tax", amount: formatSalesAmount(amounts.tax) },
  ] : [];
  totals.push({
    label: estimate ? (amounts.tax ? "Estimate total" : "Total before tax") : "Total due",
    amount: formatSalesAmount(amounts.total),
  });
  return {
    label: estimate ? "Estimate" : "Invoice", number: record.id, seller: fields.seller,
    customer: fields.customer, address: postalLines(fields.address), job: fields.job, date: fields.date, dueDate: fields.dueDate,
    notes: fields.notes, sourceEstimate: record.from, revision: revision.revision,
    columns: ["Description", "Quantity", "Unit price", "Amount"],
    rows: fields.lines.map((line, index) => ({
      cells: [line.description, line.quantity + " " + line.unit, formatMoney(line.unitPrice),
        formatSalesAmount(amounts.amounts[index] ?? 0n)],
    })),
    totals,
    ...(link && { link }),
  };
}

/** The paper of one revision: the record as it stood then, its customer copy with its customer link, the seller's recovery link, and its file name. */
export async function salesPaper(record: GuestSalesRecord, revision: GuestSalesRevision) {
  const work = workAt(record, revision.revision);
  const kind = salesKind(record.kind);
  const [customerLink, recoveryLink] = await Promise.all([customerWorkLink(kind, work), workLink(kind, work)]);
  const copy = guestCustomerCopy(record, revision, customerLink);
  return { work, copy, customerLink, recoveryLink, filename: salesCopyStem(copy.customer, copy.job, copy.number, copy.revision) + ".pdf" };
}

/** The paper as a PDF that carries its record. */
export async function paperPdf({ copy, work }: { copy: SalesCustomerCopy; work: GuestSalesRecord }) {
  const { customerCopyPdf } = await import("./GuestSalesPdf");
  return customerCopyPdf(copy, work);
}

/** The customer PDF of a revision. */
export async function serviceSalePdf(record: GuestSalesRecord, revision: GuestSalesRevision) {
  const paper = await salesPaper(record, revision);
  return { blob: await paperPdf(paper), filename: paper.filename };
}

export function savedServiceSalePdf(record?: GuestSalesRecord) {
  const revision = record?.revisions.at(-1);
  return record && revision ? serviceSalePdf(record, revision) : undefined;
}

/** One PDF of each record's latest revision in turn, each with its own code and link, and the copies it prints. */
export async function salesPapersPdf(records: GuestSalesRecord[]) {
  const papers = await Promise.all(records.map(record => salesPaper(record, record.revisions.at(-1)!)));
  const { customerCopiesPdf } = await import("./GuestSalesPdf");
  return { blob: await customerCopiesPdf(papers), copies: papers.map(paper => paper.copy) };
}
