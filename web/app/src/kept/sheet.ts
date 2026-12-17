import type { Content, TableCell } from "pdfmake/interfaces";
import { pdfDocument } from "../lib/pdf";
import { escapeHtml } from "../lib/printDocument";
import { carryWork } from "./pdf";
import { workCodeHtml } from "./paper";
import type { KeptWork, WorkKind } from "./work";
import keptStylesheet from "./kept.css?inline";
import sheetStylesheet from "./sheet.css?inline";

/**
 * The paper of a piece of kept work that reads as one page of facts: a decision, a follow-up
 * note, a fit report, rows to review. The same sheet shows on screen, prints, and becomes the PDF
 * that carries its record.
 */
export interface Sheet {
  /** The small line above the title: what it is, its number, its revision and date. */
  heading: string;
  title: string;
  /** Lines under the title, such as the supplier and quote. */
  lines?: string[];
  /** Facts as a label and a value; a strong one closes a group, such as a total. */
  figures?: { label: string; value: string; strong?: boolean }[];
  /** Paragraphs under their own heading, such as the reason for a decision. */
  sections?: { heading: string; text: string }[];
  /** Rows under a heading, such as the rows still to review. */
  tables?: { heading: string; columns: string[]; rows: string[][]; numeric?: number[] }[];
}

const accent = "#095d56";
const ink = "#102d43";
const muted = "#3c4d5e";
const rule = "#d0d9e4";

/** The sheet's body, for the screen and for a printout. With a link, the code and link close it. */
export function sheetBody(sheet: Sheet, noun: string, link?: string) {
  const figures = sheet.figures?.length ? `<dl class="sheet-figures">${sheet.figures.map(figure =>
    `<div${figure.strong ? ' class="sheet-strong"' : ""}><dt>${escapeHtml(figure.label)}</dt><dd>${escapeHtml(figure.value)}</dd></div>`,
  ).join("")}</dl>` : "";
  const sections = (sheet.sections ?? []).map(section =>
    `<h3>${escapeHtml(section.heading)}</h3><p class="sheet-text">${escapeHtml(section.text)}</p>`).join("");
  const tables = (sheet.tables ?? []).map(table => `<h3>${escapeHtml(table.heading)}</h3>` + (table.rows.length
    ? `<div class="sheet-table"><table><thead><tr>${table.columns.map((column, index) =>
      `<th scope="col"${table.numeric?.includes(index) ? ' class="sheet-number"' : ""}>${escapeHtml(column)}</th>`).join("")}</tr></thead>` +
      `<tbody>${table.rows.map(row => "<tr>" + row.map((cell, index) =>
        `<td${table.numeric?.includes(index) ? ' class="sheet-number"' : ""}>${escapeHtml(cell)}</td>`).join("") + "</tr>").join("")}</tbody></table></div>`
    : "<p>None.</p>")).join("");
  return `<small>${escapeHtml(sheet.heading)}</small>
<h2>${escapeHtml(sheet.title)}</h2>
${(sheet.lines ?? []).map(line => `<p>${escapeHtml(line)}</p>`).join("")}
${figures}${sections}${tables}
${link ? workCodeHtml(noun, link) : ""}`;
}

/** The sheet as a page of its own, for printing. */
export function sheetHtml(sheet: Sheet, noun: string, link?: string) {
  return `<!doctype html>
<html lang="en"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width">
<title>${escapeHtml(sheet.title)}</title><style>${sheetStylesheet}
${keptStylesheet}
body{max-width:740px;margin:6% auto;padding:0 4%;background:#fff;color:${ink}}
@page{size:auto;margin:15mm}
@media print{body{margin:0;padding:0}}
</style></head><body class="sheet">${sheetBody(sheet, noun, link)}</body></html>`;
}

function pdfTable(table: NonNullable<Sheet["tables"]>[number]): Content {
  if (!table.rows.length) return { text: "None.", margin: [0, 2, 0, 0] };
  const cell = (text: string, index: number, bold = false): TableCell =>
    ({ text, bold, alignment: table.numeric?.includes(index) ? "right" : "left" });
  return {
    table: {
      headerRows: 1,
      widths: table.columns.map((_, index) => table.numeric?.includes(index) ? "auto" : "*"),
      body: [table.columns.map((column, index) => cell(column, index, true)), ...table.rows.map(row => row.map((text, index) => cell(text, index)))],
    },
    layout: {
      hLineColor: () => rule, hLineWidth: index => index ? 0.6 : 0, vLineWidth: () => 0,
      paddingTop: () => 6, paddingBottom: () => 6,
    },
    fontSize: 9.5,
  };
}

/** The sheet as a PDF that carries its record; with a link, every page prints the code too. */
export async function sheetPdf<Fields>(sheet: Sheet, kind: WorkKind<Fields>, work: KeptWork<Fields>, link?: string) {
  const content: Content[] = [
    { text: sheet.heading, color: muted, fontSize: 9 },
    { text: sheet.title, bold: true, fontSize: 18, color: accent, margin: [0, 6, 0, 8] },
    ...(sheet.lines ?? []).map((line): Content => ({ text: line, margin: [0, 0, 0, 4] })),
  ];
  if (sheet.figures?.length) {
    content.push({
      table: {
        widths: ["*", "auto"],
        body: sheet.figures.map(figure => [
          { text: figure.label, bold: figure.strong }, { text: figure.value, bold: figure.strong, alignment: "right" },
        ]),
        dontBreakRows: true,
      },
      layout: {
        hLineColor: () => rule, hLineWidth: index => index ? 0.6 : 0, vLineWidth: () => 0,
        paddingTop: () => 7, paddingBottom: () => 7,
      },
      margin: [0, 12, 0, 0],
    });
  }
  for (const section of sheet.sections ?? []) {
    content.push({ text: section.heading, bold: true, fontSize: 12, margin: [0, 16, 0, 4] }, { text: section.text });
  }
  for (const table of sheet.tables ?? []) {
    content.push({ text: table.heading, bold: true, fontSize: 12, margin: [0, 16, 0, 6] }, pdfTable(table));
  }
  const definition = {
    pageSize: "LETTER" as const, pageMargins: [48, 48, 48, 48] as [number, number, number, number],
    info: { title: sheet.title },
    defaultStyle: { fontSize: 11, color: ink, lineHeight: 1.28 },
    content,
  };
  return (await pdfDocument(carryWork(definition, kind, work, link))).getBlob();
}
