import { useQuery, useQueryClient } from "@tanstack/react-query";
import { inBrowserSample } from "../../lib/browserSample";
import type { JournalEntryView } from "../../types/domain";
import type seed from "./cedarRidge.json";

export type Orchard = Omit<typeof seed, "register"> & { register: JournalEntryView[] };
const cents = (value = "0") => Math.round(Number(value) * 100);
const dollars = (value: number) => (value / 100).toFixed(2);

export function addOrchardDeposit(books: Orchard, deposit: JournalEntryView): Orchard {
  const { from, to } = books.report.cash;
  if (deposit.date < from || deposit.date > to) throw new Error("Choose a date in the sample year.");
  const changes = new Map<string, number>();
  for (const line of deposit.lines) {
    changes.set(line.account, (changes.get(line.account) ?? 0) + cents(line.credit) - cents(line.debit));
  }
  const bank = books.accounts.find((account) => account.role === "bank")!;
  if (changes.get(bank.code) !== -cents(deposit.account_delta) || [...changes.values()].reduce((sum, n) => sum + n, 0)) {
    throw new Error("The deposit amount must match its lines.");
  }
  const report = structuredClone(books.report);
  for (const statement of Object.values(report)) {
    let income = 0;
    let expenses = 0;
    for (const part of [statement.part_i_income, statement.part_ii_expenses]) {
      const sales = part === statement.part_i_income;
      for (const row of part) {
        if (!row.accounts) continue;
        let delta = 0;
        for (const account of row.accounts) {
          const movement = changes.get(account.account_code) ?? 0;
          const amount = sales ? movement : -movement;
          account.amount = dollars(cents(account.amount) + amount);
          delta += amount;
        }
        row.amount = dollars(cents(row.amount) + delta);
        if (sales) income += delta;
        else expenses += delta;
      }
    }
    if (income - expenses !== cents(deposit.account_delta)) throw new Error("Choose a sales or fee account in the sample.");
    statement.gross_farm_income_line_9 = dollars(cents(statement.gross_farm_income_line_9) + income);
    statement.total_farm_expenses_line_33 = dollars(cents(statement.total_farm_expenses_line_33) + expenses);
    statement.net_farm_profit_line_34 = dollars(cents(statement.net_farm_profit_line_34) + income - expenses);
    statement.total_comprehensive_net_income = dollars(cents(statement.total_comprehensive_net_income) + income - expenses);
  }
  const register = [deposit, ...books.register].sort((a, b) => b.date.localeCompare(a.date));
  let balance = 0;
  for (let i = register.length - 1; i >= 0; i--) {
    const entry = register[i];
    balance += cents(entry.account_delta);
    register[i] = { ...entry, running_balance: dollars(balance) };
  }
  return { ...books, report, register };
}

const key = ["browser-orchard"];
export function useOrchard() {
  const client = useQueryClient();
  const query = useQuery<Orchard>({
    queryKey: key, enabled: inBrowserSample, staleTime: Infinity, gcTime: Infinity,
    queryFn: async () => (await import("./cedarRidge.json")).default,
  });
  return {
    books: query.data, isError: query.isError, retry: query.refetch,
    deposit: (entry: JournalEntryView) => client.setQueryData<Orchard>(key, (books) => books && addOrchardDeposit(books, entry)),
  };
}
