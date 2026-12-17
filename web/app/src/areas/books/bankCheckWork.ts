import { formatMoney, formatShortDate } from "../../lib/format";
import type { Sheet } from "../../kept/sheet";
import { declareKind, type KeptWork } from "../../kept/work";
import { compareBankFiles, type BankFileRow } from "./bankFileComparison";
import { decimal, moneyString } from "./receiptAmounts";

/** One row of a bank statement or check register as its file had it, the amount to the cent. */
export interface BankRow {
  date: string;
  reference: string;
  description: string;
  amount: string;
}

/** A bank statement and a check register for the same account and period, compared on this device. */
export interface BankCheck {
  bank: { name: string; rows: BankRow[] };
  register: { name: string; rows: BankRow[] };
}

export const blankCheck = (): BankCheck => ({ bank: { name: "", rows: [] }, register: { name: "", rows: [] } });

export const keptRow = (row: BankFileRow): BankRow => ({ ...row, amount: moneyString(row.amount, 2) });
/** The amount in cents, withdrawals below zero, or null when it isn't dollars and cents. */
function cents(amount: string) {
  const units = /^-?\d+(?:\.\d{1,2})?$/.test(amount) ? decimal(amount.replace(/^-/, ""), 2) : null;
  return units === null ? null : amount.startsWith("-") ? -units : units;
}

const fileRow = (row: BankRow): BankFileRow => ({ ...row, amount: cents(row.amount) ?? 0n });

function readRows(value: unknown) {
  const side = value as { name?: unknown; rows?: unknown } | null;
  if (!side || typeof side.name !== "string" || side.name.length > 260 || !Array.isArray(side.rows)) return;
  const rows: BankRow[] = [];
  for (const raw of side.rows as unknown[]) {
    const row = raw as Record<string, unknown> | null;
    if (!row || ![row.date, row.reference, row.description, row.amount].every(part => typeof part === "string")) return;
    const { date, reference, description, amount } = row as unknown as BankRow;
    if (cents(amount) === null) return;
    rows.push({ date, reference, description, amount });
  }
  return { name: side.name, rows };
}

function readCheck(value: unknown): BankCheck | undefined {
  const check = value as { bank?: unknown; register?: unknown } | null;
  const bank = readRows(check?.bank);
  const register = readRows(check?.register);
  return bank && register ? { bank, register } : undefined;
}

/** What the comparison leaves: rows paired by reference and amount, and each side's rows still to review. */
export function checkResult(check: BankCheck) {
  return compareBankFiles(check.bank.rows.map(fileRow), check.register.rows.map(fileRow));
}

export const bankChecks = declareKind<BankCheck>({
  name: "bank-check", noun: "bank check", prefix: "BANK", page: "bank-file-check/", arena: "books",
  title: check => check.bank.name ? "Rows to review · " + check.bank.name : "Rows to review",
  fields: readCheck, problem: () => "", revised: check => check,
});

const money = (amount: bigint) => formatMoney(moneyString(amount, 2));
const rowCells = (row: BankFileRow) => [row.date, row.reference, row.description, money(row.amount)];

/** The rows still to review as paper. It carries the check, never a link: banking stays out of addresses. */
export function checkSheet(work: KeptWork<BankCheck>): Sheet {
  const check = work.draft;
  const result = checkResult(check);
  const columns = ["Date", "Reference", "Description", "Amount"];
  return {
    heading: ["Bank check", work.id, formatShortDate(work.updatedAt.slice(0, 10), true)].join(" · "),
    title: "Rows to review",
    lines: [check.bank.name + " · " + check.register.name],
    figures: [
      { label: "Paired by reference and amount", value: String(result.pairs.length) },
      { label: "Bank rows to review", value: String(result.bank.length) },
      { label: "Register rows to review", value: String(result.register.length), strong: true },
    ],
    tables: [
      { heading: "Bank rows to review", columns, rows: result.bank.map(rowCells), numeric: [3] },
      { heading: "Register rows to review", columns, rows: result.register.map(rowCells), numeric: [3] },
    ],
  };
}

/** The date a statement row gives, as YYYY-MM-DD, or "" when it doesn't read as one. */
export function isoDate(text: string) {
  const value = text.trim();
  const iso = /^(\d{4})-(\d{1,2})-(\d{1,2})$/.exec(value);
  const us = /^(\d{1,2})\/(\d{1,2})\/(\d{2}|\d{4})$/.exec(value);
  const parts = iso ? [iso[1], iso[2], iso[3]] : us ? [us[3].length === 2 ? "20" + us[3] : us[3], us[1], us[2]] : undefined;
  if (!parts) return "";
  const [year, month, day] = parts;
  const date = `${year}-${month.padStart(2, "0")}-${day.padStart(2, "0")}`;
  const parsed = new Date(date + "T00:00:00Z");
  return Number.isFinite(parsed.valueOf()) && parsed.toISOString().slice(0, 10) === date ? date : "";
}
