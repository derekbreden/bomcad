import { formatMoney, formatShortDate } from "../../lib/format";
import { emitNavHints } from "../../lib/navHints";
import { useAppState } from "../../state/AppStateContext";
import type { Entry } from "./marginFacts";

export function useOpenInvoice() {
  const { navigate } = useAppState();
  return (document: Pick<Entry, "reference" | "date">) => {
    emitNavHints({ "bomcad.books.focusInvoiceId": document.reference, "bomcad.books.invoiceDate": document.date });
    navigate("books.money-in");
  };
}

export function InvoiceBalance({ account, currency, records }: {
  account: NonNullable<Entry["receivable"]>;
  currency: string;
  records?: Entry[];
}) {
  const remaining = Number(account.open_amount);
  const open = remaining === 0 ? "Settled" : remaining < 0 ? formatMoney(-remaining, currency) + " credit"
    : remaining === Number(account.total) ? "Open" : formatMoney(remaining, currency) + " open";
  const applied = account.credits.filter(credit => !records?.some(entry =>
    entry.kind === "credit" && entry.reference === credit.reference));
  return <>
    <small>Invoice total {formatMoney(account.total, currency)} · <strong>{open}</strong>
      {remaining > 0 && " · Due " + formatShortDate(account.due_date, true)}</small>
    {applied.map((credit, index) => <small key={index}>
      Credit {credit.reference} · {formatMoney(credit.amount, currency)} applied {formatShortDate(credit.date, true)}
    </small>)}
  </>;
}
