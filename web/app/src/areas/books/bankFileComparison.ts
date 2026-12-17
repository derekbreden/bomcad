import { headerRow, headings, type Table } from "../../lib/table/table";
import { decimal } from "./receiptAmounts";

export interface BankFileRow {
  date: string;
  reference: string;
  description: string;
  amount: bigint;
}

const dates = ["date", "transactiondate", "postingdate", "posteddate"];
const amounts = ["amount", "amountusd", "netamount"];
const key = (heading: string) => heading.toLowerCase().replace(/[^a-z]/g, "");

export function readBankFile(table: Table, name: string): BankFileRow[] {
  const at = headerRow(table, heading => [...dates, ...amounts].includes(key(heading)));
  const headers = headings(table, at).map(key);
  const column = (...labels: string[]) => headers.findIndex(header => labels.includes(header));
  const date = column(...dates);
  const amount = column(...amounts);
  const reference = column("reference", "referencenumber", "check", "checknumber", "checkno", "number");
  const description = column("description", "memo", "payee");
  const lines = table.rows.slice(at + 1);
  if (at < 0 || date < 0 || amount < 0) throw new Error(name + " needs Date and Amount columns.");
  if (!lines.length) throw new Error(name + " has no transaction rows.");
  return lines.map((row, index) => {
    const raw = row[amount] ?? "";
    const signed = raw.replace(/^\((.+)\)$/, "-$1").replace(/^(-?)\$\s*/, "$1");
    const valid = /^-?(?:\d+|\d{1,3}(?:,\d{3})+)(?:\.\d+)?$/.test(signed);
    const absolute = valid ? decimal(signed.replace(/^-/, "").replaceAll(",", ""), 2) : null;
    if (absolute === null || !row[date]) throw new Error(`${name}, row ${table.numbers[at + 1 + index]} needs a date and a dollar amount.`);
    return {
      date: row[date], reference: row[reference] ?? "", description: row[description] ?? "",
      amount: signed.startsWith("-") ? -absolute : absolute,
    };
  });
}

export function compareBankFiles(bank: BankFileRow[], register: BankFileRow[]) {
  const key = (row: BankFileRow) => row.reference && JSON.stringify([
    row.reference.toUpperCase().replace(/^0+(?=\d+$)/, ""), row.amount.toString(),
  ]);
  const counts = (rows: BankFileRow[]) => {
    const entries = new Map<string, BankFileRow[]>();
    for (const row of rows) {
      const id = key(row);
      if (!id) continue;
      const group = entries.get(id);
      if (group) group.push(row);
      else entries.set(id, [row]);
    }
    return entries;
  };
  const bankRefs = counts(bank);
  const registerRefs = counts(register);
  const matched = new Set<BankFileRow>();
  const pairs: [BankFileRow, BankFileRow][] = [];
  for (const row of bank) {
    const id = key(row);
    const same = registerRefs.get(id);
    if (bankRefs.get(id)?.length === 1 && same?.length === 1) {
      pairs.push([row, same[0]]);
      matched.add(row);
      matched.add(same[0]);
    }
  }
  return { pairs, bank: bank.filter(row => !matched.has(row)), register: register.filter(row => !matched.has(row)) };
}
