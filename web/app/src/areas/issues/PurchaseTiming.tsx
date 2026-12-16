import { useState } from "react";
import { inBrowserSample } from "../../lib/browserSample";
import { formatShortDate, todayIsoDate } from "../../lib/format";
import { sampleCompanies } from "../../lib/studios";
import { useAppState, useCapabilities } from "../../state/AppStateContext";
import { cashProjection, dayPlus, purchaseWindow, type CashSchedule } from "../books/cashPlan";
import { useRegisterAccounts } from "../books/components/useRegisterAccounts";
import { chartAccount, PostingAccountSelect } from "../books/components/PostingAccountSelect";
import { readPlan, useCashSchedule } from "../books/useCashSchedule";
import { cents, cost, total, type Offer } from "./purchase";

const when = (day: string) => formatShortDate(day, true);

function fleetSchedule(): CashSchedule {
  const as_of = todayIsoDate();
  return {
    as_of, through: dayPlus(as_of, 90), opening: "26400", currency: "USD",
    entries: [{ kind: "invoice", id: "INV-SE-1001", date: dayPlus(as_of, 12),
      amount: "680", reference: "INV-SE-1001", label: "Oakridge Dental Plaza" }],
  };
}

export function PurchaseTiming({ company, tenant, offer }: {
  company: string; tenant: string; offer: Offer;
}) {
  const [open, setOpen] = useState(false);
  const { activeCompany, activeTenant, liveAuthenticated } = useAppState();
  const { can_read_all } = useCapabilities();
  if (inBrowserSample ? company !== sampleCompanies.local_service.code :
    !can_read_all || !liveAuthenticated || tenant !== activeTenant || company !== activeCompany) return null;
  return <details className="purchase-timing" onToggle={event => setOpen(event.currentTarget.open)}>
    <summary>When could we pay {cost(offer)}?</summary>
    {open && <PaymentSource key={tenant + company} offer={offer} />}
  </details>;
}

function PaymentSource({ offer }: { offer: Offer }) {
  const query = useRegisterAccounts(undefined, !inBrowserSample);
  const [selected, choose] = useState("");
  const banks = inBrowserSample ? [{ code: "1100", name: "Business checking", role: "bank" }] :
    (query.data ?? []).map(chartAccount).filter(a => a.active && a.role === "bank");
  const account = banks.find(a => a.code === selected) ?? (banks.length === 1 ? banks[0] : undefined);
  const sample = inBrowserSample ? fleetSchedule() : null;
  const { key, query: cash, schedule } = useCashSchedule(account?.code ?? "", sample);
  if (!sample && query.isPending) return <p role="status">Reading bank accounts…</p>;
  if (!sample && query.isError) return <p role="alert">Couldn’t read bank accounts in Books.</p>;
  if (!banks.length) return <p>Add a bank account in Books to check payment dates.</p>;
  return <div>
    {banks.length === 1 ? <small>{banks[0].name} · 13-week cash plan</small> :
      <PostingAccountSelect className="select" required={false} accounts={banks} value={account?.code ?? ""}
        aria-label="Bank account" onChange={event => choose(event.target.value)} />}
    {account && !sample && cash.isFetching && schedule && <small role="status">Updating balances…</small>}
    {account && (!sample && cash.isError ? <p role="alert">Couldn’t read the cash plan for this account.</p> :
      !schedule ? <p role="status">Reading the cash plan…</p> :
      schedule.currency !== offer.currency ? <p>This request is in {offer.currency}. The cash plan is in {schedule.currency}.</p> :
      <PaymentTest key={key} storageKey={key} offer={offer} schedule={schedule} />)}
  </div>;
}

function PaymentTest({ storageKey, offer, schedule }: { storageKey: string; offer: Offer; schedule: CashSchedule }) {
  const [plan] = useState(() => readPlan(storageKey, inBrowserSample));
  const [reserve, keep] = useState(inBrowserSample ? "22000" : plan.reserve);
  const [date, select] = useState(schedule.as_of);
  const [advance, setAdvance] = useState("");
  const [late, delay] = useState(false);
  const deposit = cents(advance || "0");
  const amount = total(offer);
  const floor = cents(reserve);
  const projection = floor == null ? null : cashProjection(schedule, { ...plan, reserve: (floor / 100).toFixed(2) }, late ? 14 : 0);
  const window = projection && deposit != null ? purchaseWindow(projection, amount, date, deposit) : null;
  const money = (n: number) => cost(offer, n);
  const receipt = window?.from && projection?.rows.find(r => r.kind === "invoice" && r.chosen === window.from);
  return <>
    <div className="timing-fields">
      <label>Keep in bank<input className="input" inputMode="decimal" value={reserve} onChange={e => keep(e.target.value)} /></label>
      <label>Deposit today<input className="input" inputMode="decimal" placeholder="0" value={advance} onChange={e => setAdvance(e.target.value)} /></label>
      <label>{deposit ? "Balance due" : "Pay on"}<input type="date" className="input" min={schedule.as_of} max={schedule.through}
        value={date} onChange={e => select(e.target.value)} /></label>
    </div>
    {schedule.entries.some(row => row.kind === "invoice") && <label className="timing-delay">
      <input type="checkbox" checked={late} onChange={e => delay(e.target.checked)} /> Customers pay two weeks later
    </label>}
    <div className="timing-result" aria-live="polite">
      {deposit == null || deposit >= amount ? <span>Enter a deposit below {money(amount)}.</span> :
        floor == null ? <span>Enter the amount to keep in the bank.</span> :
        !window || !projection ? <span>Check the date and cash plan amounts through {when(schedule.through)}.</span> :
        <>
          <strong className={window.gap || window.before ? "work-hold" : "work-state"}>
            {window.before ? (window.before.closing < projection.floor ? "Already below reserve on " : "Deposit breaks the reserve on ") + when(window.before.date) :
              window.gap ? money(window.gap) + " short of reserve on " + when(window.low) :
              window.closing === projection.floor ? "The lowest close matches the reserve" :
              money(window.closing - projection.floor) + " above reserve at the lowest close"}
          </strong>
          <span>{money(amount - deposit)} on {when(date)}{date === window.low ?
            " leaves " + money(window.closing) + " at close." :
            " leaves as little as " + money(window.closing) + " on " + when(window.low) + "."}</span>
          {window.from && date < window.from && <button type="button" className="btn-link" onClick={() => select(window.from!)}>
            Try {when(window.from)} · first date within reserve
          </button>}
          {receipt && <span>Includes {money(receipt.value)} expected from {receipt.label} on {when(receipt.chosen!)}.</span>}
          {!window.from && <span>{window.prior && window.prior.closing >= projection.floor ?
            "Try a smaller deposit." : "No payment date keeps the reserve through " + when(schedule.through) + "."}</span>}
        </>}
    </div>
    <small>Private estimate through {when(schedule.through)} · Adds the full request to this account’s cash plan. No money moves.</small>
  </>;
}
