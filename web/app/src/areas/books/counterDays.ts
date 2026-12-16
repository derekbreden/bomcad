import { currencyMinorUnits } from "../../lib/format";
import type { CounterSale } from "./invoicePdf";
import { decimal } from "./receiptAmounts";

interface Invoice {
  id: string;
  issueDate: string;
  total: string;
  paid?: string;
  taxAmount?: string;
  counterSale?: Pick<CounterSale, "company" | "plant" | "currency" | "payment" | "returns">;
}

export interface CounterDay {
  key: string;
  date: string;
  company: string;
  plant: string;
  currency: string;
  digits: number;
  cash: bigint;
  card: bigint;
  tax: bigint;
  credit: bigint;
  entries: { id: string; kind: "Cash" | "Card" | "Store credit"; amount: bigint; source?: string }[];
  unresolved: string[];
}

export function counterDays(invoices: Invoice[]) {
  const documents = new Map(invoices.map(row => [row.id, row]));
  const days = new Map<string, CounterDay>();
  for (const row of invoices) {
    if (!row.counterSale) continue;
    const { company, currency, plant, returns, payment } = row.counterSale;
    const digits = currencyMinorUnits(currency);
    function forDate(date: string): CounterDay {
      const key = JSON.stringify([date, company, plant, currency]);
      if (!days.has(key)) days.set(key, {
        key, date, company, plant, currency, digits, cash: 0n, card: 0n, tax: 0n, credit: 0n,
        entries: [], unresolved: [],
      });
      return days.get(key)!;
    }
    const day = forDate(row.issueDate);
    const amount = decimal(row.paid ?? "", digits);
    const tax = decimal(row.taxAmount ?? "", digits);
    if (!amount || amount !== decimal(row.total, digits) || tax === null || tax > amount ||
        (payment !== "cash" && payment !== "card")) {
      day.unresolved.push(row.id);
    } else {
      day[payment] += amount;
      day.tax += tax;
      day.entries.push({ id: row.id, kind: payment === "cash" ? "Cash" : "Card", amount });
    }
    for (const { credit_id: id, date } of returns ?? []) {
      const memo = documents.get(id);
      const credit = memo?.total.startsWith("-") && memo.issueDate === date && decimal(memo.total.slice(1), digits);
      const issued = forDate(date);
      if (!credit) issued.unresolved.push(id);
      else {
        issued.credit += credit;
        issued.entries.push({ id, kind: "Store credit", amount: credit, source: row.id });
      }
    }
  }
  return [...days.values()].sort((a, b) => b.date.localeCompare(a.date) || a.key.localeCompare(b.key));
}

export function countCash(day: CounterDay, opening: string, takenOut: string, counted: string) {
  const start = decimal(opening.trim(), day.digits);
  const removed = decimal(takenOut.trim() || "0", day.digits);
  const end = decimal(counted.trim(), day.digits);
  const expected = start === null || removed === null || day.unresolved.length ? null : start + day.cash - removed;
  const variance = expected === null || expected < 0n || end === null ? null : end - expected;
  return { start, removed, end, expected, variance };
}
