import { useMemo, useState } from "react";
import { useQuery } from "@tanstack/react-query";
import { Plus, Printer } from "lucide-react";
import { bomcadApi } from "../../api/client";
import { DrawerModal } from "../../components/DrawerModal";
import { currencyMinorUnits, formatMoney, formatShortDate, todayIsoDate } from "../../lib/format";
import { useAppState } from "../../state/AppStateContext";
import { printLedgerTable } from "./components/booksExportUtils";
import {
  cashProjection, dayPlus, emptyPlan, orchardSchedule, units,
  type CashPlan, type CashRow, type CashSchedule, type PlannedItem, type Projection,
} from "./cashPlan";
import "./cashPlan.css";

const dateLabel = (date: string) => formatShortDate(date, true);
type Money = (amount: number) => string;
type Editor = CashRow | "add" | "reserve" | "reset";

function planKey(tenant: string, company: string, viewer: string, account: string) {
  return JSON.stringify(["bomcad.cash", tenant, company, viewer, account]);
}

export function CashPlanView({ account, name, sampleBalance }: {
  account: string; name: string; sampleBalance?: string;
}) {
  const { activeTenant, activeCompany, authUser, liveAuthenticated } = useAppState();
  const today = todayIsoDate();
  const sample = useMemo(() => sampleBalance == null ? null : orchardSchedule(sampleBalance), [sampleBalance]);
  const key = planKey(activeTenant, activeCompany ?? "", authUser?.email ?? "", account);
  const query = useQuery({
    queryKey: ["cash-plan", key, today],
    queryFn: () => bomcadApi.booksOp<CashSchedule>(activeTenant, "books.cash.plan", {
      company: activeCompany, account, as_of: today,
    }),
    enabled: !sample && liveAuthenticated && !!account,
    refetchOnMount: "always", retry: false,
  });
  if (!sample && query.isError) return <p role="alert">Couldn’t read this account’s upcoming payments. <button
    className="btn-link" onClick={() => void query.refetch()}>Try again</button></p>;
  const schedule = sample ?? (liveAuthenticated ? query.data : undefined);
  if (!schedule) return <p role="status">Reading the checkbook…</p>;
  return <Planner key={key} storageKey={key} schedule={schedule} account={name}
    sample={!!sample} refresh={sample ? undefined : () => void query.refetch()} />;
}

function readPlan(storage: Storage, key: string) {
  const text = storage.getItem(key);
  if (!text) return emptyPlan();
  const value = JSON.parse(text) as CashPlan;
  if (!value.timing || !Array.isArray(value.items) || typeof value.reserve !== "string") return emptyPlan();
  return value;
}

