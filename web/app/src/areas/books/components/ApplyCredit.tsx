import { useState } from "react";
import { useQueryClient } from "@tanstack/react-query";
import { bomcadApi, formatApiError } from "../../../api/client";
import { DrawerModal } from "../../../components/DrawerModal";
import { currencyMinorUnits, formatMoney, formatShortDate, parseDecimal, todayIsoDate } from "../../../lib/format";
import { useAppState } from "../../../state/AppStateContext";
import "./ApplyCredit.css";
import type { InvoiceModalInvoiceSummary as Document } from "./InvoiceModals";

interface Account {
  credits: Document[];
  invoices: Document[];
}

export function creditAccounts(rows: Document[]) {
  const customers = new Map<string, Account>();
  const accounts = new Map<string, Account>();
  for (const row of rows) {
    const balance = parseDecimal(row.balanceDue);
    if (!row.customerId || !balance) continue;
    const key = JSON.stringify([row.customerId, row.customer]);
    const account = customers.get(key) ?? { credits: [], invoices: [] };
    (balance < 0 ? account.credits : account.invoices).push(row);
    customers.set(key, account);
  }
  for (const account of customers.values()) {
    if (!account.credits.length || !account.invoices.length) continue;
    for (const row of [...account.credits, ...account.invoices]) accounts.set(row.id, account);
  }
  return accounts;
}

interface Props {
  account: Account;
  source: Document;
  currency: string;
  onClose: () => void;
  onPosted: (date: string, id: string) => void;
}

export function ApplyCredit({ account, source, currency, onClose, onPosted }: Props) {
  const { activeTenant, pushToast } = useAppState();
  const client = useQueryClient();
  const fromMemo = parseDecimal(source.balanceDue) < 0;
  const options = fromMemo ? account.invoices : account.credits;
  const [id, setId] = useState(() => options.length === 1 ? options[0].id : "");
  const other = options.find(row => row.id === id);
  const memo = fromMemo ? source : other;
  const invoice = fromMemo ? other : source;
  const earliest = [source.issueDate ?? "", other?.issueDate ?? ""].sort()[1];
  const [day, setDay] = useState<string>();
  const date = day ?? [earliest, todayIsoDate()].sort()[1];
  const [entry, setEntry] = useState<string>();
  const [error, setError] = useState("");
  const [busy, setBusy] = useState(false);
  const available = -parseDecimal(memo?.balanceDue);
  const due = parseDecimal(invoice?.balanceDue);
  const limit = Math.min(available, due);
  const digits = currencyMinorUnits(currency);
  const amount = entry ?? (other ? limit.toFixed(digits) : "");
  const value = Number(amount);
  const valid = value > 0 && value <= limit && value === Number(value.toFixed(digits));
  const money = (n: number) => formatMoney(n, currency);
  const label = fromMemo ? "Invoice" : "Credit memo";
  async function submit(event: React.FormEvent) {
    event.preventDefault();
    if (busy || !invoice || !memo || !date || date < earliest || !valid) return;
    setBusy(true);
    try {
      const result = await bomcadApi.booksOp<{ credit_remaining: string; balance_due: string }>(
        activeTenant, "books.invoices.apply_credit", {
          invoice_id: invoice.id, credit_id: memo.id, date, amount: value.toFixed(digits),
          available: available.toFixed(digits), balance_due: invoice.balanceDue,
        },
      );
      await Promise.all(["books-invoices", "overview", "statements"].map(key =>
        client.invalidateQueries({ queryKey: [key, activeTenant] })));
      pushToast({ tone: "ok", title: `Applied ${money(value)} to ${invoice.id}`,
        detail: `${formatMoney(result.credit_remaining, currency)} left on ${memo.id} · ${formatMoney(result.balance_due, currency)} due` });
      onPosted(date, memo.id);
      onClose();
    } catch (err) {
      setError(formatApiError(err).message);
      void client.invalidateQueries({ queryKey: ["books-invoices", activeTenant] });
      setBusy(false);
    }
  }
  return <DrawerModal open title="Use credit" width="md" testId="use-credit" onClose={() => { if (!busy) onClose(); }}
    footer={<>
      <button type="button" className="btn" disabled={busy} onClick={onClose}>Cancel</button>
      <button type="submit" form="use-credit-form" className="btn btn-primary" disabled={busy || !valid || !date || date < earliest}>
        {busy ? "Applying…" : valid ? "Apply " + money(value) : "Apply credit"}
      </button>
    </>}>
    <form id="use-credit-form" className="use-credit" onSubmit={submit} onChange={() => setError("")}>
      <div><strong>{source.customer}</strong>
        <div className="cell-muted">{fromMemo ? "Credit memo" : "Invoice"} {source.id} · {money(Math.abs(parseDecimal(source.balanceDue)))} {fromMemo ? "available" : "due"}</div>
      </div>
      <div className="field">
        <label htmlFor="credit-other">{label}</label>
        <select id="credit-other" className="select" value={id} required disabled={busy}
          onChange={e => { setId(e.target.value); setEntry(undefined); setDay(undefined); }}>
          {options.length > 1 && <option value="">Choose {fromMemo ? "an invoice" : "a credit memo"}</option>}
          {options.map(row => <option key={row.id} value={row.id}>
            {row.id} · {formatShortDate(row.issueDate, true)} · {money(Math.abs(parseDecimal(row.balanceDue)))}
          </option>)}
        </select>
      </div>
      <div className="form-grid">
        <div className="field">
          <label htmlFor="credit-use-amount">Credit to use</label>
          <input id="credit-use-amount" type="number" inputMode="decimal" className="input mono" required
            min={10 ** -digits} step={10 ** -digits} max={limit} disabled={busy || !other} value={amount} onChange={e => setEntry(e.target.value)} />
        </div>
        <div className="field">
          <label htmlFor="credit-use-date">Date</label>
          <input id="credit-use-date" type="date" className="input" min={earliest} value={date} disabled={busy}
            onChange={e => setDay(e.target.value)} required />
        </div>
      </div>
      {other && !valid && <div role="alert">Enter an amount up to {money(limit)}.</div>}
      {valid && invoice && memo && <dl aria-live="polite">
        <dt>Due on {invoice.id}</dt><dd className="money">{money(due - value)}</dd>
        <dt>Credit left on {memo.id}</dt><dd className="money">{money(available - value)}</dd>
      </dl>}
      {error && <p role="alert">{error}</p>}
    </form>
  </DrawerModal>;
}
