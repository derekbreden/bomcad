import { useState } from "react";
import { createPortal } from "react-dom";
import { skipToken, useQuery, useQueryClient } from "@tanstack/react-query";
import { ArrowUpRight, ChevronDown, ChevronRight, Plus, ReceiptText } from "lucide-react";
import { apiRequest, formatApiError, type OpenApiSchemas } from "../../api/client";
import { inBrowserSample } from "../../lib/browserSample";
import { currencyMinorUnits, formatMoney, formatShortDate, todayIsoDate } from "../../lib/format";
import { InvoiceBalance, useOpenInvoice } from "./InvoiceBalance";
import { pickupHold } from "./counterCheckout";
import { useAppState, useCapabilities } from "../../state/AppStateContext";
import type { SalesOrderRecord } from "../../types/domain";
import { CreateInvoiceModal, type DeliveryInvoice } from "../books/components/InvoiceModals";
import { RecordPaymentModal } from "../books/components/RecordPaymentModal";
import { nonStock, serviceVisitId } from "./SalesQuoteModel";
import { sampleMargin, type SampleDelivery } from "./sampleMargin";
import { BatchHistory, MarginChange } from "./BatchHistory";
import { cashEntry, deliveryResult, deliverySales, estimatedDelivery, postedMargin, type History, type Margin as View, type Entry } from "./marginFacts";
import "./orderMargin.css";

type Change = OpenApiSchemas["OrderMarginChange"];
type Expense = Extract<Change, { action: "record" }>;
type Input = Omit<Expense, "company" | "expected_version"> | { action: "remove"; entry_id: string } | { action: "link"; document_id: string };

const labels: Record<string, string> = {
  shipment: "Goods shipped", restocked: "Returned to stock", scrapped: "Written off", replacement: "Replacement",
  invoice: "Invoice", reversed: "Reversed document", credit: "Credit", exchange: "Exchange", goods: "Goods cost", excluded: "Excluded",
  freight: "Outbound freight", packaging: "Packaging", labor: "Extra labor", outside: "Outside service", other: "Other cost",
};
const bookKinds = ["invoice", "credit", "exchange"];
const expenses = ["freight", "packaging", "labor", "outside", "other"];

type CatalogKinds = ReadonlyMap<string, string>;

export function OrderMargin({ order, history, kinds }: { order: SalesOrderRecord; history?: History; kinds?: CatalogKinds }) {
  const { activeTenant, liveAuthenticated } = useAppState();
  if (inBrowserSample) return <SampleMargin kinds={kinds} order={order} history={history} tenant={activeTenant} />;
  if (!liveAuthenticated) return null;
  return <PostedMargin kinds={kinds} order={order} history={history} tenant={activeTenant} />;
}

/** Where a delivered order stands with its customer: invoiced, and whether its invoices are paid. */
export function OrderStanding({ order, label }: { order: SalesOrderRecord; label: string }) {
  const { activeTenant, liveAuthenticated } = useAppState();
  const margin = useQuery({ ...postedMargin(activeTenant, order).options, enabled: liveAuthenticated && !inBrowserSample });
  const bills = margin.data?.entries?.filter(entry => entry.receivable) ?? [];
  const open = bills.reduce((sum, entry) => sum + Number(entry.receivable?.open_amount ?? 0), 0);
  const [tone, text] = !bills.length ? ["neutral", label]
    : open > 0 ? ["warn", `Invoiced · ${formatMoney(open, order.currency)} open`] : ["ok", "Paid"];
  return <span className={`status-signal ${tone}`}><span className="dot" /><span>{text}</span></span>;
}

interface Props {
  kinds?: CatalogKinds;
  order: SalesOrderRecord;
  tenant: string;
  history?: History;
}

function SampleMargin({ order, tenant, history, kinds }: Props) {
  const client = useQueryClient();
  const costKey = ["sample-order-costs", tenant, order.company, order.id];
  const {data: deliveries = []} = useQuery<SampleDelivery[]>({
    queryKey: ["sample-deliveries", tenant, order.company, order.id], queryFn: skipToken,
  });
  const {data: costs = []} = useQuery<Entry[]>({ queryKey: costKey, queryFn: skipToken, gcTime: Infinity });
  function save(change: Input) {
    if (change.action === "remove") {
      client.setQueryData(costKey, costs.filter(c => c.entry_id !== change.entry_id));
    } else if (change.action === "record") {
      const reference = change.reference.trim();
      if (costs.some(e => e.reference.toLowerCase() === reference.toLowerCase())) {
        return Promise.reject(new Error("That receipt is already in the order."));
      }
      const entry: Entry = { entry_id: reference, reference, date: change.date, amount: change.amount, kind: change.category, detail: "Sample" };
      client.setQueryData(costKey, [...costs, entry]);
    }
    return Promise.resolve();
  }
  return <MarginPanel kinds={kinds} order={order} history={history} view={sampleMargin(order, deliveries, costs)} save={save} />;
}

