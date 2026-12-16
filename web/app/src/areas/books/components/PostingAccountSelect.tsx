import { useMemo, type SelectHTMLAttributes } from "react";
import type { BooksAccountDto } from "../../../types/domain";
import { useRegisterAccounts } from "./useRegisterAccounts";

export function chartAccount(a: Pick<BooksAccountDto, "code" | "name"> & Partial<BooksAccountDto>) {
  return {
    code: a.code,
    name: a.name || a.code,
    role: (a.role ?? "other").toLowerCase(),
    accountType: (a.account_type ?? "").toLowerCase(),
    balance: a.balance ?? "0.00",
    active: a.active !== false,
    taxLineHint: a.tax_line_hint ?? undefined,
  };
}

export type ChartAccount = ReturnType<typeof chartAccount>;
type Account = Pick<ChartAccount, "code" | "name" | "role">;

export function usePostingAccounts(enabled = true) {
  const { data } = useRegisterAccounts(undefined, enabled);
  return useMemo(() => (data ?? []).filter(a => a.active !== false).map(chartAccount), [data]);
}

export function accountLabel(account: Pick<Account, "code" | "name">) {
  return `${account.code} — ${account.name}`;
}

export const paymentRoles = ["bank", "credit_card", "operating_loc"];
export const depositRoles = ["bank", "undeposited_funds", "processor_clearing"];

interface PostingAccountSelectProps extends SelectHTMLAttributes<HTMLSelectElement> {
  accounts: Account[];
  roles?: string[];
  value: string;
  label?: (account: Account) => string;
}

export function PostingAccountSelect({
  accounts, roles, label = accountLabel, value, ...props
}: PostingAccountSelectProps) {
  const choices = roles ? accounts.filter(a => roles.includes(a.role)) : accounts;
  const selected = choices.some(a => a.code === value);
  return (
    <select className="select mono" value={selected ? value : ""} required {...props}>
      {!selected && <option value="" disabled>{choices.length ? "Choose an account" : "No available accounts"}</option>}
      {choices.map(a => <option key={a.code} value={a.code}>{label(a)}</option>)}
    </select>
  );
}
