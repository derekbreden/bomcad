import type { Content, TableCell, TableLayout } from "pdfmake/interfaces";
import { carryWork } from "../../kept/pdf";
import { formatMoney, formatShortDate } from "../../lib/format";
import { pdfDocument } from "../../lib/pdf";
import { machineCost, savedMachine, durationLabel } from "../engineering/machineTime";
import type { QuoteStudy } from "../engineering/quoteStudy";
import { summarize } from "../engineering/plate/drawing";
import { reviewEntries, reviewStatus } from "../issues/engineeringReview";
import { machiningCompany, machiningQuotes, quoteStudies, type MachiningQuote } from "./machiningQuotes";
import { salesCopyStem } from "./SalesCustomerCopy";
import type { QuoteLineRecord } from "../../types/domain";

/**
 * The shop copy of a machining quote: every quantity with its price, machining, materials and
 * margin, the drawing and the engineering review. It is the shop's own paper, never the
 * customer's, and the PDF carries the quote's record with its private costs.
 */

const accent = "#095d56";
const ink = "#102d43";
const muted = "#3c4d5e";
const rule = "#d0d9e4";

const hairlines = (padding: number): TableLayout => ({
  hLineColor: () => rule, hLineWidth: index => index ? 0.6 : 0, vLineWidth: () => 0,
  paddingTop: () => padding, paddingBottom: () => padding,
});

const stages: Record<string, string> = {
  draft: "Draft", sent: "Sent", approved: "Accepted", accepted: "Accepted", converted: "Order created", expired: "Expired",
};

interface Priced { quantity: string; unit: string; price: string; total: string; selected?: boolean; line?: QuoteLineRecord }

/** Each quantity the quote prices, with what it costs the shop. */
export function shopCopyRows({ draft: { quote } }: MachiningQuote) {
  const priced: Priced[] = quote.qty_options?.length
    ? quote.qty_options.flatMap(option => {
      const row = option as { qty?: string; unit_price?: string; total_price?: string; selected?: boolean; batch?: QuoteLineRecord | null };
      return row.batch && row.qty ? [{ quantity: row.qty, unit: row.batch.unit, price: String(row.unit_price ?? row.batch.unit_price),
        total: String(row.total_price ?? row.batch.line_total ?? ""), selected: row.selected, line: row.batch }] : [];
    })
    : quote.lines.map(line => ({ quantity: line.qty, unit: line.unit, price: line.unit_price, total: String(line.line_total ?? ""), line }));
  return priced.map(({ quantity, unit, price, total, selected, line }) => {
    const study = line?.configuration_json?.study as QuoteStudy | undefined;
    const time = savedMachine(line?.configuration_json);
    const machining = time && machineCost(Number(quantity), time.fixedCost, time);
    const extra = Number(line?.configuration_json?.additional_batch_cost ?? 0);
    const materials = study?.materialCost ?? null;
    const amount = Number(total) || Number(quantity) * Number(price);
    const cost = materials === null ? null : materials + extra;
    return {
      quantity: `${quantity} ${unit}`, selected: !!selected, price: formatMoney(price), total: formatMoney(amount),
      machining: machining ? `${formatMoney(machining.charge)} · ${durationLabel(machining.minutes)}` : extra ? formatMoney(extra) : "—",
      materials: materials === null ? "—" : formatMoney(materials),
      margin: cost === null || !amount ? "—" : `${(100 * (amount - cost) / amount).toFixed(1)}%`,
    };
  });
}

export async function shopCopyPdf(work: MachiningQuote, link: string) {
  const { quote, customer, review } = work.draft;
  const study = quoteStudies(quote)[0];
  const plate = study?.evidence?.plate;
  const time = [...quote.lines, ...(quote.qty_options ?? []).map(option => option.batch)]
    .map(line => savedMachine(line?.configuration_json)).find(Boolean);
  const rows = shopCopyRows(work);
  const heading = (text: string, alignment?: "right"): TableCell => ({ text, bold: true, alignment });
  const content: Content[] = [
    { text: `Quote ${quote.id}`, bold: true, fontSize: 20, color: accent, margin: [0, 0, 0, 6] },
    { text: ["Shop copy", machiningCompany.name, formatShortDate(String(quote.quote_date), true)].join(" · "), color: muted, fontSize: 9 },
    { text: customer.name, bold: true, fontSize: 13, margin: [0, 16, 0, 2] },
    { text: [stages[quote.status] ?? quote.status, quote.valid_until && "Valid through " + formatShortDate(String(quote.valid_until), true)]
      .filter(Boolean).join(" · "), color: muted },
    { text: String(quote.title ?? ""), bold: true, margin: [0, 14, 0, 2] },
    ...(study?.description ? [{ text: study.description, color: muted, fontSize: 10 } satisfies Content] : []),
    {
      table: {
        headerRows: 1, widths: ["*", "auto", "auto", "auto", "auto", "auto"],
        body: [
          [heading("Quantity"), heading("Each", "right"), heading("Total", "right"), heading("Machining", "right"),
            heading("Materials", "right"), heading("Margin", "right")],
          ...rows.map((row): TableCell[] => [
            { text: row.quantity + (row.selected ? " · Accepted" : ""), bold: row.selected },
            { text: row.price, alignment: "right" }, { text: row.total, alignment: "right" },
            { text: row.machining, alignment: "right" }, { text: row.materials, alignment: "right" },
            { text: row.margin, alignment: "right" },
          ]),
        ],
      },
      layout: hairlines(7), margin: [0, 16, 0, 0],
    },
  ];
  if (time) {
    content.push({ text: `${time.setupMinutes} min setup + ${time.cycleMinutes} min per unit at ${formatMoney(time.hourlyRate)}/hr`
      + (Number(time.fixedCost) ? ` · ${formatMoney(time.fixedCost)} other fixed costs` : ""), color: muted, fontSize: 9, margin: [0, 8, 0, 0] });
  }
  if (plate) content.push({ text: "Drawing", bold: true, margin: [0, 20, 0, 4] }, { text: summarize(plate) });
  if (review) {
    const { issue } = review.detail;
    const last = reviewEntries(issue).at(-1);
    content.push({ text: "Engineering review", bold: true, margin: [0, 20, 0, 4] },
      { text: [issue.key, reviewStatus(issue), last?.by].filter(Boolean).join(" · ") },
      ...(last?.note ? [{ text: last.note, color: muted, margin: [0, 2, 0, 0] } satisfies Content] : []));
  }
  const definition = {
    pageSize: "LETTER" as const, pageMargins: [48, 48, 48, 48] as [number, number, number, number],
    info: { title: `Quote ${quote.id} · Shop copy`, author: machiningCompany.name },
    defaultStyle: { fontSize: 11, color: ink, lineHeight: 1.28 }, content,
  };
  const blob = await (await pdfDocument(carryWork(definition, machiningQuotes, work, link))).getBlob();
  return { blob, filename: `${salesCopyStem(customer.name, String(quote.title ?? ""), quote.id)} - Shop copy.pdf` };
}
