import { currencyMinorUnits, formatShortDate } from "../../lib/format";
import type { CounterSale } from "../../types/counter";
import { decimal } from "./receiptAmounts";

interface Invoice {
  id: string;
  issueDate: string;
  total: string;
  paid?: string;
  credited?: string;
  taxAmount?: string;
  counterSale?: Pick<CounterSale, "company" | "plant" | "currency" | "payment" | "returns" | "credit" | "cash_tendered" | "cash_amount" | "card_amount">;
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
  creditUsed: bigint;
  taxReturned: bigint;
  entries: {
    id: string; kind: "Cash" | "Card" | "Split" | "Store credit"; amount: bigint;
    source?: string; used?: bigint; memo?: string; tendered?: bigint;
  }[];
  unresolved: string[];
}

export function counterDayLabel(day: CounterDay, includeCompany = false) {
  return [formatShortDate(day.date, true), includeCompany && day.company, day.plant, day.currency].filter(Boolean).join(" · ");
}

export function counterDocuments<T extends Invoice>(invoices: T[]) {
  const memos = new Set<string>();
  for (const invoice of invoices) {
    for (const returned of invoice.counterSale?.returns ?? []) memos.add(returned.credit_id);
  }
  return invoices.filter(row => row.counterSale || memos.has(row.id));
}

export function counterDays(invoices: Invoice[]) {
  const documents = new Map(invoices.map(row => [row.id, row]));
  const days = new Map<string, CounterDay>();
  for (const row of invoices) {
    if (!row.counterSale) continue;
    const { company, currency, plant, returns, payment, credit: applied } = row.counterSale;
    const digits = currencyMinorUnits(currency);
    function forDate(date: string): CounterDay {
      const key = JSON.stringify([date, company, plant, currency]);
      if (!days.has(key)) days.set(key, {
        key, date, company, plant, currency, digits, cash: 0n, card: 0n, tax: 0n, credit: 0n, creditUsed: 0n, taxReturned: 0n,
        entries: [], unresolved: [],
      });
      return days.get(key)!;
    }
    const day = forDate(row.issueDate);
    const amount = decimal(row.paid ?? "", digits);
    const cash = row.counterSale.cash_tendered;
    const tendered = cash == null ? undefined : decimal(cash, digits);
    const tax = decimal(row.taxAmount ?? "", digits);
    const total = decimal(row.total, digits);
    const used = applied ? decimal(applied.amount, digits) : 0n;
    const credited = decimal(row.credited ?? "0", digits);
    const cashAmt = row.counterSale.cash_amount == null ? undefined : decimal(row.counterSale.cash_amount, digits);
    const cardAmt = row.counterSale.card_amount == null ? undefined : decimal(row.counterSale.card_amount, digits);
    const splitValid = payment !== "split" || (
      cashAmt !== undefined && cashAmt !== null && cashAmt > 0n &&
      cardAmt !== undefined && cardAmt !== null && cardAmt > 0n &&
      amount !== null && cashAmt + cardAmt === amount
    );
    const cashRequired = payment === "split" ? (cashAmt ?? 0n) : (amount ?? 0n);
    if (!total || amount === null || used === null || credited !== used || total !== amount + used ||
        tax === null || tax > total || (applied && !used) || tendered === null || !splitValid ||
        (tendered !== undefined && ((payment !== "cash" && payment !== "split") || tendered < cashRequired)) ||
        (payment === "credit" ? amount !== 0n : !amount || !["cash", "card", "split"].includes(payment))) {
      day.unresolved.push(row.id);
    } else {
      if (payment === "split") {
        day.cash += cashAmt!;
        day.card += cardAmt!;
      } else if (payment !== "credit") {
        day[payment] += amount;
      }
      day.creditUsed += used;
      day.tax += tax;
      day.entries.push({
        id: row.id,
        kind: payment === "cash" ? "Cash" : payment === "card" ? "Card" : payment === "split" ? "Split" : "Store credit",
        amount: total, used, memo: applied?.credit_id, tendered,
      });
    }
    for (const { credit_id: id, date } of returns ?? []) {
      const memo = documents.get(id);
      const credit = memo?.total.startsWith("-") && memo.issueDate === date && decimal(memo.total.slice(1), digits);
      const issued = forDate(date);
      const taxReturned = decimal((memo?.taxAmount ?? "0").replace(/^-/, ""), digits);
      if (!credit || taxReturned === null || taxReturned > credit) issued.unresolved.push(id);
      else {
        issued.credit += credit;
        issued.taxReturned += taxReturned;
        issued.entries.push({ id, kind: "Store credit", amount: credit, source: row.id });
      }
    }
  }
  return [...days.values()].sort((a, b) => b.date.localeCompare(a.date) || a.key.localeCompare(b.key));
}

export function afterReturns(day: CounterDay) {
  const gross = day.cash + day.card + day.creditUsed;
  const tax = day.tax - day.taxReturned;
  const total = gross - day.credit;
  return { gross, total, tax, beforeTax: total - tax };
}

export function countCash(day: CounterDay, opening: string, takenOut: string, counted: string) {
  const start = decimal(opening.trim(), day.digits);
  const removed = decimal(takenOut.trim() || "0", day.digits);
  const end = decimal(counted.trim(), day.digits);
  const expected = start === null || removed === null || day.unresolved.length ? null : start + day.cash - removed;
  const variance = expected === null || expected < 0n || end === null ? null : end - expected;
  return { start, removed, end, expected, variance };
}
