import { countOf } from "../../lib/format";
import type { CounterSale } from "../../types/counter";
import { decimal, moneyString } from "./receiptAmounts";

export function countedUnit(unit: string) {
  return ["ea", "pair", "set", "pack", "roll"].includes(unit.toLowerCase());
}

export function itemCode(part: string, lot?: string, serial?: string) {
  return [part, lot && "Lot " + lot, serial && "Serial " + serial].filter(Boolean).join(" · ");
}

export function itemQuantity(quantity: string, unit = "ea") {
  const value = quantity.replace(/(\.\d*?)0+$/, "$1").replace(/\.$/, "");
  if (unit.toLowerCase() === "ea") return value;
  return value + " " + unit + (countedUnit(unit) && value !== "1" ? "s" : "");
}

export function quantitySummary(items: { unit: string; quantity: string }[]) {
  const totals = new Map<string, bigint>();
  for (const { quantity, unit } of items) {
    const counted = unit && countedUnit(unit);
    const amount = decimal(quantity, counted ? 0 : 6);
    if (!amount || !unit) return countOf(items.length, "line");
    const key = counted ? "item" : unit;
    totals.set(key, (totals.get(key) ?? 0n) + amount);
  }
  return Array.from(totals, ([unit, total]) => unit === "item"
    ? countOf(Number(total), "item")
    : itemQuantity(moneyString(total, 6), unit)).join(" · ");
}

export function receiptItems<T extends { description: string; quantity: string }>(sale?: CounterSale, lines?: T[]) {
  if (!sale || !lines) return [];
  const seen = new Set<string>();
  const repeated = new Set<string>();
  for (const item of sale.items ?? []) {
    if (seen.has(item.part_id)) repeated.add(item.part_id);
    seen.add(item.part_id);
  }
  return lines.map((line, index) => {
    const stock = sale.items ? sale.items[index] : sale;
    const { part_id: part, lot_id: lot, serial_no: serial, unit, storage_location: shelf } = stock;
    const name = repeated.has(part) ? line.description + " · Line " + (index + 1) : line.description;
    const code = itemCode(part, lot, serial);
    const label = [name, code].filter(Boolean).join(" · ");
    return { ...line, unit, shelf, name, code, label, quantityLabel: itemQuantity(line.quantity, unit) };
  });
}
