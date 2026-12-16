import { useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { ArrowUpRight, ChartNoAxesColumn } from "lucide-react";
import { inBrowserSample } from "../../lib/browserSample";
import { formatMoney, formatShortDate, formatSignedMoney } from "../../lib/format";
import { useAppState } from "../../state/AppStateContext";
import type { SalesOrderRecord } from "../../types/domain";
import { bidBatch, changes, comparisons, orderBatch, postedMargin, unitDifference,
  type Batch, type Entry, type History, type Margin } from "./marginFacts";
import { sampleMargin, type SampleDelivery } from "./sampleMargin";
import { stockQty } from "./planningStock";

const date = (day: string) => formatShortDate(day, true);

export function MarginChange({ view, order, costTitle }: { view: Margin; order: SalesOrderRecord; costTitle: string }) {
  const rows = changes(view, order, inBrowserSample, costTitle);
  const [open, setOpen] = useState(false);
  if (!rows.length) return null;
  return <div className="om-variance">
    <button type="button" className="om-link" aria-expanded={open} onClick={() => setOpen(!open)}>
      {open ? "Hide breakdown" : "What changed?"}
    </button>
    {open && <div role="group" aria-label="Changes from estimate">
      {rows.map(({name, amount}) => <div className="om-pair" key={name}>
        <span>{name}</span><span className={amount < 0 ? "om-loss" : ""}>{formatSignedMoney(amount, order.currency)}</span>
      </div>)}
    </div>}
  </div>;
}

interface Props {
  order: SalesOrderRecord;
  view: Margin;
  history: History;
}

export function BatchHistory({ order, view, history }: Props) {
  const [open, setOpen] = useState(false);
  const [key, choose] = useState("");
  const { orders, quotes } = comparisons(order, history);
  if (!orders.length && !quotes.length) return null;
  const option = orders.find(o => o.key === key) ?? quotes.find(q => q.key === key) ?? orders[0] ?? quotes[0];
  const current = orderBatch(order, view, inBrowserSample);
  return <div className="om-history">
    <button type="button" className="om-link" aria-expanded={open} onClick={() => setOpen(!open)}>
      <ChartNoAxesColumn size={15} aria-hidden/> {open ? "Close comparison" : "Compare orders and quotes"}
    </button>
    {open && <section aria-label="Customer history">
      <label>{view.customer_name || quotes[0]?.quote.customerName || order.customer_id}
        <select className="input" aria-label="Compare with" value={option.key} onChange={e => choose(e.target.value)}>
          {!!orders.length && <optgroup label="Orders">
            {orders.map(({order: o, key}) => <option key={key} value={key}>
              {o.id} · {date(o.order_date)} · {o.lines[0]?.description || o.customer_po}
            </option>)}
          </optgroup>}
          {!!quotes.length && <optgroup label="Quotes">
            {quotes.map(({quote: q, tier, key, status}) => <option key={key} value={key}>
              {q.id} · {tier ? tier.qty + " " + (tier.batch?.unit ?? "units") + " · " : ""}{date(q.date)} · {status} · {q.title}
            </option>)}
          </optgroup>}
        </select>
      </label>
      {"order" in option ?
        <EarlierOrder order={option.order} current={current} onOpen={history.onOrder}/> :
        <Comparison current={current} other={bidBatch(option.quote, option.tier)} currency={order.currency} onOpen={history.onQuote}/>}
    </section>}
  </div>;
}

export function useOrderReport(tenant: string, order: SalesOrderRecord, live: boolean) {
  const client = useQueryClient();
  const { options } = postedMargin(tenant, order);
  const query = useQuery({...options, enabled: live});
  const key = [tenant, order.company, order.id];
  const view = !live ? sampleMargin(order,
    client.getQueryData<SampleDelivery[]>(["sample-deliveries", ...key]) ?? [],
    client.getQueryData<Entry[]>(["sample-order-costs", ...key]) ?? [],
  ) : query.data;
  return { query, view: view?.lines ? view : undefined };
}

function EarlierOrder({order, current, onOpen}: {
  order: SalesOrderRecord; current: Batch; onOpen: (id: string) => void;
}) {
  const { activeTenant } = useAppState();
  const { query, view } = useOrderReport(activeTenant, order, !inBrowserSample);
  if (query.isError) return <p role="alert">Couldn’t load this order.
    {" "}<button type="button" className="om-link" onClick={() => void query.refetch()}>Retry</button></p>;
  if (!view || query.isFetching) return <p role="status">Checking deliveries…</p>;
  return <Comparison current={current} other={orderBatch(order, view, inBrowserSample)} currency={order.currency} onOpen={onOpen}/>;
}

function Comparison({current, other, currency, onOpen}: {
  current: Batch; other: Batch; currency: string; onOpen: (id: string) => void;
}) {
  const diff = unitDifference(current, other);
  const money = (n?: number) => n == null || !Number.isFinite(n) ? "—" : formatMoney(n, currency);
  const result = (b: Batch) => b.result != null ? money(b.result) : b.status ?? "—";
  const perUnit = (b: Batch) => b.result != null && b.shipped ? money(b.result / b.shipped) : "—";
  const qty = (b: Batch) => b.count == null ? "Multiple items" : stockQty(b.count) + (b.unit ? " " + b.unit : "");
  const shipped = (b: Batch) => b.shipped == null ? "—" : stockQty(b.shipped);
  const rate = (b: Batch) => b.result != null && b.sales && b.sales > 0 ? (100 * b.result / b.sales).toFixed(1) + "%" : "—";
  const basis = (b: Batch) => b.estimate == null ? "—" : money(b.estimate) + (b.materialsOnly ? " *" : "");
  const row = (label: string, cell: (b: Batch) => string, strong = false) =>
    <tr className={strong ? "om-emphasis" : undefined}>
      <th scope="row">{label}</th><td>{cell(other)}</td><td>{cell(current)}</td>
    </tr>;
  return <>
    <table className="om-compare" aria-label="Orders and quotes before tax">
      <thead><tr>
        <th scope="col">Before tax</th>
        <th scope="col"><button type="button" className="om-link" onClick={() => onOpen(other.id)}>{other.id} <ArrowUpRight size={12} aria-hidden /></button></th>
        <th scope="col">This order</th>
      </tr></thead>
      <tbody>
        {row("Date", b => date(b.date))}
        {(current.item || other.item) && row("Product", b => b.item ?? "Multiple items")}
        {row("Quantity", qty)}
        {(current.price != null || other.price != null) && row("Unit price", b => money(b.price))}
        {!!other.setup && row("Setup", b => money(b.setup))}
        {row("Total", b => money(b.sale))}
        {row("Estimated cost", b => money(b.cost))}
        {row("Est. margin", basis, true)}
        {row("Shipped", shipped)}
        {row("Est. on shipments", b => money(b.expected))}
        {!inBrowserSample && (current.sales != null || other.sales != null) && row("Net sales", b => money(b.sales))}
        {row(inBrowserSample ? "Sample result" : "Delivered margin", result, true)}
        {(current.result != null || other.result != null) && row("Margin %", rate)}
        {diff != null && row("Per shipped unit", perUnit)}
      </tbody>
    </table>
    {diff != null && <p className="om-change">
      {formatSignedMoney(diff, currency)} per shipped unit vs. {other.id}
    </p>}
    {(current.materialsOnly || other.materialsOnly) && <p className="om-muted">* Estimate covers materials only.</p>}
    {(current.cash != null || other.cash != null) && <div className="om-cash-comparison">
      <span>Net payments incl. tax</span><span>{money(other.cash)}</span><span>{money(current.cash)}</span>
    </div>}
  </>;
}