function PostedMargin({ order, tenant, history, kinds }: Props) {
  const client = useQueryClient();
  const { path, invoicePath, options } = postedMargin(tenant, order);
  const { queryKey } = options;
  const query = useQuery(options);
  if (query.isError) return (
    <div className="order-margin">
      <span role="alert">Couldn’t load order margin. {formatApiError(query.error).message}</span>{" "}
      <button type="button" className="btn btn-sm" onClick={() => void query.refetch()}>Retry</button>
    </div>
  );
  const view = query.data;
  if (!view?.lines) return null;
  const version = view.version;
  async function post(url: string, body: Record<string, unknown>) {
    try {
      await client.cancelQueries({queryKey});
      const updated = await apiRequest<View>(url, {method: "POST", body});
      client.setQueryData(queryKey, updated);
    } catch (error) {
      void query.refetch();
      throw error;
    }
  }
  return <MarginPanel kinds={kinds} order={order} history={history} view={view}
    save={change => post(path, { ...change, expected_version: version, company: order.company } satisfies Change)}
    postDelivery={body => post(invoicePath, { ...body, expected_version: version, currency: order.currency })}
    onPaid={() => void query.refetch()} />;
}

type PostDelivery = DeliveryInvoice["order"]["post"];

function invoiceFor(order: SalesOrderRecord, view: View, invoiceId: string, post: PostDelivery, kinds?: CatalogKinds): DeliveryInvoice {
  return {
    customerId: order.customer_id,
    customerName: view.customer_name,
    order: {
      id: order.id, invoiceId, post, company: order.company, customerPo: order.customer_po,
      termsDays: order.payment_terms_days, shipTo: order.ship_to, currency: order.currency,
    },
    lines: order.lines.flatMap(line => {
      const remaining = view.lines.find(l => l.line_no === line.line_no)?.unbilled;
      const job = serviceVisitId(line);
      const work = Boolean(job) || kinds?.get(line.item_id) === "service";
      const description = line.description.trim() || line.item_id;
      return remaining && Number(remaining) > 0 ? [{
        line_no: line.line_no, job, part_id: line.item_id, description: work && line.unit !== "ea" ? `${description} (${line.unit})` : description,
        quantity: remaining, unit_price: line.unit_price, is_service: work,
      }] : [];
    }),
  };
}

function ratio(value: number, sales: number) {
  return sales > 0 ? ` · ${(100 * value / sales).toFixed(1)}%` : "";
}

