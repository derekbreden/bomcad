import { currencyMinorUnits } from "../../lib/format";
import { decimal, inventoryValue, moneyString } from "../books/receiptAmounts";
import { headerRow, headings, type Table } from "../../lib/table/table";
import type { ItemRecord } from "../../types/domain";

export type RequestedPart = { item: ItemRecord; order: number };
export type BidLine = { price: string; date: string };
/** A supplier's offer for every requested part, and the purchase order placed from it. */
export type SupplierBid = { supplier: string; lines: BidLine[]; placed?: { id: string; status: string } };
export const supplierHeaders = (currency: string) => ["Part", "Description", "Quantity", "Unit", "Delivered unit price " + currency, "Delivery date"];
export const supplierCell = (value: string) => /^\s*[=+@-]/.test(value) ? "'" + value : value;

export function validDay(date: string) {
  if (!/^\d{4}-\d{2}-\d{2}$/.test(date)) return false;
  const parsed = new Date(date + "T00:00:00Z");
  return Number.isFinite(parsed.getTime()) && parsed.toISOString().slice(0, 10) === date;
}

export function priceBid(parts: RequestedPart[], lines: BidLine[], currency: string) {
  if (!parts.length || parts.length !== lines.length) return;
  const digits = currencyMinorUnits(currency);
  let total = 0n;
  let last = "";
  for (const [i, line] of lines.entries()) {
    const price = decimal(line.price, 6);
    const qty = decimal(String(parts[i].order), 6);
    if (!price || !qty || !validDay(line.date)) return;
    total += inventoryValue(qty, price, digits);
    if (line.date > last) last = line.date;
  }
  if (total <= 0n || total > BigInt(Number.MAX_SAFE_INTEGER)) return;
  return { total: moneyString(total, digits), last };
}

export function readSupplierReply(table: Table, parts: RequestedPart[], currency: string) {
  const required = supplierHeaders(currency);
  const at = headerRow(table, heading => required.includes(heading));
  const headers = headings(table, at);
  const rows = table.rows.slice(at + 1), numbers = table.numbers.slice(at + 1);
  const columns = required.map(heading => headers.indexOf(heading));
  if (at < 0 || columns.includes(-1) || new Set(headers).size !== headers.length) {
    throw new Error("Use the supplier CSV with the original headings and prices in " + currency + ".");
  }
  const offers = new Map<string, BidLine>();
  for (const [i, row] of rows.entries()) {
    const [id, , quantity, unit, price, date] = columns.map(col => row[col] ?? "");
    const part = parts.find(p => supplierCell(p.item.id) === id);
    if (!part || offers.has(id)) throw new Error("Check the part number on row " + numbers[i] + ".");
    if (unit !== supplierCell(part.item.base_unit) || decimal(quantity, 6) !== decimal(String(part.order), 6)) {
      throw new Error("The current request needs " + part.order + " " + part.item.base_unit + " of " + part.item.id + ". Check row " + numbers[i] + ".");
    }
    if (!decimal(price, 6) || !validDay(date)) throw new Error("Enter a positive unit price and a YYYY-MM-DD delivery date on row " + numbers[i] + ".");
    offers.set(id, { price, date });
  }
  return parts.map(p => {
    const offer = offers.get(supplierCell(p.item.id));
    if (!offer) throw new Error("Missing a price for " + p.item.id + ".");
    return offer;
  });
}
