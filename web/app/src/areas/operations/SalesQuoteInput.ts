import type { SalesCustomer, SalesItem } from "./SalesQuoteModel";

export interface QuoteEntry {
  previousLine?: number;
  recorded?: { amount: string; quantity: string };
  part: string;
  description: string;
  quantity: string;
  price: string | null;
  cost?: string;
  unit: string;
}

export function makeEntry(item?: SalesItem, quantity = "1"): QuoteEntry {
  return { part: item?.id ?? "", description: item?.name ?? "", quantity, price: null, unit: item?.base_unit ?? "ea" };
}

function cells(source: string) {
  const separator = source.split(/\r?\n/, 1)[0].includes("\t") ? "\t" : ",";
  const rows: string[][] = [];
  let row: string[] = [];
  let cell = "";
  let quoted = false;
  const text = source.replace(/^\uFEFF/, "").replace(/\r\n?/g, "\n") + "\n";
  for (let i = 0; i < text.length; i++) {
    const c = text[i];
    if (c === '"' && quoted && text[i + 1] === '"') { cell += '"'; i++; }
    else if (c === '"' && (quoted || !cell.trim())) quoted = !quoted;
    else if (!quoted && (c === separator || c === "\n")) {
      row.push(cell.trim());
      cell = "";
      if (c === "\n") {
        if (row.some(Boolean)) rows.push(row);
        row = [];
      }
    } else cell += c;
  }
  if (quoted) throw new Error("A quoted cell is missing its closing quotation mark.");
  if (!rows.length) throw new Error("Paste at least one row.");
  return rows;
}

function decimal(value: string) {
  if (!/^(?:\d+|\d{1,3}(?:,\d{3})+)(?:\.\d+)?$/.test(value)) return "";
  return value.replaceAll(",", "");
}

export function readQuoteSheet(source: string, items: SalesItem[]): QuoteEntry[] {
  const rows = cells(source);
  const header = rows[0].map((cell) => cell.toLowerCase().replace(/[^a-z]/g, ""));
  const column = (...keys: string[]) => header.findIndex((h) => keys.includes(h));
  const qty = column("qty", "quantity", "units", "count");
  const headed = qty !== -1;
  const part = headed ? column("sku", "part", "partid", "partnumber", "itemid", "item", "product") : 0;
  const desc = headed ? column("description", "name", "itemdescription", "productname") : 3;
  const price = headed ? column("price", "unitprice", "each", "unitpriceusd", "priceeach") : 2;
  if (part < 0 && desc < 0) throw new Error("Add an item, SKU or description column.");
  if (headed && rows.length === 1) throw new Error("Add an item below the column names.");
  return rows.slice(headed ? 1 : 0).map((row, i) => {
    const number = i + (headed ? 2 : 1);
    const code = row[part] ?? "";
    const item = !code ? undefined : items.find((it) => [it.id, it.sku].some((id) => id?.toLowerCase() === code.toLowerCase()));
    const quantity = decimal(row[headed ? qty : 1] ?? "");
    const perUnit = row[price] ? decimal(row[price].replace(/^\$\s*/, "")) : null;
    if (!code && !row[desc]) throw new Error(`Row ${number} needs an item or description.`);
    if (!(Number(quantity) > 0)) throw new Error(`Row ${number} needs a positive quantity.`);
    if (perUnit === "") throw new Error(`Check the unit price in row ${number}.`);
    return {
      ...makeEntry(item, quantity),
      description: item ? row[desc] || item.name : [code, row[desc]].filter(Boolean).join(" · "),
      price: perUnit,
    };
  });
}

function escapePattern(value: string) {
  return value.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
}

export function readInquiry(source: string, items: SalesItem[], customers: SalesCustomer[]) {
  const from = source.match(/^from:[ \t]*(.+)$/im)?.[1]?.trim();
  const email = from?.match(/[^\s<>@,;]+@[^\s<>@,;]+\.[\w-]+/)?.[0];
  const signed = source.match(/(?:^|[.!?]\s+)(?:thanks|thank you|regards|best|sincerely)[,!]?\s+([\p{L}][\p{L}’'-]*(?:[ \t]+[\p{L}][\p{L}’'-]*){1,4})(?=[\s(.,]|$)/imu)?.[1];
  const name = from?.replace(email ?? "", "").replace(/["<>]/g, "").trim() || signed;
  const matches = customers.filter(c => email
    ? email.toLowerCase() === c.email?.trim().toLowerCase()
    : from && name?.toLowerCase() === c.name.trim().toLowerCase());
  const customer = matches.length === 1 ? matches[0] : undefined;
  const title = source.match(/^subject:[ \t]*(.+)$/im)?.[1]?.trim();
  const codes = new Map<string, SalesItem>();
  for (const item of items) {
    for (const key of [item.id, item.sku]) if (key) codes.set(key.toLowerCase(), item);
  }
  const pattern = [...codes.keys()].sort((a, b) => b.length - a.length).map(escapePattern).join("|");
  const lines: QuoteEntry[] = [];
  if (pattern) {
    const identify = new RegExp(`(?<![\\w.-])(${pattern})(?![\\w-])`, "ig");
    for (const line of source.split(/\r?\n/)) {
      if (/^(from|to|subject):/i.test(line)) continue;
      for (const match of line.matchAll(identify)) {
        const before = line.slice(0, match.index);
        const after = line.slice((match.index ?? 0) + match[0].length);
        const quantity = before.match(/(?:^|[^\w.-])([\d,]+(?:\.\d+)?)\s*(?:x|×|ea|of|units? of)?\s*$/i)?.[1]
          ?? after.match(/^\s*(?:x|×|qty|quantity|:)\s*[:=]?\s*([\d,]+(?:\.\d+)?)/i)?.[1];
        lines.push(makeEntry(codes.get(match[0].toLowerCase()), decimal(quantity ?? "")));
      }
    }
  }
  return { customer, sender: { name, email }, title, lines };
}
