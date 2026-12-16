import { useState } from "react";
import { ArrowUpRight, LockKeyhole } from "lucide-react";
import { countOf, formatMoney, formatShortDate, formatSignedMoney } from "../../lib/format";
import type { SalesOrderRecord } from "../../types/domain";
import type { MultiPlantPartDto } from "./InventoryRemnantsView";
import type { QuoteEntry } from "./SalesQuoteInput";
import type { UnifiedQuoteRow } from "./SalesQuoteModel";
import { stockQty } from "./planningStock";
import { repeatStock } from "./repeatOffer";
import { priceAtMargin, type PreviousResult } from "./repeatPricing";
import "./previousOrder.css";

const per = (unit: string) => unit === "ea" ? "each" : "per " + unit;

export interface PriorOrder {
  result?: PreviousResult;
  loading: boolean;
  retry: () => void;
}

export function PreviousOrder({ order, history }: {order: SalesOrderRecord; history: PriorOrder}) {
  const { result: prior } = history;
  const notes = order.notes?.filter(n => n.body?.trim()) ?? [];
  const money = (amount: number) => formatMoney(amount, order.currency);
  const earned = prior?.result;
  const difference = earned != null && prior?.estimated != null ? earned - prior.estimated : undefined;
  const line = order.lines.length === 1 ? order.lines[0] : undefined;
  const delivered = line ? stockQty(Number(line.qty_shipped ?? 0)) + " of " + stockQty(Number(line.qty_ordered)) + (line.unit === "ea" ? "" : " " + line.unit) :
    countOf(order.lines.filter(l => Number(l.qty_shipped) > 0).length, "line");
  return <section aria-label="Previous order" className="previous-order">
    <header>
      <strong>From {order.id}</strong>
      <span>{formatShortDate(order.order_date, true)} · {delivered} delivered</span>
      <span><LockKeyhole size={12} aria-hidden/> Private</span>
    </header>
    {prior ? <>
      <dl className="previous-result">
        <div><dt>{prior.sample ? "At order prices" : "Net sales"}</dt><dd>{money(prior.sales)}</dd></div>
        <div><dt>{prior.sample ? "Est. cost" : "Delivery cost"}</dt><dd>{prior.cost != null ? money(prior.cost) : "—"}</dd></div>
        <div><dt>{prior.sample ? "Est. profit" : prior.missingAllowance ? "On record" : prior.complete ? "Earned" : "On deliveries"}</dt>
          <dd>{earned == null ? "—" : money(earned)}</dd></div>
        <div><dt>Margin</dt><dd>{prior.achieved == null ? "—" : prior.achieved.toFixed(1) + "%"}</dd></div>
      </dl>
      {prior.status && <p className="sq-warning">{prior.status}</p>}
      {prior.missingAllowance && <p className="sq-warning">Other costs budgeted at {money(prior.allowance)}. None recorded.</p>}
      {prior.changes.length > 0 && difference != null && <details>
        <summary>{Math.abs(difference) < .005 ? "On estimate" :
          money(Math.abs(difference)) + (difference > 0 ? " above" : " below") + " estimate"} · What changed?</summary>
        <dl className="previous-changes">
          <dt>{prior.view.materials_only ? "After materials" : "Estimated profit"}</dt><dd>{money(prior.estimated!)}</dd>
          {prior.changes.map(({name, amount}) => <div key={name}>
            <dt>{name}</dt><dd className={amount < 0 ? "sq-warning" : ""}>{formatSignedMoney(amount, order.currency)}</dd>
          </div>)}
        </dl>
      </details>}
      {prior.extra > 0 && <details>
        <summary>{money(prior.extra)} in other costs</summary>
        {prior.view.entries.filter(e => ["freight","packaging","labor","outside","other"].includes(e.kind)).map((e, i) =>
          <p key={i}>{e.reference} · {money(Number(e.amount))}</p>)}
      </details>}
    </> : history.loading ? <p>Checking deliveries…</p> :
      <p>Delivery figures unavailable. <button type="button" className="btn-link" onClick={history.retry}>Try again</button></p>}
    {notes.length > 0 && <details>
      <summary>{countOf(notes.length, "order note")} · private</summary>
      {notes.map(note => <p key={note.id}><strong>{note.author}</strong> · {note.body}</p>)}
    </details>}
  </section>;
}

export function SourceOrder({quote, onOpen}: {quote: UnifiedQuoteRow; onOpen: (id: string) => void}) {
  const id = quote.lines[0]?.configuration_json?.repeat_order_id;
  return typeof id === "string" && id ?
    <button type="button" className="btn-link previous-order-link" onClick={() => onOpen(id)}>
      From {id} <ArrowUpRight size={13} aria-hidden/>
    </button> : null;
}

