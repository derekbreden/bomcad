import regularFont from "../../../../../../crates/docs-pdf/fonts/LiberationSans-Regular.ttf?inline";
import boldFont from "../../../../../../crates/docs-pdf/fonts/LiberationSans-Bold.ttf?inline";
import type { Content, TableCell } from "pdfmake";
import { formatShortDate } from "../../../lib/format";
import { carryWork } from "../../../kept/pdf";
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

/** The customer copy as a PDF, carrying the record the copy was made from when there is one. */
export async function customerCopyPdf(copy: SalesCustomerCopy, work?: GuestSalesRecord) {
  const { default: pdfMake } = await import("pdfmake/build/pdfmake");
  pdfMake.addVirtualFileSystem({
    "LiberationSans-Regular.ttf": regularFont.split(",", 2)[1],
    "LiberationSans-Bold.ttf": boldFont.split(",", 2)[1],
  });
  pdfMake.addFonts({ LiberationSans: {
    normal: "LiberationSans-Regular.ttf", bold: "LiberationSans-Bold.ttf",
    italics: "LiberationSans-Regular.ttf", bolditalics: "LiberationSans-Bold.ttf",
  } });
  const heading = salesCopyHeading(copy);
  const content: Content[] = [
    { text: copy.seller, bold: true, fontSize: 20, color: accent, margin: [0, 0, 0, 12] },
    { text: `${heading} · ${formatShortDate(copy.date, true)}`, color: muted, fontSize: 9 },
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
  const definition = {
    pageSize: "LETTER" as const, pageMargins: [48, 48, 48, 48] as [number, number, number, number],
    info: { title: heading, author: copy.seller },
    defaultStyle: { font: "LiberationSans", fontSize: 11, color: ink, lineHeight: 1.28 },
    content,
  };
  return pdfMake.createPdf(work && copy.link ? carryWork(definition, salesKind(work.kind), work, copy.link) : definition).getBlob();
}