function MarginPanel({ order, view, history, save, kinds, postDelivery, onPaid }: {
  postDelivery?: PostDelivery;
  onPaid?: () => void;
  kinds?: CatalogKinds;
  history?: History;
  order: SalesOrderRecord;
  view: View;
  save: (change: Input) => Promise<void>;
}) {
  const openBook = useOpenInvoice();
  const caps = useCapabilities();
  const [expanded, setExpanded] = useState<boolean>();
  const [invoice, setInvoice] = useState<DeliveryInvoice>();
  const [paying, setPaying] = useState<Entry>();
  const [form, setForm] = useState<"cost" | "link" | null>(null);
  const [selected, setSelected] = useState("");
  const [category, setCategory] = useState("freight");
  const [remove, setRemove] = useState<Entry>();
  const [pending, setPending] = useState(false);
  const [error, setError] = useState("");
  const money = (n: string | number) => formatMoney(n, order.currency);
  const shipped = order.lines.some(line => Number(line.qty_shipped) > 0);
  const open = expanded ?? shipped;
  const needsCost = view.lines.filter(l => Number(l.uncosted) > 0);
  const work = order.lines.some(line => nonStock(kinds?.get(line.item_id)));
  const shipmentLabel = pickupHold(order) ? "Picked up" : work ? "Delivery" : labels.shipment;
  const missingLabel = (lineNo: number, qty: string) => {
    const line = order.lines.find(l => l.line_no === lineNo);
    return line && nonStock(kinds?.get(line.item_id))
      ? `${Number(qty)} ${line.unit} · ${line.description}` : `${Number(qty)} × ${line?.item_id}`;
  };
  const unbilled = view.lines.some(l => Number(l.unbilled) > 0);
  const invoiceId = `INV-${order.id}-${view.entries.filter(e => e.kind === "invoice" || e.kind === "reversed").length + 1}`;
  const priorInvoice = view.available.some(e => e.reference === invoiceId && e.kind === "invoice");
  const estimated = estimatedDelivery(view, inBrowserSample);
  const net = deliverySales(view, inBrowserSample);
  const extra = Number(view.additional_cost);
  const delivered = Number(view.delivered_value);
  const result = deliveryResult(view, inBrowserSample);
  const payments = view.entries.filter(cashEntry);
  const records = view.entries.filter(e => !cashEntry(e));
  const estimate = view.estimated_margin;
  const quote = order.lines.find(l => l.configuration_json?.quote_id)?.configuration_json?.quote_id;
  const planned = view.materials_only ? "After materials" : "Estimated margin";
  const ordered = order.lines[0];
  const deliveryCount = order.lines.length === 1 && ordered
    ? `${Number(ordered.qty_shipped)} of ${Number(ordered.qty_ordered)} delivered` : "Deliveries";
  const expenseTypes = new Set(view.entries.filter(e => expenses.includes(e.kind)).map(e => e.kind));
  const costTitle = expenseTypes.size === 1 ? labels[Array.from(expenseTypes)[0]] : "Additional costs";
  const summary = !shipped ? planned : result != null ? (estimated ? "Estimated on deliveries" : "Delivered margin")
    : view.gaps.length ? "Review delivery" : needsCost.length ? (work ? "Missing cost" : "Missing goods cost") : "Unbilled delivery";
  const summaryValue = shipped ? result : estimate == null ? undefined : Number(estimate);
  const summarySales = shipped ? net : Number(view.order_value);
  function clear() {
    setForm(null);
    setRemove(undefined);
    setError("");
    setSelected("");
  }
  function linkForm() {
    clear();
    setForm("link");
    if (priorInvoice) setSelected(invoiceId);
  }
  async function submit(input: Input) {
    if (pending) return;
    setPending(true);
    setError("");
    try {
      await save(input);
      clear();
      setExpanded(true);
    } catch (err) {
      setError(formatApiError(err).message);
    } finally { setPending(false); }
  }
  function linkButton(entry: Entry) {
    return <button type="button" className="om-link" onClick={() => openBook(entry)}>
      {entry.reference}<ArrowUpRight size={13} aria-hidden />
    </button>;
  }
  const invoiceButton = postDelivery && view.can_invoice && !priorInvoice && (
    <button type="button" className="btn btn-primary" disabled={pending} onClick={() => {
      clear();
      setInvoice(invoiceFor(order, view, invoiceId, postDelivery, kinds));
    }}><ReceiptText size={14} /> Invoice delivery</button>
  );
  const included = (value: number | string, label: string) => (
    <div className="om-pair"><span>{label}</span><span>{money(value)}</span></div>
  );

  return (
    <section className="order-margin" aria-label="Order margin">
      <button type="button" className="om-heading" aria-expanded={open} onClick={() => setExpanded(!open)}>
        {open ? <ChevronDown size={16} /> : <ChevronRight size={16} />}
        <span>Order margin<small>{summary}</small></span>
        <strong className={summaryValue != null && summaryValue < 0 ? "om-loss" : ""}>
          {summaryValue != null ? money(summaryValue) + ratio(summaryValue, summarySales)
            : shipped ? money(delivered) + " shipped" : "No cost estimate"}
        </strong>
      </button>
      {open && <div className="om-body">
        <div className="om-pair om-label">
          {history && typeof quote === "string" && history.quotes.some(q => q.id === quote && q.customerId === order.customer_id)
            ? <button type="button" className="om-link" onClick={() => history.onQuote(quote)}>{quote}<ArrowUpRight size={13} aria-hidden/></button>
            : <strong>{String(quote || "At order")}</strong>}
          <span>Whole order</span>
        </div>
        {included(view.order_value, "Selling price")}
        {view.estimated_cost == null
          ? <p className="om-muted">{quote ? "No cost estimate at quote time for " : "No cost estimate on the order for "}{view.lines.filter(l => l.estimated_unit_cost == null).map(l => order.lines.find(s => s.line_no === l.line_no)?.item_id).join(", ")}.</p>
          : <>
            {included(-Number(view.estimated_cost), view.materials_only ? "Estimated materials" : "Estimated cost")}
            <div className="om-pair om-sum"><span>{planned}</span><span>{money(estimate!)}{ratio(Number(estimate), Number(view.order_value))}</span></div>
          </>}
        {shipped && <>
          <div className="om-pair om-label"><strong>{deliveryCount}</strong><span>{estimated ? "Sample estimate" : "Before tax"}</span></div>
          {(estimated || delivered !== Number(view.invoiced)) && included(delivered, "At order prices")}
          {!estimated && <>
            {included(view.invoiced, "Invoiced")}
            {Number(view.credits) !== 0 && <>
              {included(-Number(view.credits), "Customer credits")}
              {included(net, "Net sales")}
            </>}
          </>}
          {included(-Number(view.goods_cost), work
            ? (estimated ? "Estimated line costs" : needsCost.length ? "Known line costs" : "Cost of delivered items")
            : (estimated ? "Estimated cost of goods" : needsCost.length ? "Known cost of goods" : "Cost of goods"))}
          {Number(view.return_cost_change) !== 0 && included(-Number(view.return_cost_change), "Returns and replacements")}
        </>}
        {extra > 0 && included(-extra, costTitle)}
        {!shipped && extra > 0 && estimate != null && included(Number(estimate) - extra, "Estimate after extra costs")}
        {result != null && <>
          <div className="om-pair om-sum"><span>{summary}</span><span className={result < 0 ? "om-loss" : ""}>{money(result)}{ratio(result, summarySales)}</span></div>
          {view.delivered_estimate != null && <div className="om-pair om-muted">
            <span>Vs. {money(view.delivered_estimate)} {view.materials_only ? "after materials" : "estimated"} for this delivery</span>
            <span>{formatMoney(result - Number(view.delivered_estimate), order.currency, true)}</span>
          </div>}
          <MarginChange view={view} order={order} costTitle={costTitle}/>
        </>}
        {!inBrowserSample && unbilled && <p className="om-muted">To invoice · {view.lines.filter(l => Number(l.unbilled) > 0).map(l =>
          `${Number(l.unbilled)} × ${order.lines.find(s => s.line_no === l.line_no)?.item_id}`).join(", ")}</p>}
        {needsCost.map(l => <p className="om-gap" key={l.line_no}>
          Missing cost for {missingLabel(l.line_no, l.uncosted)}.
        </p>)}
        {view.gaps.map((gap, index) => <p key={index} className="om-gap">{gap}</p>)}
        {priorInvoice && <p className="om-gap">{invoiceId} is in Books. Link it to this order.</p>}
        {history && <BatchHistory order={order} view={view} history={history}/>}
        {records.length > 0 && <>
          <div className="om-pair om-label"><strong>Records</strong><span>Before tax</span></div>
          {records.map((entry, i) => <div className="om-record" key={entry.entry_id ?? i}>
            <div>
              <span>{entry.kind === "shipment" ? shipmentLabel : work && entry.kind === "goods" ? "Direct cost" : labels[entry.kind]} · </span>
              {bookKinds.includes(entry.kind) ? linkButton(entry) : entry.reference}
              <small>{[formatShortDate(entry.date, true), expenses.includes(entry.kind) ? null : entry.detail].filter(Boolean).join(" · ")}</small>
              {entry.receivable && <InvoiceBalance account={entry.receivable} currency={order.currency} records={records}/>}
              {entry.receivable && Number(entry.receivable.open_amount) > 0 && onPaid &&
                (caps.can_post_invoice || caps.can_post_journal) &&
                <button type="button" className="btn btn-sm om-pay" disabled={pending} onClick={() => setPaying(entry)}>
                  Record payment
                </button>}
            </div>
            <div>
              <span>{money(entry.amount)}</span>
              {entry.entry_id && view.can_edit &&
                <button type="button" className="om-link" aria-label={`Remove ${entry.reference}`} disabled={pending}
                  onClick={() => { clear(); setRemove(entry); }}>{bookKinds.includes(entry.kind) ? "Unlink" : "Remove"}</button>}
            </div>
          </div>)}
        </>}
        {payments.length > 0 && <>
          <div className="om-pair om-label"><strong>Payments and refunds</strong><span>Including tax</span></div>
          {payments.map((entry, i) => {
            const invoice = records.find(e => bookKinds.includes(e.kind) && e.reference === entry.detail);
            return <div className="om-record" key={i}>
              <div>{entry.kind === "refund" ? "Refund" : "Payment"} · {entry.reference}
                <small>{formatShortDate(entry.date, true)} · {invoice ?
                  <button type="button" className="om-link" onClick={() => openBook(invoice)}>Open {invoice.reference}</button> : entry.detail}</small>
              </div>
              <span>{money(entry.amount)}</span>
            </div>;
          })}
          {payments.length > 1 && <div className="om-pair om-sum"><span>Net payments</span>
            <span>{money(payments.reduce((sum, entry) => sum + Number(entry.amount), 0))}</span>
          </div>}
        </>}
        {remove && <div className="om-form">
          <span>Remove {remove.reference} from this order? Books keeps its records.</span>
          <div className="om-actions">
            <button type="button" className="btn" disabled={pending} onClick={clear}>Cancel</button>
            <button type="button" className="btn btn-primary" disabled={pending} onClick={() => void submit({ action: "remove", entry_id: remove.entry_id! })}>Remove from order</button>
          </div>
        </div>}
        {!form && !remove && <div className="om-actions">
          {invoiceButton}
          {view.can_edit && view.available.length > 0 &&
            <button type="button" className="btn" onClick={linkForm} disabled={pending}>Link from Books</button>}
          {view.can_edit && order.status !== "cancelled" && <button type="button" className="btn" disabled={pending}
            onClick={() => { clear(); setForm("cost"); setCategory(!inBrowserSample && needsCost.length ? `goods-${needsCost[0].line_no}` : "freight"); }}>
            <Plus size={14} /> Record cost
          </button>}
        </div>}
        {form === "link" && <div className="om-form">
          <label className="field">Document for {view.customer_name || order.customer_id}
            <select className="select" value={selected} onChange={e => setSelected(e.target.value)}>
              <option value="">Select a document</option>
              {view.available.map(e => <option key={e.reference} value={e.reference}>
                {labels[e.kind]} {e.reference} · {formatShortDate(e.date)} · {money(e.amount)}
              </option>)}
            </select>
          </label>
          {view.available.filter(e => e.reference === selected).map(e =>
            <p key={e.reference}>{linkButton(e)} {e.detail} · Whole document before tax</p>)}
          <div className="om-actions">
            <button type="button" className="btn" disabled={pending} onClick={clear}>Cancel</button>
            <button type="button" className="btn btn-primary" disabled={!selected || pending}
              onClick={() => void submit({action: "link", document_id: selected})}>Link document</button>
          </div>
        </div>}
        {form === "cost" && <form className="om-form" onSubmit={event => {
          event.preventDefault();
          const data = new FormData(event.currentTarget);
          const reference = String(data.get("reference")).trim();
          if (!reference) { setError("Enter a receipt, timesheet or other reference."); return; }
          void submit({
            action: "record", reference, amount: String(data.get("amount")), date: String(data.get("date")),
            ...(category.startsWith("goods-") ? { category: "goods", line_no: Number(category.slice(6)) } : { category: category as Expense["category"] }),
          });
        }}>
          <label className="field">Cost to include
            <select className="select" value={category} onChange={e => setCategory(e.target.value)}>
              {!inBrowserSample && needsCost.map(l => <option key={l.line_no} value={`goods-${l.line_no}`}>
                {work ? "Delivery" : "Goods"} · {missingLabel(l.line_no, l.uncosted)}
              </option>)}
              {expenses.map(k => <option key={k} value={k}>{labels[k]}</option>)}
            </select>
          </label>
          <div className="om-fields">
            <label className="field">Total cost ({order.currency})
              <input name="amount" className="input" type="number" inputMode="decimal" required
                step={10 ** -currencyMinorUnits(order.currency)} min={10 ** -currencyMinorUnits(order.currency)} />
            </label>
            <label className="field">Cost date
              <input name="date" className="input" type="date" required defaultValue={todayIsoDate()} />
            </label>
          </div>
          <label className="field">Receipt or reference
            <input name="reference" className="input" required maxLength={120} placeholder="Carrier bill, packing slip or timesheet" />
          </label>
          <p>Enter only costs missing from the stock value. Saving here leaves Books untouched.</p>
          <div className="om-actions">
            <button type="button" className="btn" disabled={pending} onClick={clear}>Cancel</button>
            <button type="submit" className="btn btn-primary" disabled={pending}>Save cost</button>
          </div>
        </form>}
        {error && <p role="alert" className="om-gap">{error}</p>}
      </div>}
      {invoice && createPortal(<CreateInvoiceModal open prefill={invoice}
        onClose={() => setInvoice(undefined)}
        onPosted={() => setExpanded(true)}
      />, document.body)}
      {paying?.receivable && createPortal(<RecordPaymentModal open invoice={{
        id: paying.reference, customer: view.customer_name || order.customer_id, customerId: order.customer_id,
        total: paying.receivable.total, balanceDue: paying.receivable.open_amount, issueDate: paying.date,
      }} onClose={() => setPaying(undefined)} onPosted={() => onPaid?.()} />, document.body)}
    </section>
  );
}
