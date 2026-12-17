import { headerRow, headings, tableCsv, type Table } from "../../lib/table/table";

export const receiptColumns = {
  sku: "SKU", item: "Item", before: "On hand before", slip: "On slip", box: "In box",
};
export type ReceiptColumn = keyof typeof receiptColumns;
export const quantities = ["before", "slip", "box"] as const;
export const columns = Object.keys(receiptColumns) as ReceiptColumn[];

const names: Record<ReceiptColumn, string[]> = {
  sku: ["sku", "partnumber", "partno", "itemnumber", "itemcode", "productcode"],
  item: ["item", "itemname", "name", "description", "product", "productname"],
  before: ["before", "onhand", "onhandbefore", "qtyonhand", "quantityonhand", "openingstock", "startingstock"],
  slip: ["onslip", "slip", "packingslip", "expected", "qtyexpected", "ordered", "qtyordered", "shipped", "qtyshipped"],
  box: ["inbox", "inthebox", "received", "qtyreceived", "actual", "counted", "qtycounted"],
};
const results = ["Short", "Extra", "On shelf now"];

function field(heading: string) {
  const key = heading.toLowerCase().replace(/[^a-z0-9]/g, "");
  return columns.find(column => names[column].includes(key));
}

export function deliverySheet(table: Table) {
  const at = Math.max(0, headerRow(table, heading => !!field(heading)));
  const headers = headings(table, at);
  const rows = table.rows.slice(at + 1);
  if (headers.length < 4 || !rows.length) {
    throw new Error("Include column headings and at least one row with a SKU, stock before delivery, quantity on the slip and quantity in the box.");
  }
  const mapping: Partial<Record<ReceiptColumn, number>> = {};
  const fields = headers.map(field);
  for (const column of columns) {
    const index = fields.indexOf(column);
    if (index >= 0 && fields.lastIndexOf(column) === index) mapping[column] = index;
  }
  return { headers, rows, numbers: table.numbers.slice(at + 1), mapping };
}

export type DeliverySheet = ReturnType<typeof deliverySheet>;

export function checkSheet({ headers, rows, numbers, mapping }: DeliverySheet) {
  const missing = columns.filter(column => column !== "item" && mapping[column] === undefined);
  const assigned = Object.values(mapping).filter(index => index !== undefined);
  const problem = missing.length ? "Choose a column for " + missing.map(c => receiptColumns[c]).join(", ") + "."
    : assigned.length !== new Set(assigned).size ? "Choose a different column for each field." : "";
  const cell = (row: string[], column: ReceiptColumn) => row[mapping[column] ?? -1]?.trim() ?? "";
  const seen = new Map<string, number>();
  const repeated = new Set<string>();
  rows.forEach((row, i) => {
    const key = cell(row, "sku").toLowerCase();
    if (seen.has(key)) repeated.add(key);
    else seen.set(key, numbers[i]);
  });
  const entries = problem ? [] : rows.map((row, index) => {
    const sku = cell(row, "sku"), key = sku.toLowerCase();
    const invalid = quantities.find(column => {
      const value = cell(row, column);
      return !/^\d+$/.test(value) || !Number.isSafeInteger(Number(value));
    });
    const before = Number(cell(row, "before")), slip = Number(cell(row, "slip")), box = Number(cell(row, "box"));
    const issue = row.length > headers.length ? "More cells than headings. Check the row."
      : !sku ? "Add a SKU."
      : repeated.has(key) ? "Use one row per SKU."
      : invalid ? receiptColumns[invalid] + " needs a whole count. Enter 0 for none."
      : !Number.isSafeInteger(before + box) ? "Check the size of these counts." : "";
    const result = issue ? undefined : { short: Math.max(0, slip - box), extra: Math.max(0, box - slip), shelf: before + box };
    return { row, index, number: numbers[index], sku, item: cell(row, "item"), issue, invalid, result };
  });
  return { problem, entries, errors: entries.filter(entry => entry.issue) };
}

export function deliveryOutput(sheet: DeliverySheet) {
  const { problem, entries, errors } = checkSheet(sheet);
  if (problem || errors.length) return;
  const headers = [...sheet.headers];
  if (results.every((name, i) => headers.at(i - results.length) === name)) headers.splice(-results.length);
  for (const column of columns) {
    const index = sheet.mapping[column];
    if (index !== undefined) headers[index] = receiptColumns[column];
  }
  const lines = [[...headers, ...results]];
  const shelf: string[] = [];
  for (const { row, result, number } of entries) {
    const cells = headers.map((_, index) => row[index] ?? "");
    lines.push([...cells, String(result!.short), String(result!.extra), String(result!.shelf)]);
    shelf[number - entries[0].number] = String(result!.shelf);
  }
  return { csv: tableCsv(lines), shelf: shelf.join("\n") };
}
