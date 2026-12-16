import { currencyMinorUnits } from "../../lib/format";
import { decimal, inventoryValue, moneyString } from "../books/receiptAmounts";

export const fields = {
  part_id: "Part number", name: "Item name", qty: "Quantity", unit_cost: "Unit cost",
  storage_location: "Location", unit: "Unit", sell_price: "Selling price",
};

export type Column = keyof typeof fields;
export type Mapping = Partial<Record<Column, number>>;
export const columns = Object.keys(fields) as Column[];
export const template = Object.values(fields).join(",") + "\r\n";

const headings: Record<Column, string[]> = {
  part_id: ["partid", "partno", "part", "sku", "itemnumber", "itemno", "itemid", "productcode", "code"],
  name: ["name", "description", "item", "product", "productname", "itemdescription", "partname"],
  qty: ["qty", "count", "onhand", "quantityonhand", "qtyonhand", "stock"],
  unit_cost: ["cost", "costeach", "purchaseprice", "averagecost", "costperunit"],
  storage_location: ["bin", "shelf", "storagelocation", "aisle"],
  unit: ["uom", "units", "baseunit", "unitofmeasure"],
  sell_price: ["sellprice", "sellfor", "retailprice", "retail", "price", "saleprice", "listprice"],
};

const stockUnits = new Set("ea pair set pack roll mm cm m km in ft mg g kg lb oz mm3 cm3 ml l m3 gal mm2 cm2 m2 ft2 sec min hr day amp volt watt kw".split(" "));

function match(headingsRow: string[]) {
  const names = headingsRow.map(h => h.toLowerCase().replace(/[^a-z0-9]/g, ""));
  const mapping: Mapping = {};
  for (const field of columns) {
    const title = fields[field].toLowerCase().replaceAll(" ", "");
    const exact = names.indexOf(title);
    const index = exact >= 0 ? exact : names.findIndex(h => headings[field].includes(h));
    if (index >= 0) mapping[field] = index;
  }
  return mapping;
}

export function readSheet(text: string) {
  const input = text.replace(/^\uFEFF/, "").replace(/\r\n?/g, "\n");
  if (!input || input.includes("\0")) throw new Error("Choose a CSV or tab-separated file, or paste the cells with their headings.");
  const first = input.trimStart().split("\n", 1)[0].replace(/"(?:[^"]|"")*"/g, "");
  const separator = first.includes("\t") ? "\t" : first.includes(";") && !first.includes(",") ? ";" : ",";
  const records: string[][] = [];
  const numbers: number[] = [];
  let number = 1;
  let row: string[] = [], field = "", quoted = false, closed = false;
  for (let i = 0; i <= input.length; i++) {
    const c = input[i] ?? "\n";
    if (quoted) {
      if (c !== '"') field += c;
      else if (input[i + 1] === '"') { field += '"'; i++; }
      else { quoted = false; closed = true; }
    } else if (c === separator || c === "\n") {
      row.push(field.trim());
      field = "";
      closed = false;
      if (c === "\n") {
        if (row.some(Boolean)) {
          if (records.length) numbers.push(number);
          records.push(row);
        }
        number++;
        row = [];
      }
    } else if (closed) {
      if (c.trim()) throw new Error("Unexpected text after a closing quote in row " + number + ".");
    } else if (c === '"' && !field.trim()) {
      quoted = true;
    } else field += c;
  }
  if (quoted) throw new Error("Unclosed quote in row " + number + ".");
  const [headers, ...rows] = records;
  if (!headers || headers.length < 4 || !rows.length) {
    throw new Error("Include headings and at least one item with a part number, name, quantity and unit cost.");
  }
  return { headers, rows, numbers, mapping: match(headers) };
}

export type Sheet = ReturnType<typeof readSheet>;

export function sheetError(message: string, sheet: Sheet) {
  return message.replace(/\b(Row |also appears in row )(\d+)\b/g,
    (match, prefix, index) => sheet.numbers[Number(index) - 1] ? prefix + sheet.numbers[Number(index) - 1] : match);
}

function amount(value: string, currency?: string) {
  const cleaned = currency === "USD" ? value.replace(/^\$\s*/, "") : value;
  const numeric = /^\d{1,3}(,\d{3})+(\.\d+)?$/.test(cleaned) ? cleaned.replaceAll(",", "") : cleaned;
  if (!/^\d*\.\d+$/.test(numeric)) return numeric;
  return numeric.replace(/^\./, "0.").replace(/0+$/, "").replace(/\.$/, "");
}

export function reviewSheet(
  sheet: Sheet, existing: ReadonlySet<string>, currency: string, defaultLocation: string,
) {
  const { mapping } = sheet;
  const missing = (["part_id", "name", "qty", "unit_cost"] as const).filter(c => mapping[c] === undefined);
  const mapped = Object.values(mapping).filter(v => v !== undefined);
  const problem = missing.length ? "Choose columns for " + missing.map(c => fields[c]).join(", ") + "."
    : mapped.length !== new Set(mapped).size ? "Use a different column for each field." : "";
  const digits = currencyMinorUnits(currency);
  const seen = new Map<string, number>();
  let total = 0n;
  const entries = sheet.rows.map((row, i) => {
    const cell = (key: Column) => row[mapping[key] ?? -1] ?? "";
    const part_id = cell("part_id"), name = cell("name"), key = part_id.toLowerCase();
    const storage_location = cell("storage_location") || defaultLocation.trim();
    const qty = amount(cell("qty")), unit_cost = amount(cell("unit_cost"), currency);
    const rawUnit = cell("unit").toLowerCase();
    const unit = !rawUnit || rawUnit === "each" ? "ea" : rawUnit;
    const sell = amount(cell("sell_price"), currency);
    const selling = decimal(sell, digits);
    const sell_price = selling === null ? sell : moneyString(selling, digits);
    const units = decimal(qty, 6);
    const cost = decimal(unit_cost, 6);
    const value = units && cost !== null ? inventoryValue(units, cost, digits) : 0n;
    const issue = row.length > sheet.headers.length ? "More cells than headings"
      : !part_id ? "Missing part number"
      : existing.has(key) ? "Already in the catalog"
      : seen.has(key) ? "Repeats row " + seen.get(key)
      : !name ? "Missing item name"
      : !stockUnits.has(unit) ? "Check unit code. Try ea, kg or ft."
      : !units ? "Enter a positive quantity with up to 6 decimals"
      : cost === null ? "Enter unit cost with up to 6 decimals"
      : sell && selling === null ? "Check selling price in " + currency
      : !storage_location ? "Choose a location"
      : "";
    const number = sheet.numbers[i];
    if (!seen.has(key)) seen.set(key, number);
    if (!issue) total += value;
    const item = { part_id, name, storage_location, qty, unit, unit_cost, ...(sell_price ? { sell_price } : {}) };
    return { item, value: moneyString(value, digits), issue, number };
  });
  const errors = entries.filter(row => row.issue);
  return { problem, entries, errors, total: moneyString(total, digits) };
}
