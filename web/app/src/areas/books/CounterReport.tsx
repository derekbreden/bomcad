import { useRef, useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { Printer, RefreshCw } from "lucide-react";
import { bomcadApi } from "../../api/client";
import { inBrowserSample } from "../../lib/browserSample";
import { countOf, formatMoney, formatShortDate, todayIsoDate } from "../../lib/format";
import { emitNavHints } from "../../lib/navHints";
import { useAppState } from "../../state/AppStateContext";
import { shopInvoices } from "../operations/sampleCounter";
import { extractLiveInvoices } from "./MoneyInView";
import { CountDraft, useCountDraft } from "./components/CountDraft";
import { CounterTotals } from "./components/CounterTotals";
import { printLedgerTable } from "./components/booksExportUtils";
import { afterReturns, counterDays, type CounterDay } from "./counterDays";
import { decimal, moneyString } from "./receiptAmounts";
import { itemQuantity, receiptItems } from "./receiptItems";
import "./counterReport.css";

export function useCounterReport(enabled: boolean) {
  const { activeTenant, activeCompany: company, liveAuthenticated } = useAppState();
  const client = useQueryClient();
  const date = todayIsoDate();
  return useQuery({
    queryKey: ["books-invoices", activeTenant, date, company, "counter-report"],
    queryFn: async () => {
      const records = inBrowserSample ? shopInvoices(client, activeTenant) :
        await bomcadApi.booksOp<unknown>(activeTenant, "books.invoices.list", { company, as_of: date });
      const invoices = extractLiveInvoices(records);
      if (!invoices) throw new Error("Couldn’t read the receipts.");
      const scoped = invoices.filter(row => !row.counterSale || row.counterSale.company === company);
      return { invoices: scoped, days: counterDays(scoped) };
    },
    enabled: enabled && !!activeTenant && !!company && (inBrowserSample || liveAuthenticated),
    retry: false,
  });
}

type Report = ReturnType<typeof useCounterReport>;
type Invoices = NonNullable<Report["data"]>["invoices"];
const location = (day: CounterDay) => [formatShortDate(day.date, true), day.plant, day.currency].join(" · ");

export function CounterReport({ report }: { report: Report }) {
  const { activeTenantObj, activeTenant, activeCompany, navigate } = useAppState();
  const client = useQueryClient();
  const choice = ["counter-day", activeTenant, activeCompany];
  const [key, setKey] = useState(() => client.getQueryData<string>(choice));
  const days = report.data?.days ?? [];
  const day = days.find(current => current.key === key) ?? days[0];
  const refresh = () => void report.refetch();
  const name = activeTenantObj?.legal_name || activeTenant;
  const shelf = () => {
    emitNavHints({ "bomcad.inventory.tab": "shelf" });
    navigate("ops.inventory");
  };
  return <section className="counter-report">
    <div className="page-header">
      <div className="page-header-left">
        <h1 className="page-title">Daily counter report</h1>
        <span className="cell-muted">{name} · {activeCompany}</span>
      </div>
      <div className="page-actions">
        {days.length > 1 ? <select className="select" aria-label="Day and location" value={day.key}
          onChange={e => { setKey(e.target.value); client.setQueryData(choice, e.target.value); }}>
          {days.map(item => <option key={item.key} value={item.key}>{location(item)}</option>)}
        </select> : day && <strong>{location(day)}</strong>}
        <button type="button" className="btn" onClick={refresh} aria-label="Refresh receipts" title="Refresh receipts" disabled={report.isFetching}>
          <RefreshCw size={14} />
        </button>
      </div>
    </div>
    {report.isError ? <div role="alert">Couldn’t load the receipts. <button className="btn-link" onClick={refresh}>Try again</button></div>
      : report.isPending ? <p role="status">Loading receipts…</p> : day
        ? <SalesDay key={day.key} day={day} invoices={report.data.invoices} name={name} busy={report.isFetching} refresh={refresh} />
        : <div className="card"><div className="card-body">
          <h2 className="card-title">No counter sales yet</h2>
          <p>Choose an item on the shelf and record its sale to see the first receipt here.</p>
          <button className="btn btn-primary" type="button" onClick={shelf}>Sell from the shelf</button>
        </div></div>}
  </section>;
}

function SalesDay({ day, invoices, name, busy, refresh }: {
  day: CounterDay; invoices: Invoices; name: string; busy: boolean; refresh: () => void;
}) {
  const { navigate } = useAppState();
  const draft = useCountDraft(day, "Card");
  const terminalInput = useRef<HTMLInputElement>(null);
  const batch = draft.count.counted;
  const [printError, setPrintError] = useState(false);
  const { cash, card, creditUsed, credit, tax, digits, currency } = day;
  const records = new Map(invoices.map(row => [row.id, row]));
  const amount = (n: bigint) => formatMoney(moneyString(n, digits), currency);
  const receipts = day.entries.filter(e => !e.source);
  const issued = day.entries.flatMap(({ id, amount, source }) => {
    if (!source) return [];
    const sale = records.get(source);
    const returned = sale?.counterSale?.returns?.find(item => item.credit_id === id);
    const line = receiptItems(sale?.counterSale, sale?.lines)[(returned?.line_no ?? 1) - 1];
    return [{ id, amount, source, date: formatShortDate(sale?.issueDate, true),
      item: line && returned ? itemQuantity(returned.quantity, line.unit) + " × " + line.label : sale?.counterSale?.part_id }];
  });
  const net = afterReturns(day);
  const { gross } = net;
  const complete = day.unresolved.length === 0;
  const terminal = decimal(batch.trim(), digits);
  const variance = !complete || busy || draft.changed || terminal === null ? null : terminal - card;
  const canPrint = complete && !busy && (!batch || variance !== null);
  const match = variance === null ? "" : !variance ? "Card totals match" :
    variance < 0n ? amount(-variance) + " short" : amount(variance) + " over";
  const openDocument = (id: string) => {
    const date = records.get(id)?.issueDate;
    if (!date) return;
    emitNavHints({ "bomcad.books.focusInvoiceId": id, "bomcad.books.invoiceDate": date });
    navigate("books.money-in");
  };
  const link = (id: string) => records.has(id)
    ? <button type="button" className="btn-link" onClick={() => openDocument(id)}>{id}</button>
    : id;
  const rows = receipts.map(entry => {
    const invoice = records.get(entry.id)!;
    const items = receiptItems(invoice.counterSale, invoice.lines).map(line => ({
      label: line.label, detail: line.quantityLabel + " × " + formatMoney(line.unit_price, currency),
    }));
    if (!items.length) items.push({ label: invoice.counterSale?.part_id ?? entry.id, detail: "" });
    const used = entry.used ?? 0n;
    const payment = entry.amount === used ? "" : entry.kind + (used ? " " + amount(entry.amount - used) : "");
    const applied = used ? "Store credit " + amount(used) : "";
    return {
      id: entry.id, items, payment, applied, memo: entry.memo,
      tax: formatMoney(invoice.taxAmount, currency), total: amount(entry.amount),
    };
  });
  const summary = [
    [credit ? "Gross sales with tax" : "Sales including tax", gross],
    ["Cash received", cash],
    ["Card payments", card],
    ["Store credit used", creditUsed],
    ["Tax included", tax],
  ] as const;
  const figures = issued.length ? [
    ...summary, ["Return credits issued", credit] as const,
    ["After returns with tax", net.total] as const, ["Tax after returns", net.tax] as const,
  ] : summary;
  function print() {
    if (!canPrint) return;
    const table = printLedgerTable({
      title: "Daily counter report" + (inBrowserSample ? " · Sample" : ""),
      subtitle: [name, day.company, location(day)].join(" · "),
      headers: ["Record", "Item", "Payment", "Tax", "Amount"],
      rightAlignCols: [3, 4],
      rows: [
        ...rows.map(row => [row.id, row.items.map(item => [item.label, item.detail].filter(Boolean).join(" · ")).join(", "),
          [row.payment, row.applied, row.memo].filter(Boolean).join(" · "), row.tax, row.total]),
        ...figures.map(([title, value]) => [title, "", "", "", amount(value)]),
        ["Cash and cards", "", "", "", amount(cash + card)],
        [credit ? "Net sales before tax" : "Sales before tax", "", "", "", amount(net.beforeTax)],
        ...(terminal !== null ? [["Card terminal (draft)", match, "", "", amount(terminal)]] : []),
        ...issued.map(e => [e.id, [e.item, "Return on " + e.source + " · " + e.date].filter(Boolean).join(" · "),
          "Store credit issued", "", amount(e.amount)]),
      ],
    });
    setPrintError(!table);
  }
  return <>
    {!complete && <div className="banner banner-warn" role="alert">
      <strong>Check these records before closing the day</strong>
      {day.unresolved.map(id => <span key={id}>{link(id)}</span>)}
    </div>}
    {complete && <dl className="counter-numbers">
      {figures.map(([title, value]) => <div key={title}><dt>{title}</dt><dd>{amount(value)}</dd></div>)}
    </dl>}
    <section className="card">
      <div className="card-header">
        <h2 className="card-title">{countOf(rows.length, "receipt")}</h2>
        <div className="card-header-side">
          {complete && !busy && draft.changed && <button type="button" className="btn-link"
            aria-controls="counter-batch" onClick={() => terminalInput.current?.focus()}>Recheck terminal</button>}
          <button className="btn" type="button" onClick={print} disabled={!canPrint}>
            <Printer size={14} /> Print day
          </button>
          {complete && <CounterTotals days={[day]} busy={busy} failed={false} refresh={refresh}
            triggerLabel="Count cash" openDocument={openDocument} />}
        </div>
      </div>
      {printError && <p role="alert">Couldn’t open the print view. Allow pop-ups and try again.</p>}
      {!!rows.length && <table className="counter-lines">
        <thead><tr><th>Receipt</th><th>Item</th><th>Payment</th><th>Tax</th><th>Total</th></tr></thead>
        <tbody>{rows.map(row => <tr key={row.id}>
          <td>{link(row.id)}</td>
          <td>{row.items.map((item, index) => <div key={index}>{item.label}<small>{item.detail}</small></div>)}</td>
          <td>{row.payment}{row.applied && <div>{row.applied} {row.memo && link(row.memo)}</div>}</td>
          <td><span>Tax </span>{row.tax}</td><td>{row.total}</td>
        </tr>)}</tbody>
      </table>}
      {complete && <div className="counter-close">
        <div>{credit ? "Net sales before tax" : "Sales before tax"} <strong>{amount(net.beforeTax)}</strong></div>
        <div>Cash and cards <strong>{amount(cash + card)}</strong></div>
      </div>}
    </section>
    {!!issued.length && <section className="card">
      <div className="card-header">
        <h2 className="card-title">Store credit issued for returns</h2>
        {complete && <strong className="money">{amount(credit)}</strong>}
      </div>
      {issued.map(e => <div key={e.id} className="counter-return">
        {link(e.id)} <span>{e.item}<small>Original sale {link(e.source)} · {e.date}</small></span>
        <strong className="money">{amount(e.amount)}</strong>
      </div>)}
    </section>}
    {complete && (card > 0n || !!batch) && <section className="card counter-terminal">
      <label htmlFor="counter-batch">Card terminal total before fees</label>
      <input ref={terminalInput} className="input" id="counter-batch" inputMode="decimal" autoComplete="off" value={batch}
        onChange={e => draft.update("counted", e.target.value)} aria-invalid={!!batch && terminal === null} />
      <span role="status">{busy ? "Updating…" : !batch || draft.changed ? "Expected " + amount(card) :
        match || "Enter the terminal amount in " + currency + "."}</span>
      <CountDraft draft={draft} ready={!busy} />
    </section>}
  </>;
}