function Planner({ schedule, account, storageKey, sample, refresh }: {
  schedule: CashSchedule; account: string; storageKey: string; sample: boolean; refresh?: () => void;
}) {
  const { pushToast, activeTenantObj, activeTenant } = useAppState();
  const [plan, setPlan] = useState(() => {
    try { return readPlan(sample ? sessionStorage : localStorage, storageKey); }
    catch { return emptyPlan(); }
  });
  const [editing, edit] = useState<Editor | null>(null);
  const [tab, show] = useState<"payments" | "weeks">("payments");
  const [selected, select] = useState<number | null>(null);
  const [unsaved, setUnsaved] = useState(false);
  const projection = useMemo(() => cashProjection(schedule, plan), [schedule, plan]);
  const money = (amount: number) => formatMoney(amount / 10 ** currencyMinorUnits(schedule.currency), schedule.currency);
  const save = (next: CashPlan) => {
    try {
      const storage = sample ? sessionStorage : localStorage;
      storage.setItem(storageKey, JSON.stringify(next));
      setUnsaved(false);
    } catch { setUnsaved(true); }
    setPlan(next);
    select(null);
    show("payments");
    edit(null);
  };
  if (!projection) return <p role="alert">Couldn’t calculate the amounts in this plan. <button
    className="btn" onClick={() => save(emptyPlan())}>Clear my assumptions</button></p>;
  const { weeks, opening, first, low, floor, rows } = projection;
  const week = selected == null ? undefined : weeks[selected];
  const visible = week ? rows.filter(r => r.chosen && r.chosen >= week.from && r.chosen <= week.to) : rows;
  const changed = rows.some(r => r.chosen !== r.expected);
  const subtitle = [sample ? "Cedar Ridge Orchard" : activeTenantObj?.legal_name || activeTenant, account,
    dateLabel(schedule.as_of) + " – " + dateLabel(schedule.through)].filter(Boolean).join(" · ");
  const print = () => {
    const result = printLedgerTable({
      title: "13-week cash plan",
      subtitle: subtitle + " · Opening " + money(opening) + " · Reserve " + money(floor) +
        " · Lowest close " + money(low.closing) + " on " + dateLabel(low.date) +
        ". Estimates include open company bills and invoices. Overdue receipts need a collection date.",
      headers: ["Plan date", "Payment", "Reference", "Due", "Change", "Day close"],
      rows: rows.map((row, i) => {
        const day = projection.days.find(d => d.date === row.chosen);
        return [row.chosen ? dateLabel(row.chosen) : "Excluded", row.label,
          row.kind === "plan" ? "Planned" : row.kind === "posted" ? "Posted " + row.reference : row.reference,
          row.kind === "bill" || row.kind === "invoice" ? dateLabel(row.date) : "",
          money(row.value), day && rows[i + 1]?.chosen !== row.chosen ? money(day.closing) : ""];
      }),
      rightAlignCols: [4, 5],
    });
    if (!result) pushToast({ tone: "error", title: "Couldn’t open the print view." });
  };
  return <section className="cash-plan" aria-label="13-week cash plan">
    <header className="cash-controls">
      <div><h2>13-week cash plan</h2><small>{dateLabel(schedule.as_of)} – {dateLabel(schedule.through)}</small></div>
      <div className="cash-actions">
        {refresh && <button className="btn-link" onClick={refresh}>Refresh</button>}
        <button className="btn" onClick={() => edit("reserve")}>Reserve {money(floor)}</button>
        <button className="btn" onClick={print}><Printer size={14}/>Print plan</button>
        <button className="btn btn-primary" onClick={() => edit("add")}><Plus size={14}/>Add payment</button>
      </div>
    </header>
    {unsaved && <p role="alert">This device couldn’t save the plan. Keep this page open or print a copy.</p>}
    <div className="cash-summary" aria-live="polite">
      <div><small>Checkbook · {formatShortDate(schedule.as_of)}</small><strong>{money(opening)}</strong></div>
      <div className={first ? "cash-alert" : ""}>
        <small>{first ? (floor ? "Below reserve" : "First shortfall") + " · " + formatShortDate(first.date) : "Lowest close · " + formatShortDate(low.date)}</small>
        <strong>{money(first ? first.closing : low.closing)}</strong>
      </div>
      <div><small>{first ? "Needed by " + formatShortDate(low.date) : "After 13 weeks"}</small>
        <strong>{money(first ? floor - low.closing : weeks[weeks.length - 1].closing)}</strong></div>
    </div>
    <CashChart p={projection} money={money} selected={selected} changed={changed}
      pick={n => { select(n); show("payments"); }}/>
    {first && <div className="cash-reason">
      <span>On {formatShortDate(first.date)}, {money(first.closing - first.credit - first.debit)} at opening
        {first.credit ? " plus " + money(first.credit) + " in" : ""}{first.debit ? " less " + money(-first.debit) + " out" : ""} leaves {money(first.closing)}.</span>
      <button className="btn-link" onClick={() => {
        select(weeks.findIndex(w => w.from <= first.date && w.to >= first.date));
        show("payments");
      }}>See that week</button>
    </div>}
    <div className="cash-controls">
      <div className="cash-actions">
        <button className="btn-link" aria-pressed={tab === "payments" && !week} onClick={() => { show("payments"); select(null); }}>All payments</button>
        <button className="btn-link" aria-pressed={tab === "weeks"} onClick={() => { show("weeks"); select(null); }}>By week</button>
        {week && <b>{formatShortDate(week.from)} – {formatShortDate(week.to)}</b>}
      </div>
      {(changed || plan.reserve !== "0" || plan.items.length > 0) &&
        <button className="btn-link" onClick={() => edit("reset")}>Reset plan</button>}
    </div>
    {tab === "weeks" ? <div className="table-wrap"><table className="data-table">
      <thead><tr><th>Week of</th><th>In</th><th>Out</th><th>Lowest close</th><th>Week end</th></tr></thead>
      <tbody>{weeks.map((w, i) => <tr key={w.from}>
        <td><button className="btn-link" onClick={() => { select(i); show("payments"); }}>{formatShortDate(w.from)}</button></td>
        <td data-title="In">{money(w.credit)}</td><td data-title="Out">{money(-w.debit)}</td>
        <td data-title="Low" className={w.low.closing < floor ? "cash-alert" : ""}>{money(w.low.closing)} · {formatShortDate(w.low.date)}</td>
        <td data-title="Close">{money(w.closing)}</td>
      </tr>)}</tbody>
    </table></div> : <div className="cash-list">
      {!visible.length && <p>No payments planned for this period.</p>}
      {visible.map(row => <div className="cash-row" key={row.key}>
        <span>{row.chosen ? formatShortDate(row.chosen) : "Excluded"}</span>
        <div><b>{row.label}</b><small>{row.kind === "posted" ? "Posted" : row.kind === "plan" ? "Planned" :
          (row.kind === "invoice" ? "Invoice" : "Bill") + " · Due " + formatShortDate(row.date)}
          {row.reference && " · " + row.reference}</small></div>
        <strong className={row.value > 0 ? "cash-in" : ""}>{row.value > 0 ? "+" : ""}{money(row.value)}</strong>
        {row.kind === "posted" ? <small>In register</small> : <button className="btn"
          aria-label={row.label + " · " + (row.kind === "plan" ? "Edit" : "Plan date")}
          onClick={() => edit(row)}>{row.kind === "plan" ? "Edit" : row.chosen ? "Move" : "Include"}</button>}
      </div>)}
    </div>}
    <p className="cash-note">Open company bills and invoices are projected through this account. Past-due bills count today.
      Overdue invoices need a collection date. {sample ? "Sample changes last for this tab." : "Your assumptions stay on this device."}
      {" "}Changing a plan leaves the checkbook and due dates alone.</p>
    {editing && <PlanEditor item={editing} plan={plan} schedule={schedule} save={save} close={() => edit(null)} money={money}/>}
  </section>;
}

