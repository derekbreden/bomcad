import type { Content, TableCell, TableLayout } from "pdfmake/interfaces";
import { carryWork } from "../../kept/pdf";
import { formatShortDate, todayIsoDate } from "../../lib/format";
import { pdfDocument } from "../../lib/pdf";
import { stockCounts, type StockCount } from "./stockCounts";

/**
 * The count sheet: every item on every shelf with what the stock says is there and a column to
 * write the count in, then what is held for customers. The PDF carries the stock count it was
 * printed from.
 */

const accent = "#095d56";
const ink = "#102d43";
const muted = "#3c4d5e";
const rule = "#d0d9e4";

const hairlines = (padding: number): TableLayout => ({
  hLineColor: () => rule, hLineWidth: index => index ? 0.6 : 0, vLineWidth: () => 0,
  paddingTop: () => padding, paddingBottom: () => padding,
});

interface Row { location: string; name: string; sku: string; onHand: string; unit: string }

export function countSheetRows({ draft }: StockCount): Row[] {
  const items = new Map(draft.items.map(({ data }) => [data.id, data]));
  const rows: Row[] = draft.positions.map(position => {
    const item = items.get(position.part_id);
    return { location: position.storage_location, name: item?.name ?? position.part_id, sku: item?.sku ?? position.part_id,
      onHand: position.on_hand, unit: position.base_unit };
  });
  const placed = new Set(draft.positions.map(position => position.part_id));
  for (const item of items.values()) {
    if (!placed.has(item.id)) rows.push({ location: "", name: item.name, sku: item.sku, onHand: "0", unit: item.base_unit });
  }
  return rows.sort((a, b) => a.location.localeCompare(b.location) || a.name.localeCompare(b.name));
}

const open = new Set(["draft", "confirmed", "in_production", "partially_shipped"]);

export function heldRows({ draft }: StockCount) {
  const customers = new Map(draft.customers.map(({ data }) => [data.id, data.name]));
  return draft.orders.filter(({ data, archived }) => !archived && open.has(data.status ?? "confirmed"))
    .flatMap(({ data }) => data.lines.map(line => ({
      customer: customers.get(data.customer_id) ?? data.customer_id, order: data.id, date: line.requested_date ?? data.requested_date,
      quantity: `${Number(line.qty_ordered) - Number(line.qty_shipped ?? 0)} ${line.unit}`, name: line.description,
    })));
}

export const countSheetName = (work: StockCount, day = todayIsoDate()) => `Stock count ${day} ${work.id}.pdf`;

const heading = (text: string, alignment?: "right"): TableCell => ({ text, bold: true, alignment });

export async function countSheetPdf(work: StockCount, link: string) {
  const day = todayIsoDate();
  const rows = countSheetRows(work);
  const held = heldRows(work);
  const content: Content[] = [
    { text: "Stock count", bold: true, fontSize: 20, color: accent, margin: [0, 0, 0, 6] },
    { text: [formatShortDate(day, true), `${rows.length} ${rows.length === 1 ? "line" : "lines"}`, work.id].join(" · "),
      color: muted, fontSize: 9 },
    {
      table: {
        headerRows: 1, widths: ["auto", "*", "auto", 72],
        body: [
          [heading("Location"), heading("Item"), heading("On hand", "right"), heading("Counted")],
          ...rows.map((row): TableCell[] => [
            row.location || { text: "Not on a shelf", color: muted },
            { stack: [row.name, { text: row.sku, fontSize: 8, color: muted }] },
            { text: `${row.onHand} ${row.unit}`, alignment: "right" },
            "",
          ]),
        ],
      },
      layout: hairlines(8), margin: [0, 18, 0, 0],
    },
  ];
  if (held.length) {
    content.push({ text: "Held for customers", bold: true, fontSize: 13, margin: [0, 24, 0, 0] }, {
      table: {
        headerRows: 1, widths: ["*", "*", "auto", "auto"],
        body: [
          [heading("Customer"), heading("Item"), heading("Quantity", "right"), heading("Pickup")],
          ...held.map((row): TableCell[] => [
            { stack: [row.customer, { text: row.order, fontSize: 8, color: muted }] }, row.name,
            { text: row.quantity, alignment: "right" }, row.date ? formatShortDate(row.date, true) : "",
          ]),
        ],
      },
      layout: hairlines(7), margin: [0, 8, 0, 0],
    });
  }
  const definition = {
    pageSize: "LETTER" as const, pageMargins: [48, 48, 48, 48] as [number, number, number, number],
    info: { title: "Stock count " + day }, defaultStyle: { fontSize: 11, color: ink, lineHeight: 1.28 }, content,
  };
  const blob = await (await pdfDocument(carryWork(definition, stockCounts, work, link))).getBlob();
  return { blob, filename: countSheetName(work, day) };
}
