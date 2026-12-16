import { Fragment, useState } from "react";
import { DrawerModal } from "../../../components/DrawerModal";
import { countOf, formatMoney } from "../../../lib/format";
import { useAppState } from "../../../state/AppStateContext";
import { afterReturns, countCash, counterDayLabel, type CounterDay } from "../counterDays";
import { moneyString } from "../receiptAmounts";
import { CountDraft, useCountDraft } from "./CountDraft";
import { CountPaper } from "./CountPaper";
import "./creditForm.css";

interface Props {
  triggerLabel?: string;
  days: CounterDay[];
  busy: boolean;
  failed: boolean;
  refresh: () => void;
  openDocument: (id: string) => void;
}

export function CounterTotals({ days, busy, failed, refresh, openDocument, triggerLabel = "Counter totals" }: Props) {
  const { activeTenantObj, activeTenant } = useAppState();
  const shop = activeTenantObj?.legal_name?.trim() || activeTenant;
  const [key, setKey] = useState("");
  const day = days.find(item => item.key === key);
  const draft = useCountDraft(day, "Cash");
  const ready = !busy && !failed && !day?.unresolved.length;
  const close = () => setKey("");
  if (!days.length) return null;
  const multipleCompanies = days.some(item => item.company !== days[0].company);
  return <>
    <button type="button" className="btn" onClick={() => { setKey(days[0].key); refresh(); }}>{triggerLabel}</button>
    {day && <DrawerModal open width="md" title="Counter totals" testId="counter-totals"
      subtitle={[shop, !multipleCompanies && day.company, days.length === 1 && counterDayLabel(day)].filter(Boolean).join(" · ")} onClose={close} footer={<>
        <button type="button" className="btn" onClick={refresh} disabled={busy}>
          {busy ? "Updating…" : "Refresh receipts"}
        </button>
        <button type="submit" className="btn btn-primary" form="drawer-count"
          disabled={!ready || draft.changed}>Print count</button>
      </>}>
      <div className="credit-form">
        {days.length > 1 && <div className="field">
          <label htmlFor="register-day">Day and location</label>
          <select className="select" id="register-day" value={key} onChange={e => setKey(e.target.value)}>
            {days.map(d => <option key={d.key} value={d.key}>{counterDayLabel(d, multipleCompanies)}</option>)}
          </select>
        </div>}
        {failed && <div role="alert">Couldn’t update this count. Refresh receipts to try again.</div>}
        {day.unresolved.length > 0 && <div role="alert">Check the amounts on {day.unresolved.join(", ")} before counting cash.</div>}
        <CashCount day={day} shop={shop} key={key} draft={draft} ready={ready} onOpen={id => { close(); openDocument(id); }} />
      </div>
    </DrawerModal>}
  </>;
}

function CashCount({ day, shop, onOpen, draft, ready }: {
  day: CounterDay; shop: string; onOpen: (id: string) => void; draft: ReturnType<typeof useCountDraft>; ready: boolean;
}) {
  const { opening, counted, removed } = draft.count;
  const [printError, setPrintError] = useState(false);
  const { cash, card, credit, creditUsed, tax, entries, currency, digits } = day;
  const net = afterReturns(day);
  const totals = countCash(day, opening, removed, counted);
  const { start, end, expected, variance } = totals;
  const money = (value: bigint) => formatMoney(moneyString(value, digits), currency);
  const difference = !ready || draft.changed || variance === null ? "" : variance === 0n ? "Cash matches" :
    variance < 0n ? money(-variance) + " short" : money(variance) + " over";
  const payments = [
    ["Cash received", money(cash)], ["Card payments", money(card)],
    ["Total received", money(cash + card)],
    ...(creditUsed ? [["Store credit used", money(creditUsed)]] : []),
  ];
  const sales = [
    [credit ? "Gross sales with tax" : "Sales including tax", money(net.gross)],
    ["Sales tax included", money(tax)],
    ...(credit ? [["Store credit issued", money(credit)], ["Tax after returns", money(net.tax)]] : []),
    [credit ? "Net sales before tax" : "Sales before tax", money(net.beforeTax)],
  ];
  function detail(e: CounterDay["entries"][number]) {
    if (e.source) return "Store credit issued for " + e.source;
    if (!e.used) return e.kind;
    const credit = "Store credit " + e.memo;
    return e.amount === e.used ? credit : e.kind + " " + money(e.amount - e.used) + " · " + credit + " " + money(e.used);
  }
  const count = difference && start !== null && end !== null && totals.removed !== null && expected !== null ? {
    opening: money(start), removed: money(totals.removed), expected: money(expected), counted: money(end), difference,
  } : undefined;
  function printCount(event: React.FormEvent) {
    event.preventDefault();
    if (!count) return;
    try {
      window.print();
      setPrintError(false);
    } catch {
      setPrintError(true);
    }
  }
  function field(id: string, title: string, name: "opening" | "removed" | "counted", optional = false) {
    return <div className="field">
      <label htmlFor={id}>{title}</label>
      <input id={id} className="input" inputMode="decimal" required={!optional} placeholder={optional ? "0" : undefined}
        value={draft.count[name]} autoComplete="off" onChange={e => draft.update(name, e.target.value)}
        pattern={digits ? "[0-9]{1,12}(\\.[0-9]{1," + digits + "})?" : "[0-9]{1,12}"} />
    </div>;
  }
  return <form id="drawer-count" className="credit-form" onSubmit={printCount}>
    <CountPaper shop={shop} day={day} count={count} payments={payments} sales={sales} money={money} detail={detail} />
    <dl>{[...payments, ...sales].map(([title, amount]) => <Fragment key={title}>
      <dt>{title}</dt><dd className="money">{amount}</dd>
    </Fragment>)}</dl>
    <div className="form-line-grid">
      {field("cash-opening", "Opening cash", "opening")}
      {field("cash-out", "Cash taken out", "removed", true)}
      {field("cash-count", "Counted cash", "counted")}
    </div>
    <CountDraft draft={draft} ready={ready} />
    {ready && expected !== null && expected < 0n && <div role="alert">Cash taken out exceeds the opening cash and cash sales.</div>}
    <dl role="status">
      <dt>Expected cash</dt><dd>{ready && expected !== null && expected >= 0n ? money(expected) : "—"}</dd>
      {difference && <><dt>Drawer count</dt><dd>{difference}</dd></>}
    </dl>
    {printError && <div role="alert">Couldn’t print the count. Try Print from the browser menu.</div>}
    <strong>{countOf(entries.length, "counter record")}</strong>
    <dl>{entries.map(e => <Fragment key={e.id}>
      <dt><button type="button" className="btn-link" onClick={() => onOpen(e.id)}>{e.id}</button>
        <div className="cell-muted">{detail(e)}</div>
      </dt>
      <dd>{money(e.amount)}</dd>
    </Fragment>)}</dl>
  </form>;
}
