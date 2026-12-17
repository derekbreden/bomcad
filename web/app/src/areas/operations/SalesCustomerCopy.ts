import { formatShortDate } from "../../lib/format";
import { escapeHtml as escape } from "../../lib/printDocument";
import { workCodeHtml } from "../../kept/paper";
import keptStylesheet from "../../kept/kept.css?inline";
import stylesheet from "./SalesCustomerCopy.css?inline";

export interface SalesCustomerCopy {
  label: "Estimate" | "Invoice" | "Sample quote";
  number: string;
  seller: string;
  customer: string;
  /** The customer's mailing address, line by line. */
  address?: string[];
  job: string;
  date: string;
  dueDate?: string;
  requestedShipDate?: string;
  revision?: number;
  sourceEstimate?: string;
  introduction?: string;
  section?: string;
  notes?: string;
  columns: string[];
  rows: { cells: string[]; detail?: string }[];
  totals?: { label: string; amount: string }[];
  /** The link that opens this copy's record, printed as a code with its words. */
  link?: string;
}

function filenamePart(value: string) {
  const clean = value.replace(/[<>:"/\\|?*\p{Cc}]/gu, " ").replace(/\s+/g, " ").trim();
  const characters = [...clean].slice(0, 48);
  const encoder = new TextEncoder();
  while (encoder.encode(characters.join("")).length > 96) characters.pop();
  return characters.join("").trim();
}

export function salesCopyStem(customer: string, job: string, number: string, revision = 1) {
  return [filenamePart(customer), filenamePart(job), number, revision > 1 ? `Rev ${revision}` : ""]
    .filter(Boolean).join(" - ");
}

export function salesCopyHeading(copy: SalesCustomerCopy) {
  return copy.label + " " + copy.number + (copy.revision && copy.revision > 1 ? ` · Revision ${copy.revision}` : "");
}

export function salesCopyAddress(copy: SalesCustomerCopy) {
  return [
    (copy.label === "Invoice" ? "Bill to " : "Prepared for ") + copy.customer,
    ...copy.address ?? [],
    copy.dueDate && (copy.label === "Invoice" ? "Due " : "Valid through ") + formatShortDate(copy.dueDate, true),
    copy.requestedShipDate && "Requested ship date " + formatShortDate(copy.requestedShipDate, true),
    copy.sourceEstimate && "From estimate " + copy.sourceEstimate,
  ].filter(Boolean) as string[];
}

export function salesCopyBody(copy: SalesCustomerCopy) {
  const rows = copy.rows.map(({ cells, detail }) => "<tr>" + cells.map((cell, index) =>
    "<td>" + escape(cell) + (index === 0 && detail ? "<small>" + escape(detail) + "</small>" : "") + "</td>",
  ).join("") + "</tr>").join("");
  const totals = copy.totals?.map(({ label, amount }) =>
    `<tr><td colspan="${copy.columns.length - 1}">${escape(label)}</td><th scope="row">${escape(amount)}</th></tr>`,
  ).join("");
  return `
<p class="copy-seller">${escape(copy.seller)}</p>
<small>${escape(salesCopyHeading(copy))} · ${escape(formatShortDate(copy.date, true))}</small>
${copy.job ? `<h2>${escape(copy.job)}</h2>` : ""}
<p>${salesCopyAddress(copy).map(escape).join("<br>")}</p>
${copy.introduction ? `<p>${escape(copy.introduction)}</p>` : ""}
${copy.section ? `<h2>${escape(copy.section)}</h2>` : ""}
<div class="copy-table"><table><thead><tr>${copy.columns.map(column => `<th scope="col">${escape(column)}</th>`).join("")}</tr></thead>
<tbody>${rows}</tbody>${totals ? `<tfoot>${totals}</tfoot>` : ""}</table></div>
${copy.notes ? `<p class="copy-notes">${escape(copy.notes)}</p>` : ""}
${copy.label !== "Invoice" ? "<footer>Customer signature ______________________　 Date ___________</footer>" : ""}
${copy.link ? workCodeHtml(copy.label.toLowerCase(), copy.link) : ""}`;
}

/** A page to print one customer copy or several, each starting on a new sheet. */
export function salesCopyHtml(...copies: SalesCustomerCopy[]) {
  const title = copies.length === 1 ? salesCopyHeading(copies[0]) : `${copies.length} ${copies[0].label.toLowerCase()}s`;
  return `<!doctype html>
<html lang="en"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width">
<title>${escape(title)}</title><style>${stylesheet}
${keptStylesheet}
body{max-width:740px;margin:6% auto;padding:0 4%;background:#fff;color:#102d43}
body>section+section{margin-top:12%}
@page{size:auto;margin:15mm}
@media print{body{margin:0;padding:0}body>section+section{margin-top:0;break-before:page}}
</style></head><body class="customer-copy">${copies.map(copy => `<section>${salesCopyBody(copy)}</section>`).join("")}</body></html>`;
}
