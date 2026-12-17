import { headerRow, headings, type Table } from "../../lib/table/table";
import { decimal } from "./receiptAmounts";

export interface BankFileRow {
  date: string;
  reference: string;
  description: string;
  amount: bigint;
}

const headingKey = (heading: string) => heading.toLowerCase().replace(/[^a-z0-9]/g, "");
const dates = /^(?:transaction|posting|posted|post)?date$/;
const amounts = /^(?:net|signed|transaction)?(?:amount|amt)(?:usd)?$/;
const payments = /^(?:payments?|withdrawals?|debits?|moneyout|outflow)(?:amount|amt)?(?:usd)?$/;
const deposits = /^(?:deposits?|credits?|moneyin|inflow)(?:amount|amt)?(?:usd)?$/;
const references = /^(?:(?:check|cheque|ref|reference)(?:number|no|num)?|check(?:or)?slip|num|number)$/;
const descriptions = ["description", "transactiondescription", "payee", "merchant", "memo", "details"];

function cents(raw: string) {
  const signed = raw.replace(/^\((.+)\)$/, "-$1").replace(/^([+-]?)\$\s*/, "$1");
  if (!/^[+-]?(?:\d+|\d{1,3}(?:,\d{3})+)(?:\.\d+)?$/.test(signed)) return null;
  const absolute = decimal(signed.replace(/^[+-]/, "").replaceAll(",", ""), 2);
  return absolute !== null && signed.startsWith("-") ? -absolute : absolute;
}

export function readBankFile(table: Table, name: string): BankFileRow[] {
  const at = headerRow(table, heading => {
    const key = headingKey(heading);
    return descriptions.includes(key) || [dates, amounts, payments, deposits, references].some(pattern => pattern.test(key));
  });
  const labels = headings(table, at);
  const headers = labels.map(headingKey);
  function column(pattern: RegExp) {
    const found = headers.flatMap((header, i) => pattern.test(header) ? [i] : []);
    if (found.length > 1) throw new Error(`${name} has both “${labels[found[0]]}” and “${labels[found[1]]}”. Keep just one of these columns.`);
    return found[0] ?? -1;
  }
  const date = column(dates);
  const signed = column(amounts);
  const payment = column(payments);
  const deposit = column(deposits);
  const reference = column(references);
  const descriptionColumns = descriptions.map(label => headers.indexOf(label)).filter(i => i >= 0);
  const types = headers.flatMap((header, i) =>
    ["debitcredit", "creditdebit", "type", "transactiontype", "details"].includes(header) ? [i] : []);
  if (date < 0) throw new Error(name + " needs a Date column.");
  const single = signed >= 0 && payment < 0 && deposit < 0;
  const split = signed < 0 && payment >= 0 && deposit >= 0;
  if (!single && !split) {
    throw new Error(name + " needs either one Amount column with negative withdrawals or two columns for payments and deposits.");
  }
  const lines = table.rows.slice(at + 1);
  if (!lines.length) throw new Error(name + " has no transaction rows.");
  return lines.map((row, index) => {
    const where = `${name}, row ${table.numbers[at + 1 + index]}`;
    if (!row[date]) throw new Error(where + " needs a date.");
    if (row.length > headers.length) throw new Error(where + " has more cells than the heading row. Check for extra commas.");
    let amount: bigint;
    if (single) {
      const value = cents(row[signed] ?? "");
      if (!value) throw new Error(where + " needs a nonzero dollar amount.");
      amount = value;
    } else {
      const outgoing = cents(row[payment] || "0");
      const incoming = cents(row[deposit] || "0");
      if (outgoing && outgoing > 0n && incoming === 0n) amount = -outgoing;
      else if (incoming && incoming > 0n && outgoing === 0n) amount = incoming;
      else throw new Error(`${where} needs a positive amount in either “${labels[payment]}” or “${labels[deposit]}”. Leave the other blank or zero.`);
    }
    const opposite = amount > 0n ? /^(debit|dr|withdrawal)$/i : /^(credit|cr|deposit)$/i;
    if (types.some(i => opposite.test(row[i]))) {
      throw new Error(where + " has a transaction type that conflicts with the amount. Check which way the money went.");
    }
    return {
      date: row[date], reference: row[reference] ?? "", description: descriptionColumns.map(i => row[i]).find(Boolean) ?? "", amount,
    };
  });
}

export function compareBankFiles(bank: BankFileRow[], register: BankFileRow[]) {
  const key = (row: BankFileRow) => row.reference.toUpperCase().replace(/^0+(?=\d*$)/, "");
  const unique = (rows: BankFileRow[]) => {
    const entries = new Map<string, BankFileRow | null>();
    for (const row of rows) {
      const id = key(row);
      if (/\d/.test(id)) entries.set(id, entries.has(id) ? null : row);
    }
    return entries;
  };
  const registerRefs = unique(register);
  const matched = new Set<BankFileRow>();
  const pairs: [BankFileRow, BankFileRow][] = [];
  for (const [id, row] of unique(bank)) {
    const same = registerRefs.get(id);
    if (row && same && row.amount === same.amount) {
      pairs.push([row, same]);
      matched.add(row);
      matched.add(same);
    }
  }
  return { pairs, bank: bank.filter(row => !matched.has(row)), register: register.filter(row => !matched.has(row)) };
}
