import { useMemo, useState } from "react";
import { useQueryClient } from "@tanstack/react-query";
import { bomcadApi, formatApiError } from "../../api/client";
import { countOf } from "../../lib/format";
import { emitNavHints } from "../../lib/navHints";
import { ReceiveFrame, type ReceiverProps } from "../../receive/frame";
import { useAppState } from "../../state/AppStateContext";
import { checkResult, isoDate, type BankCheck } from "./bankCheckWork";
import { chartAccount, paymentRoles } from "./components/PostingAccountSelect";
import { useRegisterAccounts } from "./components/useRegisterAccounts";

/**
 * Brings a bank check into Books: the statement's rows are imported into the bank account the
 * person chooses, where Banking matches them against the register the company already keeps.
 */
export function BankCheckReceiver({ work, tenant, company, finish }: ReceiverProps<BankCheck>) {
  const { navigate } = useAppState();
  const client = useQueryClient();
  const accounts = useRegisterAccounts();
  const [chosen, setAccount] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const check = work.draft;
  const banks = useMemo(() => (accounts.data ?? []).map(chartAccount)
    .filter(account => account.active && paymentRoles.includes(account.role)), [accounts.data]);
  const account = banks.find(entry => entry.code === chosen) ?? banks[0];
  const undated = check.bank.rows.findIndex(row => !isoDate(row.date));
  const review = checkResult(check);

  async function bringIn() {
    if (!account || busy || undated >= 0) return;
    setBusy(true);
    setError("");
    try {
      await bomcadApi.booksOp(tenant, "books.statements.import", {
        company: company.code, account_code: account.code, format: "csv", source_label: check.bank.name,
        lines: check.bank.rows.map(row => ({
          date: isoDate(row.date), description: row.description || row.reference, amount: row.amount,
          ...(row.reference && { check_number: row.reference }),
        })),
      });
      await Promise.all(["books-statements", "books-statement-suggest", "books-reconcile-status", "statements"]
        .map(key => client.invalidateQueries({ queryKey: [key, tenant] })));
      emitNavHints({ "bomcad.books.bankingAction": "feed", "bomcad.books.bankAccount": account.code });
      navigate("books.banking");
      finish();
    } catch (err) {
      setError(formatApiError(err).message);
      setBusy(false);
    }
  }

  return <ReceiveFrame busy={busy} actions={account &&
    <button type="button" className="btn btn-primary" disabled={busy || undated >= 0} onClick={() => void bringIn()}>
      {busy ? "Importing…" : "Import " + countOf(check.bank.rows.length, "bank row")}
    </button>}>
    <section className="receive-summary" aria-label="Bank check">
      <h3>{check.bank.name}</h3>
      <p className="cell-muted">{countOf(check.bank.rows.length, "row")} · {review.bank.length} without a register match on this device</p>
    </section>
    {accounts.isPending ? <p role="status">Finding the bank accounts…</p>
      : !account ? <p role="alert">Add a bank account to {company.name}’s chart of accounts to import a statement.</p>
      : <label className="field">Bank account
        <select className="select" value={account.code} disabled={busy} onChange={event => setAccount(event.target.value)}>
          {banks.map(entry => <option key={entry.code} value={entry.code}>{entry.code} · {entry.name}</option>)}
        </select>
      </label>}
    {undated >= 0 && <p role="alert">Row {undated + 1} of {check.bank.name} has a date Books can’t read: {check.bank.rows[undated].date}.</p>}
    {error && <p role="alert">{error}</p>}
  </ReceiveFrame>;
}
