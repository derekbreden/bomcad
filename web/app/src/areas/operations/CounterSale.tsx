import { inBrowserSample } from "../../lib/browserSample";
import { printShopReceipt, sellAtCounter } from "./sampleCounter";
import { useRef, useState } from "react";
import { useQueryClient } from "@tanstack/react-query";
import { bomcadApi, formatApiError } from "../../api/client";
import { DrawerModal } from "../../components/DrawerModal";
import { cashChange, creditAmounts, saleTotals } from "../books/receiptAmounts";
import { formatMoney, formatShortDate, todayIsoDate } from "../../lib/format";
import { emitNavHints } from "../../lib/navHints";
import { useAppState } from "../../state/AppStateContext";
import { downloadInvoicePdf } from "../books/invoicePdf";
import type { CounterSale, Receipt, SaleRequest } from "../../types/counter";
import { CounterCreditPicker, CounterCreditSummary, useCounterCredits, type AvailableCredit } from "./CounterCreditPicker";
import type { StockPositionRow } from "./InventoryRemnantsView";
import "./StockEntry.css";

type Shelf = Pick<StockPositionRow, "plant" | "storageLocation" | "lotId" | "serialNo" | "available">;
export interface CounterItem {
  partId: string;
  name: string;
  unit: string;
  price: string;
  shelves: Shelf[];
}

export function counterShelves(
  positions: StockPositionRow[],
  supply?: { plant_id: string; transferable_qty: string }[],
): Shelf[] {
  return positions.filter(p => p.bucket === "Unrestricted" && Number(p.onHand) > 0).map(p => {
    const free = supply?.find(s => s.plant_id === p.plant)?.transferable_qty;
    return { plant: p.plant, storageLocation: p.storageLocation, lotId: p.lotId, serialNo: p.serialNo,
      available: free !== undefined && Number(free) < Number(p.available) ? free : p.available };
  });
}

function receiptNumber() {
  const random = crypto.getRandomValues(new Uint8Array(6));
  return "RCPT-" + Array.from(random, b => b.toString(16).padStart(2, "0")).join("").toUpperCase();
}

function pendingSale(key: string): SaleRequest | null {
  try { return JSON.parse(sessionStorage.getItem(key) ?? "null"); } catch { return null; }
}

function rememberSale(key: string, request: SaleRequest | null) {
  try {
    if (request) sessionStorage.setItem(key, JSON.stringify(request));
    else sessionStorage.removeItem(key);
  } catch {
    // On a device without tab storage, the open drawer still holds the receipt for retries.
  }
}

function locationName(shelf: Shelf, plants: boolean) {
  return [plants && shelf.plant, shelf.storageLocation, shelf.lotId && "Lot " + shelf.lotId,
    shelf.serialNo && "Serial " + shelf.serialNo].filter(Boolean).join(" · ");
}

interface Props {
  company: string;
  currency: string;
  item: CounterItem;
  onClose: () => void;
  onOrder: (plant?: string) => void;
  onSaved: () => void;
}