function CashChart({ p, money, selected, pick, changed }: {
  p: Projection; money: Money; selected: number | null; pick: (week: number) => void; changed: boolean;
}) {
  const top = Math.max(p.opening, p.floor, 0, ...p.days.map(d => Math.max(d.baseline, d.closing)));
  const bottom = Math.min(p.opening, 0, ...p.days.map(d => Math.min(d.baseline, d.closing)));
  const y = (v: number) => 117 - 105 * (v - bottom) / (top - bottom || 1);
  const x = (i: number) => i * 910 / p.days.length;
  const line = (key: "closing" | "baseline") => "M0 " + y(p.opening) +
    p.days.map((d, i) => " H" + x(i + 0.5) + " V" + y(d[key])).join("") + " H910";
  return <div className="cash-chart">
    <div className="cash-keys"><span>Daily closing balance</span>{changed && <span>Before changes</span>}
      <small>Reserve {money(p.floor)}</small></div>
    <div className="cash-graph">
      <svg viewBox="0 0 910 128" preserveAspectRatio="none" aria-hidden="true">
        {p.days.map((d, i) => d.closing < p.floor && <rect key={i} x={x(i)} width={10.1} y={0} height="128" fill="var(--cash-red)" opacity=".1"/>)}
        <path d={"M0 " + y(p.floor) + " H910"} stroke="var(--cash-red)" strokeDasharray="3 4" vectorEffect="non-scaling-stroke"/>
        {changed && <path d={line("baseline")} stroke="currentColor" fill="none" opacity=".5" strokeWidth="1.5" strokeDasharray="5 5" vectorEffect="non-scaling-stroke"/>}
        <path d={line("closing")} fill="none" stroke="var(--cash-green)" strokeWidth="2.5" strokeLinejoin="round" vectorEffect="non-scaling-stroke"/>
      </svg>
      <div className="cash-weeks">{p.weeks.map((w, i) => <button key={w.from} title={dateLabel(w.from) + " · " + money(w.closing)}
        aria-label={"Week of " + dateLabel(w.from) + ", closing " + money(w.closing)}
        aria-pressed={selected === i} onClick={() => pick(i)}><span>{formatShortDate(w.from)}</span></button>)}</div>
    </div>
  </div>;
}