export function PriceComparison({ order, entries, entry, current, unitCost, tracked, stock, useLast, recorded, onRate }: {
  order: SalesOrderRecord; entries: QuoteEntry[]; entry: QuoteEntry; current: number; unitCost: number;
  tracked: boolean; stock: MultiPlantPartDto[]; useLast: (price: string) => void;
  recorded?: QuoteEntry["recorded"]; onRate: (rate?: QuoteEntry["recorded"]) => void;
}) {
  const line = order.lines.find(l => l.line_no === entry.previousLine);
  if (!line) return null;
  const previous = Number(line.unit_price);
  const priorCost = Number(line.configuration_json?.estimated_unit_cost ?? NaN) -
    Number(line.configuration_json?.additional_batch_cost ?? 0) / Number(line.qty_ordered);
  const delta = current - previous;
  const shelf = repeatStock(order, entries, entry, stock);
  const actual = recorded ? Number(recorded.amount) / Number(recorded.quantity) : undefined;
  return <div className="price-comparison">
    <div>
      <span>Last order · {stockQty(Number(line.qty_ordered))} × {formatMoney(previous, order.currency)}</span>
      {Number.isFinite(delta) && <strong>{Math.abs(delta) < .005 ? "Same price" : formatSignedMoney(delta) + " " + per(line.unit)}</strong>}
      {previous > 0 && !(Math.abs(delta) < .005) &&
        <button type="button" className="btn-link" onClick={() => useLast(previous.toFixed(2))}>Use last price</button>}
    </div>
    <div><span>Estimated direct cost {per(line.unit)}</span>
      <span>{Number.isFinite(priorCost) ? formatMoney(priorCost, order.currency) : "Unknown"} → {Number.isFinite(unitCost) ? formatMoney(unitCost) : "Unknown"}</span>
    </div>
    {(actual != null || entry.recorded) && <div>
      {actual != null && <span>Recorded · {formatMoney(actual)} {per(line.unit)}
        {Number.isFinite(priorCost) && Math.abs(actual - priorCost) >= .005 && " (" + formatSignedMoney(actual - priorCost) + ")"}</span>}
      {entry.recorded ? <button type="button" className="btn-link" onClick={() => onRate()}>Use current cost{Number.isFinite(unitCost) && " · " + formatMoney(unitCost)}</button>
        : <button type="button" className="btn-link" onClick={() => onRate(recorded)}>Use recorded cost</button>}
    </div>}
    {tracked && !line.is_configured_mto && (shelf ? <div>
      <span>{shelf.plant} · {stockQty(shelf.free)} free now
        {shelf.demand > 0 && " · " + stockQty(shelf.demand) + " committed"}
        {shelf.reserve > 0 && " · " + stockQty(shelf.reserve) + " safety stock"}</span>
      {shelf.short > 0 && <strong className="sq-warning">{stockQty(shelf.short)} short</strong>}
    </div> : <span>Stock at the original plant is unknown.</span>)}
  </div>;
}

export function RepeatTarget({ previous, target, entries, cost, totals, onPrice }: {
  previous?: PreviousResult; target?: number | null; entries: QuoteEntry[]; cost: number; totals: number[];
  onPrice: (index: number, price: string, target: number) => void;
}) {
  const [goal, setGoal] = useState<string>();
  const [selected, setSelected] = useState(0);
  const index = selected < entries.length ? selected : 0;
  const planned = !previous?.status ? previous?.planned : undefined;
  const achieved = !previous?.status && !previous?.sample && !previous?.missingAllowance ? previous?.achieved : undefined;
  const pct = (n?: number | null) => n != null && n >= 0 && n < 100 ? String(n) : "";
  const preset = pct(target) || pct(planned) || pct(achieved);
  const value = goal ?? preset;
  const other = totals.reduce((sum, amount, i) => i === index ? sum : sum + amount, 0);
  const proposal = priceAtMargin(cost, Number(entries[index].quantity), other, value);
  const change = proposal && proposal.sales - other - totals[index];
  const presets = [
    { name: "Build", value: pct(target) },
    { name: "Last estimate", value: pct(planned) },
    { name: "Last actual", value: pct(achieved) },
  ].filter((p, i, all) => p.value && all.findIndex(q => q.value === p.value) === i);
  return <section className="repeat-target" aria-label="Repeat pricing">
    <label className="sq-field">Target margin (%)
      <input className="input" inputMode="decimal" value={value} placeholder="—" onChange={e => setGoal(e.target.value)}/>
    </label>
    {presets.length > 0 && <div className="repeat-goals">
      {presets.map(p => <button type="button" className="btn-link" key={p.name} aria-pressed={p.value === value}
        onClick={() => setGoal(p.value)}>{p.name} {p.value}%</button>)}
    </div>}
    {entries.length > 1 && <label className="sq-field">Adjust only
      <select className="input" value={index} onChange={e => setSelected(Number(e.target.value))}>
        {entries.map((entry, i) => <option key={i} value={i}>{i + 1} · {entry.description || entry.part}</option>)}
      </select>
    </label>}
    {proposal ? <>
      <dl><dt>Quote at target</dt><dd>{formatMoney(proposal.sales)}</dd>
        <dt>Est. profit</dt><dd>{formatMoney(proposal.profit)}</dd></dl>
      {change != null && Math.abs(change) < .005 ?
        <small>At target · {formatMoney(proposal.price)} {per(entries[index].unit)}</small> : <>
          {Number.isFinite(change) && <small>{formatSignedMoney(change!)} from this draft</small>}
          <button className="btn" type="button" onClick={() => onPrice(index, proposal.price, proposal.targetMargin)}>
            Use {formatMoney(proposal.price)} {per(entries[index].unit)}
          </button>
        </>}
    </> : value && <small>{!Number.isFinite(cost) || cost <= 0 ? "Check the cost of each line." :
      Number(value) >= 100 || !/^\d+(\.\d{1,2})?$/.test(value) ? "Use 0 to 99.99%." :
      "Check the quantities and other prices for this target."}</small>}
  </section>;
}
