import type { Content, TableCell, TDocumentDefinitions } from "pdfmake/interfaces";
import { formatShortDate } from "../../../lib/format";
import { pdfDocument } from "../../../lib/pdf";
import { carryWork, carryWorks } from "../../../kept/pdf";
import { salesCopyAddress, salesCopyHeading, type SalesCustomerCopy } from "../SalesCustomerCopy";
import { salesKind, type GuestSalesRecord } from "./guestSalesRecord";

const accent = "#095d56";
const ink = "#102d43";
const muted = "#3c4d5e";
const rule = "#d0d9e4";

function salesTable(copy: SalesCustomerCopy): Content {
  const headings: TableCell[] = copy.columns.map((column, index) => ({
    text: column, bold: true, alignment: index === 0 ? "left" : "right",
  }));
  const lines: TableCell[][] = copy.rows.map(({ cells, detail }) => cells.map((cell, index) => {
    if (index === 0 && detail) return { stack: [cell, { text: detail, fontSize: 9, color: muted }] };
    return { text: cell, alignment: index === 0 ? "left" : "right" };
  }));
  return {
    table: {
      headerRows: 1,
      widths: copy.columns.map((_, index) => index === 0 ? "*" : "auto"),
      body: [headings, ...lines],
    },
    layout: {
      hLineColor: () => rule, hLineWidth: (index) => index ? 0.6 : 0, vLineWidth: () => 0,
      paddingTop: () => 8, paddingBottom: () => 8,
    },
    margin: [0, 23, 0, 0],
  };
}

/**
 * The pages of a customer copy: who it is from, who it is for, the lines, totals, notes and signature.
 * `id` names its heading, so a PDF of several copies can tell which page each one starts on.
 */
export function customerCopyContent(copy: SalesCustomerCopy, id?: string): Content[] {
  const content: Content[] = [
    { text: copy.seller, bold: true, fontSize: 20, color: accent, margin: [0, 0, 0, 12] },
    { text: `${salesCopyHeading(copy)} · ${formatShortDate(copy.date, true)}`, color: muted, fontSize: 9, ...(id && { id }) },
  ];
  if (copy.job) content.push({ text: copy.job, bold: true, fontSize: 13, margin: [0, 14, 0, 6] });
  content.push({ text: salesCopyAddress(copy).join("\n"), margin: [0, 8, 0, 0] });
  if (copy.introduction) content.push({ text: copy.introduction, margin: [0, 10, 0, 0] });
  if (copy.section) content.push({ text: copy.section, bold: true, margin: [0, 10, 0, 0] });
  content.push(salesTable(copy));
  if (copy.totals?.length) {
    const totals = copy.totals;
    content.push({
      table: {
        widths: ["*", "auto"], body: totals.map(({ label, amount }, index) => {
          const last = index === totals.length - 1;
          return [{ text: label, bold: last }, { text: amount, bold: last, alignment: "right" }];
        }),
        dontBreakRows: true,
      },
      layout: {
        hLineColor: () => rule, hLineWidth: (index) => index ? 0.6 : 0, vLineWidth: () => 0,
        paddingTop: () => 7, paddingBottom: () => 7,
      },
    });
  }
  if (copy.notes) content.push({ text: copy.notes, margin: [0, 17, 0, 0] });
  if (copy.label !== "Invoice") {
    content.push({
      stack: [
        { canvas: [{ type: "line", x1: 0, y1: 0, x2: 516, y2: 0, lineWidth: 1.1, lineColor: accent }] },
        { text: "Customer signature ______________________    Date ___________", margin: [0, 10, 0, 0] },
      ],
      unbreakable: true, margin: [0, 32, 0, 0],
    });
  }
  return content;
}

/** Letter paper with the margins and type every customer copy uses. */
export function customerCopyPage(content: Content[], title: string, author: string) {
  return {
    pageSize: "LETTER" as const, pageMargins: [48, 48, 48, 48] as [number, number, number, number],
    info: { title, author },
    defaultStyle: { fontSize: 11, color: ink, lineHeight: 1.28 },
    content,
  } satisfies TDocumentDefinitions;
}

/** The customer copy as a PDF, carrying the record the copy was made from when there is one. */
export async function customerCopyPdf(copy: SalesCustomerCopy, work?: GuestSalesRecord) {
  const definition = customerCopyPage(customerCopyContent(copy), salesCopyHeading(copy), copy.seller);
  const pdf = await pdfDocument(work && copy.link ? carryWork(definition, salesKind(work.kind), work, copy.link) : definition);
  return pdf.getBlob();
}

/**
 * One PDF of several customer copies, each starting on a new page with its own code and link on
 * each of its pages, and every record attached. Laying the pages out once first finds the page
 * each copy starts on.
 */
export async function customerCopiesPdf(papers: { copy: SalesCustomerCopy; work: GuestSalesRecord }[]) {
  const content: Content[] = papers.map(({ copy }, index) => ({
    stack: customerCopyContent(copy, `copy-${index}`), ...(index && { pageBreak: "before" as const }),
  }));
  const [{ copy: first }] = papers;
  const definition = customerCopyPage(content, `${papers.length} ${first.label.toLowerCase()}s`, first.seller);
  const carried = papers.map(({ copy, work }) => ({ kind: salesKind(work.kind), work, link: copy.link ?? "" }));
  const starts = papers.map(() => 1);
  const layout = await pdfDocument({
    ...carryWorks(definition, carried, () => 0),
    pageBreakBefore: node => {
      const copy = /^copy-(\d+)$/.exec(node.id ?? "");
      if (copy) starts[Number(copy[1])] = node.pageNumbers[0];
      return false;
    },
  });
  await layout.getStream();
  const carriedOn = (page: number) => starts.reduce((found, start, index) => start <= page ? index : found, 0);
  return (await pdfDocument(carryWorks(definition, carried, carriedOn))).getBlob();
}