function PlanEditor({ item, plan, schedule, save, close, money }: {
  item: Editor; plan: CashPlan; schedule: CashSchedule; money: Money; save: (next: CashPlan) => void; close: () => void;
}) {
  const row = typeof item === "string" ? null : item;
  const existing = plan.items.find(e => row?.kind === "plan" && e.id === row.id);
  const manual = !!existing || item === "add";
  const today = schedule.as_of;
  const [date, setDate] = useState(existing?.date ?? row?.chosen ?? today);
  const [end, setEnd] = useState(existing?.end ?? schedule.through);
  const [amount, setAmount] = useState(item === "reserve" ? plan.reserve : existing?.amount.replace(/^-/, "") ?? "");
  const [label, setLabel] = useState(existing?.label ?? "");
  const [incoming, setIn] = useState(!!existing && !existing.amount.startsWith("-"));
  const [every, setEvery] = useState(existing?.every ?? 0);
  const value = units(amount, schedule.currency);
  const remove = () => save({ ...plan, items: plan.items.filter(e => e.id !== existing?.id) });
  const move = (next: string | null) => {
    if (!row) return;
    const timing = { ...plan.timing };
    if (next === row.expected) delete timing[row.key];
    else timing[row.key] = { date: next, original: row.date };
    save({ ...plan, timing });
  };
  function submit() {
    if (item === "reset") return save(emptyPlan());
    if (item === "reserve") return save({ ...plan, reserve: amount });
    if (!manual) return move(date);
    const payment: PlannedItem = { id: existing?.id ?? crypto.getRandomValues(new Uint32Array(3)).join("-"), label: label.trim(),
      amount: (incoming ? "" : "-") + amount.trim(), kind: "plan", reference: every ? "Every " + every + " days" : "",
      date, end: every ? end : date, every };
    save({ ...plan, items: [...plan.items.filter(e => e.id !== existing?.id), payment] });
  }
  const title = item === "reset" ? "Reset cash plan?" : item === "reserve" ? "Minimum bank balance" :
    manual ? existing ? "Edit planned payment" : "Plan a payment" : row!.label;
  const subtitle = row && !manual ? row.reference + " · " + money(row.value) + " · Due " + dateLabel(row.date)
    : item === "reset" ? undefined : "For this cash plan only";
  return <DrawerModal open onClose={close} title={title} subtitle={subtitle} width="sm" variant="modal"
    footer={<><button className="btn" onClick={close}>Cancel</button>
      <button className="btn btn-primary" type="submit" form="cash-edit"
        disabled={manual ? !(value > 0) || !label.trim() : item === "reserve" && !(value >= 0)}>
        {item === "reset" ? "Clear assumptions" : "Update plan"}</button></>}>
    <form id="cash-edit" className="cash-edit" onSubmit={e => { e.preventDefault(); submit(); }}>
      {item === "reset" ? <p>Clear the reserve, planned payments and changed dates from this account’s plan?</p> : <>
        {manual && <>
          <label>Payment<select className="select" value={incoming ? "in" : "out"} onChange={e => setIn(e.target.value === "in")}>
            <option value="out">Money out</option><option value="in">Money in</option></select></label>
          <label>Name<input className="input" required maxLength={90} placeholder="Payroll, parts order…" value={label} onChange={e => setLabel(e.target.value)}/></label>
        </>}
        {(manual || item === "reserve") && <label>Amount ({schedule.currency})
          <input className="input" required inputMode="decimal" value={amount} onChange={e => setAmount(e.target.value)}/>
          {amount && !(value >= 0) && <small>Enter a positive amount with up to {currencyMinorUnits(schedule.currency)} decimal places.</small>}</label>}
        {item !== "reserve" && <label>{manual ? "First date" : "Expected date"}
          <input className="input" type="date" required min={existing?.date && existing.date < today ? existing.date : today}
            max={schedule.through} value={date} onChange={e => setDate(e.target.value)}/></label>}
        {manual && <><label>Repeat<select className="select" value={every}
          onChange={e => setEvery(Number(e.target.value) as PlannedItem["every"])}>
          <option value="0">Once</option><option value="7">Weekly</option><option value="14">Every two weeks</option></select></label>
          {every > 0 && <label>Through<input className="input" type="date" required min={date} max={schedule.through} value={end} onChange={e => setEnd(e.target.value)}/></label>}
          {existing && <button className="btn-link" type="button" onClick={remove}>{existing.every ? "Remove series" : "Remove payment"}</button>}</>}
        {row && !manual && <div className="cash-actions">
          {dayPlus(row.date, 14) >= today && dayPlus(row.date, 14) <= schedule.through &&
            <button type="button" className="btn" onClick={() => move(dayPlus(row.date, 14))}>Two weeks late</button>}
          {row.chosen !== row.expected && <button type="button" className="btn" onClick={() => move(row.expected)}>Restore timing</button>}
          {row.chosen && <button type="button" className="btn-link" onClick={() => move(null)}>Exclude from plan</button>}
        </div>}
      </>}
    </form>
  </DrawerModal>;
}
