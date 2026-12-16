import { salesCopyStem, type SalesCustomerCopy } from "../SalesCustomerCopy";
import { formatMoney, triggerBlobDownload } from "../../../lib/format";
import { formatSalesAmount, guestSaleTotals, guestSalesFile, type GuestSalesRecord, type GuestSalesRevision } from "./guestSalesRecord";

export function guestCustomerCopy(record: GuestSalesRecord, revision: GuestSalesRevision): SalesCustomerCopy {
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
    customer: fields.customer, job: fields.job, date: fields.date, dueDate: fields.dueDate,
    notes: fields.notes, sourceEstimate: record.sourceEstimate, revision: revision.revision,
    columns: ["Description", "Quantity", "Unit price", "Amount"],
    rows: fields.lines.map((line, index) => ({
      cells: [line.description, line.quantity + " " + line.unit, formatMoney(line.unitPrice),
        formatSalesAmount(amounts.amounts[index] ?? 0n)],
    })),
    totals,
  };
}

export function downloadEditableSale(record: GuestSalesRecord) {
  const name = salesCopyStem(record.draft.customer, record.draft.job, record.id, record.revisions.length) + ".bomcad.json";
  triggerBlobDownload(new Blob([guestSalesFile(record)], { type: "application/json" }), name);
  return name;
}

export async function serviceSalePdf(copy: SalesCustomerCopy) {
  const { customerCopyPdf } = await import("./GuestSalesPdf");
  return {
    blob: await customerCopyPdf(copy),
    filename: salesCopyStem(copy.customer, copy.job, copy.number, copy.revision) + ".pdf",
  };
}

export function savedServiceSalePdf(record?: GuestSalesRecord) {
  const revision = record?.revisions.at(-1);
  return record && revision ? serviceSalePdf(guestCustomerCopy(record, revision)) : undefined;
}