export function CounterSaleDrawer({ company, currency, item, onClose, onOrder, onSaved }: Props) {
  const { activeTenant, authUser, navigate, reportApiError } = useAppState();
  const client = useQueryClient();
  const pendingKey = JSON.stringify(["counter-sale", activeTenant, company, authUser?.email, item.partId]);
  const [pending, setPending] = useState(() => inBrowserSample ? null : pendingSale(pendingKey));
  const [sale, setSale] = useState<Receipt>();
  const [busy, setBusy] = useState(false);
  const submitting = useRef(false);
  const [error, setError] = useState("");
  const [quantity, setQuantity] = useState("1");
  const [price, setPrice] = useState(item.price);
  const [rate, setRate] = useState("");
  const [payment, setPayment] = useState<CounterSale["payment"]>("cash");
  const [selectedCredit, setSelectedCredit] = useState<AvailableCredit>();
  const [balancePayment, setBalancePayment] = useState<"cash" | "card" | "">("");
  const [tendered, setTendered] = useState("");
  const [index, setIndex] = useState(item.shelves.length === 1 ? "0" : "");
  const shelf = index ? item.shelves[Number(index)] : undefined;
  const severalPlants = new Set(item.shelves.map(s => s.plant)).size > 1;
  const date = todayIsoDate();
  const money = (value: string) => formatMoney(value, currency);
  const totals = saleTotals(quantity, price, rate, currency);
  const usingCredit = payment === "credit";
  const choices = useCounterCredits(activeTenant, company, currency, date, usingCredit && !sale && !pending);
  const selected = usingCredit && !choices.isError && choices.data?.find(memo =>
    memo.credit_id === selectedCredit?.credit_id && memo.customer_id === selectedCredit.customer_id &&
    memo.customer_name === selectedCredit.customer_name && memo.available === selectedCredit.available,
  );
  const apply = selected && totals ? creditAmounts(totals.paid, selected.available, currency) : undefined;
  const credit = selected && apply ? {
    credit_id: selected.credit_id, customer_id: selected.customer_id, customer_name: selected.customer_name,
    available: selected.available, amount: apply.amount,
  } : undefined;
  const split = apply && !apply.covered;
  const tender = split && balancePayment ? balancePayment : payment;
  const due = apply?.balance ?? totals?.paid;
  const chooseCredit = (memo?: AvailableCredit) => {
    setError("");
    setSelectedCredit(memo);
    setBalancePayment("");
    setTendered("");
  };
  const counts = ["ea", "pair", "set", "pack", "roll"].includes(item.unit.toLowerCase());
  const whole = counts && !Number.isInteger(Number(quantity));
  const short = shelf && Number(quantity) > Number(shelf.available);
  const cash = due && tender === "cash" ? cashChange(due, tendered.trim() || due, currency) : undefined;
  const valid = !!totals && !!shelf && !short && !whole && cash !== null &&
    (!usingCredit || (!!credit && !choices.isFetching && (!split || !!balancePayment)));
  const save = async () => {
    if (submitting.current || sale) return;
    const request = pending ?? (valid ? {
      receipt_id: receiptNumber(), date, currency, company, part_id: item.partId,
      plant: shelf.plant, storage_location: shelf.storageLocation,
      lot_id: shelf.lotId || undefined, serial_no: shelf.serialNo,
      quantity, unit_price: price, tax_rate: rate, amount_paid: totals.paid, payment: tender, credit,
      cash_tendered: cash?.received,
    } : null);
    if (!request) return;
    submitting.current = true;
    setBusy(true);
    setError("");
    try {
      if (!inBrowserSample) rememberSale(pendingKey, request);
      const receipt = inBrowserSample ? sellAtCounter(client, activeTenant, item, request)
        : await bomcadApi.booksOp<Receipt>(activeTenant, "books.counter.sale", { ...request, confirmed: true });
      if (!inBrowserSample) rememberSale(pendingKey, null);
      setPending(null);
      setSale(receipt);
      for (const name of ["books-invoices", "books-undeposited", "statements", "books-overview", "overview"]) {
        void client.invalidateQueries({ queryKey: [name, activeTenant] });
      }
      onSaved();
    } catch (err) {
      if (inBrowserSample) {
        setError((err as Error).message);
        return;
      }
      const failure = formatApiError(err);
      if (failure.status && [400, 401, 403, 404, 409, 422].includes(failure.status)) {
        rememberSale(pendingKey, null);
        setPending(null);
        if (request.credit) void client.invalidateQueries({ queryKey: ["books-invoices", activeTenant] });
        setError(failure.message);
      } else {
        setPending(request);
      }
    } finally {
      submitting.current = false;
      setBusy(false);
    }
  };

  const download = async (receipt: Receipt, gift: boolean) => {
    if (inBrowserSample) {
      setError(printShopReceipt(receipt, gift) ? "" : "Couldn’t open the receipt. Allow pop-ups and try again.");
      return;
    }
    try {
      await downloadInvoicePdf(activeTenant, receipt.invoice_id, receipt.date, gift ? "gift-receipt" : "receipt", company);
    } catch (err) {
      reportApiError("Download receipt", err);
    }
  };
  const viewSale = (receipt: Receipt) => {
    emitNavHints({ "bomcad.books.focusInvoiceId": receipt.invoice_id, "bomcad.books.invoiceDate": receipt.date });
    onClose();
    navigate("books.money-in");
  };
  const line = sale?.lines[0];
  const paidCash = sale?.counter_sale.cash_tendered && cashChange(sale.amount_paid, sale.counter_sale.cash_tendered, currency);
  const pendingCredit = pending?.credit && creditAmounts(pending.amount_paid, pending.credit.amount, pending.currency);
  return (
    <DrawerModal open width="sm" onClose={() => { if (!busy) onClose(); }}
      title={sale ? "Paid receipt" : "Counter sale"}
      subtitle={sale ? sale.invoice_id + " · " + formatShortDate(sale.date, true) : formatShortDate(pending?.date ?? date, true)}>
      {sale && line ? (
        <div className="stock-entry">
          <div><strong>{line.description}</strong>
            <div className="cell-muted">{sale.counter_sale.part_id} · {sale.counter_sale.storage_location}</div>
          </div>
          <div className="stock-entry-row">
            <span>{line.quantity} × {money(line.unit_price)}</span>
            <span className="money">{money(sale.subtotal)}</span>
          </div>
          <div className="stock-entry-row"><span>Sales tax</span><span className="money">{money(sale.tax_amount)}</span></div>
          {(paidCash || sale.counter_sale.credit) && (
            <div className="stock-entry-row"><span>Total paid</span><strong className="money">{money(sale.grand_total)}</strong></div>
          )}
          {sale.counter_sale.credit && <CounterCreditSummary credit={sale.counter_sale.credit} currency={currency} />}
          {paidCash && <>
            {sale.counter_sale.credit && (
              <div className="stock-entry-row"><span>Cash applied</span><span className="money">{money(sale.amount_paid)}</span></div>
            )}
            <div className="stock-entry-row"><span>Cash received</span><span className="money">{money(paidCash.received)}</span></div>
          </>}
          {sale.counter_sale.payment !== "credit" && <div className="stock-entry-summary" role="status">
            <strong>{paidCash ? "Change due" : sale.counter_sale.payment === "cash" ? "Cash received" : "Paid by card"}</strong>
            <strong className="money">{money(paidCash ? paidCash.change : sale.amount_paid)}</strong>
          </div>}
          {error && <p role="alert">{error}</p>}
          <div className="stock-entry-pair">
            <button type="button" className="btn btn-primary" onClick={() => void download(sale, false)}>{inBrowserSample ? "Print receipt" : "Receipt PDF"}</button>
            <button type="button" className="btn" onClick={() => void download(sale, true)}>{inBrowserSample ? "Print gift receipt" : "Gift receipt PDF"}</button>
          </div>
          <div className="stock-entry-row">
            <button type="button" className="btn btn-ghost" onClick={() => viewSale(sale)}>Open in Books</button>
            <button type="button" className="btn" onClick={onClose}>Done</button>
          </div>
        </div>
      ) : pending ? (
        <div className="stock-entry">
          <strong>{item.name} · {pending.quantity} × {money(pending.unit_price)}</strong>
          {pending.credit && <div className="stock-entry-row">
            <span>{pending.credit.customer_name} · {pending.credit.credit_id}</span>
            <strong>{money(pending.credit.amount)} credit</strong>
          </div>}
          {pendingCredit && !pendingCredit.covered && <div className="stock-entry-row">
            <span>{pending.payment === "cash" ? "Cash" : "Card"}</span>
            <strong>{money(pendingCredit.balance)}</strong>
          </div>}
          <p role="alert">No confirmation for {pending.receipt_id}. Retry this receipt to check whether the sale went through.</p>
          <button type="button" className="btn btn-primary" disabled={busy} onClick={() => void save()}>
            Retry {money(pending.amount_paid)} {pending.credit ? "" : pending.payment + " "}sale
          </button>
        </div>
      ) : (
        <form className="stock-entry" onSubmit={e => { e.preventDefault(); void save(); }}>
          <div><strong>{item.name}</strong>
            <div className="cell-muted">{item.partId}{item.shelves.length === 1 && shelf && " · " + locationName(shelf, false)}</div>
          </div>
          {item.shelves.length ? (
            <fieldset disabled={busy}>
              {item.shelves.length > 1 && <label className="field">Sell from
                <select className="select" required value={index} onChange={e => { setIndex(e.target.value); setQuantity("1"); }}>
                  <option value="">Choose a location or lot</option>
                  {item.shelves.map((s, i) => <option value={i} key={i}>
                    {locationName(s, severalPlants)} · {s.available} {item.unit} available
                  </option>)}
                </select>
              </label>}
              <div className="stock-entry-pair">
                <label className="field">Quantity ({item.unit})
                  <input className="input" required inputMode={counts ? "numeric" : "decimal"} value={quantity}
                    readOnly={!!shelf?.serialNo} onChange={e => setQuantity(e.target.value)} />
                </label>
                <label className="field">Unit price ({currency})
                  <input className="input" required inputMode="decimal" value={price} onChange={e => setPrice(e.target.value)} />
                </label>
              </div>
              {whole ? <p role="alert">Enter a whole quantity.</p> : short ? (
                <p role="alert">{shelf.available} {item.unit} available after orders and reserves.</p>
              ) : shelf && <div className="cell-muted">{shelf.available} {item.unit} available for sale</div>}
              <div className="stock-entry-pair">
                <label className="field">Sales tax (%)
                  <input className="input" required inputMode="decimal" value={rate} placeholder="0 for no tax" onChange={e => setRate(e.target.value)} />
                </label>
                <label className="field">Payment received
                  <select className="select" value={payment} onChange={e => {
                    setPayment(e.target.value as CounterSale["payment"]);
                    chooseCredit();
                  }}>
                    <option value="cash">Cash</option>
                    <option value="card">Card at terminal</option>
                    {!inBrowserSample && <option value="credit">Store credit</option>}
                  </select>
                </label>
              </div>
              {!totals && quantity && price && rate && <p role="alert">Check the quantity, price and tax rate.</p>}
              <div className="stock-entry-summary" aria-live="polite">
                <span>Sales tax {totals ? money(totals.tax) : "—"}</span>
                <strong>Total {totals ? money(totals.paid) : "—"}</strong>
              </div>
              {usingCredit && (selected ? (
                <CounterCreditSummary credit={credit ?? selected} currency={currency} onChange={() => chooseCredit()} />
              ) : (
                <CounterCreditPicker currency={currency} choices={choices} changed={!!selectedCredit && !error} onChoose={chooseCredit} />
              ))}
              {split && <div className="stock-entry-pair">
                <div className="field" aria-live="polite">Balance due
                  <strong className="money">{money(apply.balance)}</strong>
                </div>
                <label className="field">Pay balance by
                  <select className="select" value={balancePayment} required onChange={e => {
                    setBalancePayment(e.target.value as typeof balancePayment);
                    setTendered("");
                  }}>
                    <option value="">Choose payment</option>
                    <option value="cash">Cash</option>
                    <option value="card">Card at terminal</option>
                  </select>
                </label>
              </div>}
              {tender === "cash" && <>
                <div className="stock-entry-pair">
                  <label className="field">Cash received
                    <input className="input" inputMode="decimal" value={tendered} onChange={e => setTendered(e.target.value)}
                      placeholder={due ? "Exact · " + money(due) : "Exact cash"} />
                  </label>
                  <div className="field" aria-live="polite">Change due
                    <strong className="money">{cash ? money(cash.change) : "—"}</strong>
                  </div>
                </div>
                {cash === null && due && <p role="alert">Enter at least {money(due)} in cash.</p>}
              </>}
            </fieldset>
          ) : <p role="alert">No stock available for this sale.</p>}
          {error && <p role="alert">{error}</p>}
          <div className="stock-entry-row">
            <button type="button" className="btn btn-ghost" disabled={busy} onClick={() => onOrder(shelf?.plant)}>Create sales order</button>
            {!!item.shelves.length && <button className="btn btn-primary" type="submit" disabled={!valid || busy}>
              {busy ? "Recording…" : tender === "cash" ? "Record cash sale" :
                tender === "card" ? "Record card payment" : "Record credit sale"}
            </button>}
          </div>
        </form>
      )}
    </DrawerModal>
  );
}
