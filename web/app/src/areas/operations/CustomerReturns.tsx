import { useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { Plus, RotateCcw } from "lucide-react";
import { bomcadApi, formatApiError } from "../../api/client";
import { DrawerModal } from "../../components/DrawerModal";
import { RowActionMenu, type RowActionItem } from "../../components/RowActionMenu";
import { formatMoney, formatShortDate, parseDecimal, todayIsoDate } from "../../lib/format";
import { emitNavHints } from "../../lib/navHints";
import { useAppState, useCapabilities } from "../../state/AppStateContext";
import type { SalesOrderRecord } from "../../types/domain";
import { extractLiveInvoices } from "../books/MoneyInView";
import { CreditMemoRmaModal, type ReturnToCredit } from "../books/components/InvoiceModals";
import { returnShelf, shelfLabel, useReturnStock } from "../books/components/returnShelf";

type Destination = "fg" | "quarantine" | "scrap";

const destinations: Array<{ value: Destination; label: string; done: string }> = [
  { value: "fg", label: "Back on the shelf", done: "back on the shelf" },
  { value: "quarantine", label: "Hold for inspection", done: "held for inspection" },
  { value: "scrap", label: "Scrap it", done: "scrapped" },
];

interface ShelvedGoods {
  part_id: string;
  name: string;
  quantity: string;
  destination: Destination;
  plant: string;
  storage_location: string;
  value: string;
}

interface ReturnLine {
  line_no: number;
  item_id: string;
  description: string;
  qty_authorized: string;
  qty_received: string;
  qty_remaining: string;
  unit_price: string;
  destination: Destination;
}

/** A return authorized in Sales, as the server reports it. */
export interface CustomerRma {
  id: string;
  customer_id: string;
  sales_order_id?: string | null;
  currency: string;
  status: "authorized" | "partially_received" | "received" | "credited";
  reason: string;
  authorized_total: string;
  received_total: string;
  credit_id?: string | null;
  credit_total?: string | null;
  lines: ReturnLine[];
  receipts: Array<{ posting_date: string; goods: ShelvedGoods[] }>;
  created_at: string;
}

interface Props {
  tenant: string;
  company: string;
  customer: { id: string; name: string };
  orders: SalesOrderRecord[];
  onOpenOrder: (orderId: string) => void;
  onOpenBooksReceivables: () => void;
  onToast: (toast: { tone: "ok" | "warn" | "error" | "info"; title: string; detail?: string }) => void;
  onError: (context: string, err: unknown) => void;
}

const count = (value: string) => parseDecimal(value).toString();

function goodsSummary(goods: ShelvedGoods[]) {
  return goods.map(g => `${count(g.quantity)} × ${g.name} ${destinations.find(d => d.value === g.destination)?.done ?? ""}`.trim())
    .join(" · ");
}

function returnedGoods(rma: CustomerRma) {
  return rma.receipts.flatMap(r => r.goods);
}

export function CustomerReturns({ tenant, company, customer, orders, onOpenOrder, onOpenBooksReceivables, onToast, onError }: Props) {
  const caps = useCapabilities();
  const { isLiveServerConnected } = useAppState();
  const queryClient = useQueryClient();
  const person = !caps.is_agent;
  const canAuthorize = person && (caps.can_write_sales || caps.can_manage_quality || caps.is_admin);
  const canReceive = person && (caps.can_post_stock || caps.is_admin);
  const canCredit = person && (caps.can_post_journal || caps.can_manage_finance_master || caps.is_admin);
  const canAsk = person && !canCredit && (caps.can_write_sales || caps.can_write_draft);
  const today = todayIsoDate();
  const rmasQuery = useQuery({
    queryKey: ["crm-rmas", tenant, company],
    queryFn: async () => (await bomcadApi.listCrmRmas(tenant, { company })) as unknown as { rmas: CustomerRma[] },
    enabled: isLiveServerConnected,
    retry: false,
  });
  const booksQuery = useQuery({
    queryKey: ["books-invoices", tenant, today, company],
    queryFn: () => bomcadApi.booksOp<unknown>(tenant, "books.invoices.list", { as_of: today, company }),
    enabled: isLiveServerConnected,
    retry: false,
  });
  const [authorizing, setAuthorizing] = useState(false);
  const [receiving, setReceiving] = useState<CustomerRma | null>(null);
  const [crediting, setCrediting] = useState<CustomerRma | null>(null);
  const [asking, setAsking] = useState<string | null>(null);

  const books = extractLiveInvoices(booksQuery.data) ?? [];
  const credits = new Map(books.map(row => [row.id, row]));
  const rmas = (rmasQuery.data?.rmas ?? []).filter(r => r.customer_id === customer.id);
  const moneyIn = books.filter(row => row.customerId === customer.id && !row.rmaId
    && (row.source === "Credit memo" || row.source === "Warranty exchange")
    && row.lines?.some(line => line.part_id && !line.is_service));
  const rows = [
    ...rmas.map(rma => ({ date: rma.created_at.slice(0, 10), rma, credit: undefined })),
    ...moneyIn.map(credit => ({ date: credit.issueDate, rma: undefined, credit })),
  ].sort((a, b) => b.date.localeCompare(a.date));

  const openCredit = (id: string) => {
    emitNavHints({ "bomcad.books.focusInvoiceId": id, "bomcad.books.invoiceDate": credits.get(id)?.issueDate ?? today });
    onOpenBooksReceivables();
  };

  const askFinance = async (rma: CustomerRma) => {
    setAsking(rma.id);
    try {
      const res = await bomcadApi.createHubEscalation(tenant, {
        company,
        department: "finance",
        title: `Credit return ${rma.id}`,
        summary: `${customer.name} sent back ${goodsSummary(returnedGoods(rma))}. Credit ${formatMoney(rma.received_total, rma.currency)} for return ${rma.id}: ${rma.reason}.`,
        priority: "normal",
        pre_order: false,
        entity_kind: rma.sales_order_id ? "sales_order" : "customer",
        entity_id: rma.sales_order_id || rma.customer_id,
        customer_id: rma.customer_id,
        customer_name: customer.name,
      });
      const ticket = String(res.id ?? (res.escalation as Record<string, unknown> | undefined)?.id ?? "");
      await Promise.all([["hub-escalations-summary", tenant], ["hub-escalations", tenant]]
        .map(queryKey => queryClient.invalidateQueries({ queryKey })));
      onToast({ tone: "ok", title: `Asked Finance to credit ${rma.id}`, detail: ticket || undefined });
    } catch (err) {
      onError("Ask Finance to credit", err);
    } finally {
      setAsking(null);
    }
  };

  const rmaActions = (rma: CustomerRma) => {
    const received = returnedGoods(rma).length > 0;
    const open = rma.status !== "credited";
    const actions: RowActionItem[] = [
      ...(canReceive && open && rma.status !== "received"
        ? [{ label: "Receive", onClick: () => setReceiving(rma), testId: `return-receive-${rma.id}` }] : []),
      ...(canCredit && open && received
        ? [{ label: "Credit", onClick: () => setCrediting(rma), testId: `return-credit-${rma.id}` }] : []),
      ...(canAsk && open && received
        ? [{ label: asking === rma.id ? "Asking…" : "Ask Finance to credit", disabled: asking === rma.id, onClick: () => void askFinance(rma) }] : []),
      ...(rma.credit_id ? [{ label: `Open ${rma.credit_id}`, onClick: () => openCredit(rma.credit_id!) }] : []),
      ...(rma.sales_order_id ? [{ label: `Open order ${rma.sales_order_id}`, onClick: () => onOpenOrder(rma.sales_order_id!) }] : []),
    ];
    return <RowActionMenu menuLabel={`Actions for return ${rma.id}`} primary={actions[0]} overflow={actions.slice(1)} />;
  };

  const rmaStatus = (rma: CustomerRma) => {
    if (rma.credit_id) {
      const credit = credits.get(rma.credit_id);
      return <>
        <div>Credited on {rma.credit_id}</div>
        {credit && <div className="cell-muted">{credit.status}</div>}
      </>;
    }
    if (rma.status === "authorized") return "Waiting for goods";
    if (rma.status === "received") return "Received";
    const received = rma.lines.reduce((sum, l) => sum + parseDecimal(l.qty_received), 0);
    const expected = rma.lines.reduce((sum, l) => sum + parseDecimal(l.qty_authorized), 0);
    return `${received} of ${expected} received`;
  };

  return (
    <div className="card-body" data-testid="crm-rmas-panel" style={{ display: "flex", flexDirection: "column", gap: 12 }}>
      <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center" }}>
        <h3 className="card-title" style={{ fontSize: "var(--text-sm)" }}><RotateCcw size={13} /><span>Returns</span></h3>
        {canAuthorize && <button type="button" className="btn btn-primary" data-testid="crm-new-rma-btn" onClick={() => setAuthorizing(true)}>
          <Plus size={13} /><span>Authorize return</span>
        </button>}
      </div>
      {rmasQuery.isError && <p role="alert">Couldn’t load returns. <button type="button" className="btn-link"
        onClick={() => void rmasQuery.refetch()}>Try again</button></p>}
      <div className="table-wrap">
        <table className="data-table stack-on-phone">
          <thead><tr><th>Return</th><th>What came back</th><th className="align-right">Amount</th><th>Status</th><th className="align-right">Actions</th></tr></thead>
          <tbody>
            {rows.length === 0 ? (
              <tr><td colSpan={5} className="cell-muted">{rmasQuery.isLoading ? "Loading returns…" : `No returns from ${customer.name}.`}</td></tr>
            ) : rows.map(({ rma, credit }) => rma ? (
              <tr key={rma.id} data-testid={`return-row-${rma.id}`}>
                <td className="mono" style={{ fontWeight: 700 }}>
                  {rma.id}
                  {rma.sales_order_id && <div className="cell-muted">Order {rma.sales_order_id}</div>}
                </td>
                <td data-label="What came back">
                  <div>{rma.lines.map(l => `${count(l.qty_authorized)} × ${l.description}`).join(" · ")}</div>
                  <div className="cell-muted">{rma.reason}</div>
                </td>
                <td data-label="Amount" className="align-right money">
                  {formatMoney(rma.credit_total ?? rma.authorized_total, rma.currency)}
                </td>
                <td data-label="Status">{rmaStatus(rma)}</td>
                <td className="align-right">{rmaActions(rma)}</td>
              </tr>
            ) : credit && (
              <tr key={credit.id} data-testid={`return-row-${credit.id}`}>
                <td className="mono" style={{ fontWeight: 700 }}>
                  {credit.id}
                  <div className="cell-muted">{formatShortDate(credit.issueDate, true)}</div>
                </td>
                <td data-label="What came back">{credit.lines?.[0]?.description}</td>
                <td data-label="Amount" className="align-right money">{formatMoney(Math.abs(parseDecimal(credit.total)))}</td>
                <td data-label="Status">{credit.status}</td>
                <td className="align-right">
                  <RowActionMenu menuLabel={`Actions for ${credit.id}`}
                    primary={{ label: "Open in Money In", onClick: () => openCredit(credit.id) }} />
                </td>
              </tr>
            ))}
          </tbody>
        </table>
      </div>

      {authorizing && <AuthorizeReturn tenant={tenant} company={company} customer={customer} orders={orders}
        onClose={() => setAuthorizing(false)}
        onSaved={id => { setAuthorizing(false); onToast({ tone: "ok", title: `Return ${id} authorized` }); }}
        onError={onError} />}
      {receiving && <ReceiveReturn tenant={tenant} company={company} rma={receiving}
        onClose={() => setReceiving(null)}
        onReceived={goods => { setReceiving(null); onToast({ tone: "ok", title: `Received ${goodsSummary(goods)}`,
          detail: [...new Set(goods.map(g => `${g.plant} · ${g.storage_location}`))].join(", ") }); }} />}
      <CreditMemoRmaModal open={Boolean(crediting)} rma={crediting ? toCredit(crediting, company, customer) : undefined}
        onClose={() => setCrediting(null)} />
    </div>
  );
}

function toCredit(rma: CustomerRma, company: string, customer: { id: string; name: string }): ReturnToCredit {
  return {
    id: rma.id,
    company,
    customerId: customer.id,
    customer: customer.name,
    reason: rma.reason,
    receivedTotal: rma.received_total,
    goods: goodsSummary(returnedGoods(rma)),
  };
}

function AuthorizeReturn({ tenant, company, customer, orders, onClose, onSaved, onError }: {
  tenant: string;
  company: string;
  customer: { id: string; name: string };
  orders: SalesOrderRecord[];
  onClose: () => void;
  onSaved: (id: string) => void;
  onError: (context: string, err: unknown) => void;
}) {
  const queryClient = useQueryClient();
  const { items } = useReturnStock(true);
  const [orderId, setOrderId] = useState("");
  const [itemId, setItemId] = useState("");
  const [qty, setQty] = useState("1");
  const [price, setPrice] = useState("");
  const [destination, setDestination] = useState<Destination>("quarantine");
  const [reason, setReason] = useState("");
  const [saving, setSaving] = useState(false);
  const order = orders.find(o => o.id === orderId);
  const valid = itemId.trim() && reason.trim() && parseDecimal(qty) > 0;
  const chooseItem = (id: string) => {
    const line = order?.lines.find(l => l.item_id === id);
    const item = items.find(i => (i.data.id || i.id) === id);
    setItemId(id);
    if (line) setQty(line.qty_ordered);
    const known = line ? parseDecimal(line.unit_price) : parseDecimal(item?.data.default_sell_price);
    if (known > 0) setPrice(known.toFixed(2));
  };
  const submit = async (event: React.FormEvent) => {
    event.preventDefault();
    if (!valid || saving) return;
    setSaving(true);
    try {
      const saved = await bomcadApi.createCrmRma(tenant, {
        company, customer_id: customer.id, sales_order_id: orderId || undefined, reason: reason.trim(),
        lines: [{ item_id: itemId.trim(), qty_authorized: qty, unit_price: price.trim() ? parseDecimal(price).toFixed(2) : undefined, destination }],
      });
      await queryClient.invalidateQueries({ queryKey: ["crm-rmas", tenant] });
      onSaved(String(saved.id ?? ""));
    } catch (err) {
      onError("Authorize return", err);
      setSaving(false);
    }
  };
  return (
    <DrawerModal open title="Authorize return" subtitle={customer.name} width="md" testId="authorize-return"
      onClose={() => { if (!saving) onClose(); }}
      footer={<>
        <button type="button" className="btn" disabled={saving} onClick={onClose}>Cancel</button>
        <button type="submit" form="authorize-return" className="btn btn-primary" disabled={saving || !valid}>
          {saving ? "Authorizing…" : "Authorize return"}
        </button>
      </>}>
      <form id="authorize-return" onSubmit={e => void submit(e)} style={{ display: "flex", flexDirection: "column", gap: 12 }}>
        <div className="field">
          <label htmlFor="rma-so-select">Order</label>
          <select id="rma-so-select" className="select" value={orderId} onChange={e => {
            setOrderId(e.target.value);
            setItemId("");
          }}>
            <option value="">No order</option>
            {orders.map(o => <option key={o.id} value={o.id}>
              {o.id} · {formatShortDate(o.order_date, true)}{o.customer_po ? ` · PO ${o.customer_po}` : ""}
            </option>)}
          </select>
        </div>
        <div className="field">
          <label htmlFor="rma-item-select">Item</label>
          <select id="rma-item-select" className="select" value={itemId} required onChange={e => chooseItem(e.target.value)}>
            <option value="">Choose the item coming back</option>
            {order && order.lines.length > 0 && <optgroup label={`On order ${order.id}`}>
              {order.lines.map(l => <option key={`line-${l.line_no}`} value={l.item_id}>
                {l.description} · {count(l.qty_ordered)} at {formatMoney(l.unit_price, order.currency)}
              </option>)}
            </optgroup>}
            <optgroup label="Catalog">
              {items.map(i => <option key={i.id} value={i.data.id || i.id}>{i.data.name}</option>)}
            </optgroup>
          </select>
        </div>
        <div className="form-grid">
          <div className="field">
            <label htmlFor="rma-qty">Quantity</label>
            <input id="rma-qty" className="input mono num" type="number" min="0.000001" step="any" required
              value={qty} onChange={e => setQty(e.target.value)} />
          </div>
          <div className="field">
            <label htmlFor="rma-price">Credit per item</label>
            <input id="rma-price" className="input mono num" type="number" min="0" step="0.01"
              value={price} onChange={e => setPrice(e.target.value)} />
          </div>
        </div>
        <div className="field">
          <label htmlFor="rma-destination">When it arrives</label>
          <select id="rma-destination" className="select" value={destination} onChange={e => setDestination(e.target.value as Destination)}>
            {destinations.map(d => <option key={d.value} value={d.value}>{d.label}</option>)}
          </select>
        </div>
        <div className="field">
          <label htmlFor="rma-reason">Reason</label>
          <input id="rma-reason" className="input" required value={reason} onChange={e => setReason(e.target.value)} />
        </div>
      </form>
    </DrawerModal>
  );
}

interface Arrival {
  qty: string;
  destination: Destination;
  cost?: string;
  location: string;
}

function ReceiveReturn({ tenant, company, rma, onClose, onReceived }: {
  tenant: string;
  company: string;
  rma: CustomerRma;
  onClose: () => void;
  onReceived: (goods: ShelvedGoods[]) => void;
}) {
  const queryClient = useQueryClient();
  const stock = useReturnStock(true);
  const expected = rma.lines.filter(l => parseDecimal(l.qty_remaining) > 0);
  const [arrivals, setArrivals] = useState<Arrival[]>(() =>
    expected.map(l => ({ qty: count(l.qty_remaining), destination: l.destination, location: "" })));
  const [date, setDate] = useState(todayIsoDate);
  const [notes, setNotes] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const lines = expected.map((line, i) => {
    const arrival = arrivals[i];
    const shelf = returnShelf(stock, line.item_id, arrival.location);
    const cost = arrival.cost ?? (shelf.knownCost > 0 ? String(shelf.knownCost) : "");
    return { line, arrival, shelf, cost };
  });
  const arriving = lines.filter(l => parseDecimal(l.arrival.qty) > 0);
  const valid = arriving.length > 0 && lines.every(({ line, arrival, shelf, cost }) => {
    const qty = parseDecimal(arrival.qty);
    return qty <= 0 || (qty <= parseDecimal(line.qty_remaining) && !shelf.needShelf && parseDecimal(cost) > 0);
  });
  const change = (index: number, next: Partial<Arrival>) =>
    setArrivals(all => all.map((a, i) => i === index ? { ...a, ...next } : a));
  const submit = async (event: React.FormEvent) => {
    event.preventDefault();
    if (!valid || busy) return;
    setBusy(true);
    setError("");
    try {
      const res = await bomcadApi.receiveCrmRma(tenant, rma.id, {
        company,
        posting_date: date,
        inspection_notes: notes.trim() || undefined,
        lines: arriving.map(({ line, arrival, shelf, cost }) => ({
          item_id: line.item_id,
          qty_received: arrival.qty,
          destination: arrival.destination,
          unit_cost: cost,
          ...(shelf.locations.length > 1 && shelf.shelf && { plant: shelf.shelf.plant, storage_location: shelf.shelf.storage_location }),
        })),
      });
      await Promise.all(["crm-rmas", "ledger-stock", "ledger-movements", "ledger-reconcile", "ops-multi-plant-stock", "sales-customer-360"]
        .map(key => queryClient.invalidateQueries({ queryKey: [key, tenant] })));
      onReceived((res.goods ?? []) as ShelvedGoods[]);
    } catch (err) {
      setError(formatApiError(err).message);
      setBusy(false);
    }
  };
  return (
    <DrawerModal open title={`Receive return ${rma.id}`} subtitle={rma.reason} width="md" testId="receive-return"
      onClose={() => { if (!busy) onClose(); }}
      footer={<>
        <button type="button" className="btn" disabled={busy} onClick={onClose}>Cancel</button>
        <button type="submit" form="receive-return" className="btn btn-primary" disabled={busy || !valid}>
          {busy ? "Receiving…" : "Receive"}
        </button>
      </>}>
      <form id="receive-return" onSubmit={e => void submit(e)} onChange={() => setError("")}
        style={{ display: "flex", flexDirection: "column", gap: 16 }}>
        {lines.map(({ line, arrival, shelf, cost }, i) => (
          <fieldset key={line.line_no} style={{ border: 0, padding: 0, margin: 0, display: "flex", flexDirection: "column", gap: 8 }}>
            <div>
              <strong>{line.description}</strong>
              <div className="cell-muted">{line.item_id} · {count(line.qty_remaining)} expected</div>
            </div>
            <div className="form-grid">
              <div className="field">
                <label htmlFor={`receive-qty-${i}`}>Quantity received</label>
                <input id={`receive-qty-${i}`} className="input mono num" type="number" min="0" step="any"
                  max={count(line.qty_remaining)} value={arrival.qty} onChange={e => change(i, { qty: e.target.value })} />
              </div>
              <div className="field">
                <label htmlFor={`receive-to-${i}`}>Where does it go?</label>
                <select id={`receive-to-${i}`} className="select" value={arrival.destination}
                  onChange={e => change(i, { destination: e.target.value as Destination })}>
                  {destinations.map(d => <option key={d.value} value={d.value}>{d.label}</option>)}
                </select>
                {shelf.shelf && <small>{shelfLabel(shelf.shelf)}</small>}
              </div>
              {shelf.locations.length > 1 && <div className="field">
                <label htmlFor={`receive-location-${i}`}>Stock location</label>
                <select id={`receive-location-${i}`} className="select" value={arrival.location} required
                  onChange={e => change(i, { location: e.target.value, cost: undefined })}>
                  <option value="">Choose location</option>
                  {shelf.locations.map(loc => <option key={loc}>{loc}</option>)}
                </select>
              </div>}
              <div className="field">
                <label htmlFor={`receive-cost-${i}`}>Cost per item</label>
                <input id={`receive-cost-${i}`} className="input mono num" type="number" min="0.000001" step="0.000001"
                  value={cost} onChange={e => change(i, { cost: e.target.value })} />
                <small>{arrival.cost == null && shelf.costSource ? shelf.costSource : "What the item cost you"}</small>
              </div>
            </div>
          </fieldset>
        ))}
        <div className="form-grid">
          <div className="field">
            <label htmlFor="receive-date">Date</label>
            <input id="receive-date" className="input mono" type="date" value={date} required onChange={e => setDate(e.target.value)} />
          </div>
          <div className="field">
            <label htmlFor="receive-notes">Inspection notes</label>
            <input id="receive-notes" className="input" value={notes} onChange={e => setNotes(e.target.value)} />
          </div>
        </div>
        {error && <p role="alert">{error}</p>}
      </form>
    </DrawerModal>
  );
}
