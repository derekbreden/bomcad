import { Fragment, useState } from "react";
import { DrawerModal } from "../../../components/DrawerModal";
import { countOf, formatMoney, formatShortDate } from "../../../lib/format";
import { afterReturns, countCash, type CounterDay } from "../counterDays";
import { moneyString } from "../receiptAmounts";
import { printLedgerTable } from "./booksExportUtils";
import "./creditForm.css";

interface Props {
  triggerLabel?: string;
  days: CounterDay[];
  busy: boolean;
  failed: boolean;
  refresh: () => void;
  openDocument: (id: string) => void;
}

function label(day: CounterDay) {
  return [formatShortDate(day.date, true), day.company, day.plant, day.currency].join(" · ");
}

export function CounterTotals({ days, busy, failed, refresh, openDocument, triggerLabel = "Counter totals" }: Props) {
  const [key, setKey] = useState("");
  const day = days.find(item => item.key === key);
  const close = () => setKey("");
  if (!days.length) return null;
  return <>
    <button type="button" className="btn" onClick={() => { setKey(days[0].key); refresh(); }}>{triggerLabel}</button>
    {day && <DrawerModal open width="md" title="Counter totals" testId="counter-totals"
      subtitle={days.length === 1 ? label(day) : undefined} onClose={close} footer={<>
        <button type="button" className="btn" onClick={refresh} disabled={busy}>
          {busy ? "Updating…" : "Refresh receipts"}
        </button>
        <button type="submit" className="btn btn-primary" form="drawer-count"
          disabled={failed || busy || !!day.unresolved.length}>Print count</button>
      </>}>
      <div className="credit-form">
        {days.length > 1 && <div className="field">
          <label htmlFor="register-day">Day and location</label>
          <select className="select" id="register-day" value={key} onChange={e => setKey(e.target.value)}>
            {days.map(d => <option key={d.key} value={d.key}>{label(d)}</option>)}
          </select>
        </div>}
        {failed && <div role="alert">Couldn’t update this count. Refresh receipts to try again.</div>}
        {day.unresolved.length > 0 && <div role="alert">Check the amounts on {day.unresolved.join(", ")} before counting cash.</div>}
        <CashCount day={day} key={key} onOpen={id => { close(); openDocument(id); }} />
      </div>
    </DrawerModal>}
  </>;
}

function CashCount({ day, onOpen }: { day: CounterDay; onOpen: (id: string) => void }) {
  const [opening, setOpening] = useState("");
  const [counted, setCounted] = useState("");
  const [removed, setRemoved] = useState("");
  const [printError, setPrintError] = useState(false);
  const { cash, card, credit, creditUsed, tax, entries, currency, digits } = day;
  const net = afterReturns(day);
  const totals = countCash(day, opening, removed, counted);
  const { start, end, expected, variance } = totals;
  const money = (value: bigint) => formatMoney(moneyString(value, digits), currency);
  const difference = variance === null ? "" : variance === 0n ? "Cash matches" :
    variance < 0n ? money(-variance) + " short" : money(variance) + " over";
  const summary = [
    ["Cash received", money(cash)], ["Card payments", money(card)],
    ["Total received", money(cash + card)],
    ...(creditUsed ? [["Store credit used", money(creditUsed)], ["Gross sales with tax", money(net.gross)]] : []),
    ["Sales tax included", money(tax)],
    ...(credit ? [
      ["Store credit issued", money(credit)], ["Net sales before tax", money(net.beforeTax)], ["Tax after returns", money(net.tax)],
    ] : []),
  ];
  function detail(e: CounterDay["entries"][number]) {
    if (e.source) return "Store credit for " + e.source;
    if (!e.used) return e.kind;
    const credit = "Store credit · " + e.memo;
    return e.amount === e.used ? credit : e.kind + " " + money(e.amount - e.used) + " · " + credit + " " + money(e.used);
  }
  function printCount(event: React.FormEvent) {
    event.preventDefault();
    if (variance === null || start === null || end === null || totals.removed === null || expected === null) return;
    setPrintError(!printLedgerTable({
      title: "Counter totals", subtitle: label(day),
      headers: ["Record", "Details", "Amount"], rightAlignCols: [2],
      rows: [
        ...summary.map(([name, amount]) => [name, "", amount]),
        ["Opening cash", "", money(start)], ["Cash taken out", "", money(totals.removed)],
        ["Expected cash", "", money(expected)], ["Counted cash", difference, money(end)],
        ...entries.map(e => [e.id, detail(e), money(e.amount)]),
      ],
    }));
  }
  function field(id: string, title: string, value: string, update: (value: string) => void, optional = false) {
    return <div className="field">
      <label htmlFor={id}>{title}</label>
      <input id={id} className="input" inputMode="decimal" required={!optional} placeholder={optional ? "0" : undefined}
        value={value} autoComplete="off" onChange={e => update(e.target.value)}
        pattern={digits ? "[0-9]{1,12}(\\.[0-9]{1," + digits + "})?" : "[0-9]{1,12}"} />
    </div>;
  }
  return <form id="drawer-count" className="credit-form" onSubmit={printCount}>
    <dl>{summary.map(([title, amount]) => <Fragment key={title}>
      <dt>{title}</dt><dd className="money">{amount}</dd>
    </Fragment>)}</dl>
    <div className="form-line-grid">
      {field("cash-opening", "Opening cash", opening, setOpening)}
      {field("cash-out", "Cash taken out", removed, setRemoved, true)}
      {field("cash-count", "Counted cash", counted, setCounted)}
    </div>
    {expected !== null && expected < 0n && <div role="alert">Cash taken out exceeds the opening cash and cash sales.</div>}
    <dl role="status">
      <dt>Expected cash</dt><dd>{expected !== null && expected >= 0n ? money(expected) : "—"}</dd>
      {difference && <><dt>Drawer count</dt><dd>{difference}</dd></>}
    </dl>
    {printError && <div role="alert">Couldn’t open the count. Allow pop-ups and try again.</div>}
    <strong>{countOf(entries.length, "counter record")}</strong>
    <dl>{entries.map(e => <Fragment key={e.id}>
      <dt><button type="button" className="btn-link" onClick={() => onOpen(e.id)}>{e.id}</button>
        <div className="cell-muted">{detail(e)}</div>
      </dt>
      <dd>{money(e.amount)}</dd>
    </Fragment>)}</dl>
  </form>;
}
