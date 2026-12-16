import { useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { inBrowserSample } from "../../lib/browserSample";
import { shopInvoices } from "./sampleCounter";
import { bomcadApi } from "../../api/client";
import { currencyMinorUnits, formatMoney } from "../../lib/format";
import type { CounterCredit } from "../../types/counter";
import { type creditAmounts, decimal, moneyString } from "../books/receiptAmounts";
import { creditReference, receiptCreditRows } from "../books/storeCredit";

interface Memo {
  invoice_id: string;
  customer_id: string;
  customer_name: string;
  date: string;
  open_amount: string;
  status: string;
}

export type AvailableCredit = Omit<CounterCredit, "amount"> & { date: string };

export function useCounterCredits(
  tenant: string, company: string, currency: string, date: string, enabled: boolean, customerId?: string,
) {
  const client = useQueryClient();
  return useQuery({
    queryKey: ["books-invoices", tenant, date, company, "counter-credit", currency],
    queryFn: async () => {
      const invoices: Memo[] = inBrowserSample ? shopInvoices(client, tenant) :
        (await bomcadApi.booksOp<{ invoices: Memo[] }>(
          tenant, "books.invoices.list", { company, as_of: date },
        )).invoices;
      const digits = currencyMinorUnits(currency);
      return invoices.flatMap<AvailableCredit>(memo => {
        if (memo.status !== "credit_open" || !memo.open_amount.startsWith("-") || memo.date > date ||
            !memo.customer_id.trim() || !memo.customer_name.trim() || memo.customer_name.toLowerCase() === "walk-in") return [];
        const available = decimal(memo.open_amount.slice(1), digits);
        return available ? [{
          credit_id: memo.invoice_id, customer_id: memo.customer_id, customer_name: memo.customer_name,
          date: memo.date, available: moneyString(available, digits),
        }] : [];
      });
    },
    select: credits => customerId ? credits.filter(memo => memo.customer_id === customerId) : credits,
    enabled,
    retry: false,
  });
}

interface PickerProps {
  currency: string;
  choices: ReturnType<typeof useCounterCredits>;
  changed: boolean;
  onChoose: (credit: AvailableCredit) => void;
}

export function CounterCreditPicker({ currency, choices, changed, onChoose }: PickerProps) {
  const [search, setSearch] = useState("");
  if (choices.isError) return <div className="stock-entry-row">
    <p role="alert">Couldn’t check store credit.</p>
    <button className="btn" type="button" onClick={() => void choices.refetch()}>Retry</button>
  </div>;
  if (choices.isPending || choices.isFetching) return <div role="status">Checking available credit…</div>;
  const terms = search.trim().toLowerCase().split(/\s+/);
  const matches = choices.data.filter(memo => {
    const text = [memo.customer_name, memo.customer_id, memo.credit_id].join(" ").toLowerCase();
    return terms.every(term => text.includes(term));
  });
  return <div className="stock-credit-options">
    {changed && <p role="alert">This credit changed. Choose an available credit to continue.</p>}
    {choices.data.length ? <>
      <label className="field">Find store credit
        <input type="search" className="input" autoComplete="off" placeholder="Customer or credit number"
          value={search} onChange={event => setSearch(event.target.value)} />
      </label>
      {matches.length ? (
        <div className="stock-credit-results">
          {matches.map(memo => <button key={memo.credit_id} type="button" className="stock-credit-option"
            onClick={() => onChoose(memo)}>
            <span>{memo.customer_name}</span>
            <strong className="money">{formatMoney(memo.available, currency)}</strong>
            <span className="cell-muted">{creditReference(memo.credit_id, memo.date)}</span>
          </button>)}
        </div>
      ) : <div role="status">No available credit matches this name or number.</div>}
    </> : <div role="status">No store credit available.</div>}
  </div>;
}

type SummaryProps = { currency: string } & (
  | { credit: AvailableCredit; preview?: ReturnType<typeof creditAmounts>; onChange: () => void }
  | { credit: CounterCredit; issued?: string; onChange?: never }
);

export function CounterCreditSummary(props: SummaryProps) {
  const { credit, currency, onChange } = props;
  const issued = props.onChange ? props.credit.date : props.issued;
  const rows = !props.onChange ? receiptCreditRows(props.credit, currency) : props.preview ? [
    { label: "Credit to use", value: formatMoney(props.preview.amount, currency) },
    { label: "Credit after sale", value: formatMoney(props.preview.remaining, currency) },
  ] : [];
  return <div className="stock-credit" aria-live="polite">
    <div className="stock-entry-row">
      <div>
        <strong>{credit.customer_name}</strong>
        <div className="cell-muted">{creditReference(credit.credit_id, issued)}</div>
      </div>
      {onChange && <button className="btn btn-ghost" type="button" onClick={onChange}>Change credit</button>}
    </div>
    {onChange && <div className="stock-entry-row">
      <span>Credit available</span><span className="money">{formatMoney(credit.available, currency)}</span>
    </div>}
    {rows.map(({ label, value }, i) => <div className="stock-entry-row" key={label}>
      <span>{label}</span>
      {i === 0 ? <strong className="money">{value}</strong> : <span className="money">{value}</span>}
    </div>)}
  </div>;
}
