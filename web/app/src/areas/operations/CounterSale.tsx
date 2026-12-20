import { TillTax, useTillTax } from "./TillTax";
import { HoldForPickup } from "./HoldForPickup";
import { inBrowserSample } from "../../lib/browserSample";
import { pickupAtCounter, printShopReceipt, sellAtCounter, sellBasket } from "./sampleCounter";
import { counterKey, pendingSale, rememberSale, refreshShipment, samePickup, type PickupCheckout } from "./counterCheckout";
import { useRef, useState, type ReactNode } from "react";
import { useQueryClient } from "@tanstack/react-query";
import { bomcadApi, formatApiError } from "../../api/client";
import { DrawerModal } from "../../components/DrawerModal";
import { cashChange, creditAmounts, basketTotals, splitTenderAmounts } from "../books/receiptAmounts";
import { creditReference } from "../books/storeCredit";
import { quantitySummary, receiptItems } from "../books/receiptItems";
import { formatMoney, formatShortDate, todayIsoDate } from "../../lib/format";
import { emitNavHints } from "../../lib/navHints";
import { useAppState } from "../../state/AppStateContext";
import { downloadInvoicePdf } from "../books/invoicePdf";
import { AddCounterItem, CounterBasket, basketRow, saleLines } from "./CounterBasket";
import type { CounterSale, PickupRequest, Receipt } from "../../types/counter";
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

type Props = {
  onClose: () => void;
} & ({
  company: string;
  currency: string;
  item: CounterItem;
  hold?: boolean;
  replacementCredit?: AvailableCredit;
  find?: (search: string, plant: string, exclude: Set<string>) => CounterItem[];
  onOrder: (plant?: string, otherItem?: string) => void;
  onSaved: () => void;
} | {
  pickup: PickupCheckout;
  handoff?: ReactNode;
  current?: PickupCheckout;
  onReview: (current: PickupCheckout) => void;
});

export function CounterSaleDrawer(props: Props) {
  const { onClose } = props;
  const pickup = "pickup" in props ? props.pickup : undefined;
  const { company, currency, item: first } = "pickup" in props ? props.pickup : props;
  const [rows, setRows] = useState(() => [basketRow(first, pickup?.quantity)]);
  const [addingAt, setAddingAt] = useState("");
  const find = "find" in props ? props.find : undefined;
  const [{ item, quantity, unit_price: price }] = rows;
  const multiple = rows.length > 1;
  const stock = saleLines(rows);
  const { activeTenant, authUser, capabilities, navigate, reportApiError } = useAppState();
  const client = useQueryClient();
  const pendingKey = pickup?.key ?? counterKey(activeTenant, company, authUser?.email);
  const [retry, setRetry] = useState(() => inBrowserSample ? undefined : pendingSale(pendingKey));
  const pending = retry?.request;
  const [sale, setSale] = useState<Receipt & { creditIssued?: string }>();
  const [busy, setBusy] = useState(false);
  const submitting = useRef(false);
  const [error, setError] = useState("");
  const selectedShelf = rows[0].location && item.shelves[Number(rows[0].location)];
  const singlePlant = item.shelves.every(shelf => shelf.plant === item.shelves[0].plant);
  const plant = selectedShelf ? selectedShelf.plant : singlePlant ? item.shelves[0]?.plant : undefined;
  const tax = useTillTax(activeTenant, company, plant, pickup);
  const [holding, setHolding] = useState("hold" in props && !!props.hold);
  const rate = pickup?.taxExempt ? "0" : tax.rate;
  const replacement = "replacementCredit" in props ? props.replacementCredit : undefined;
  const [payment, setPayment] = useState<CounterSale["payment"]>(replacement ? "credit" : "cash");
  const [selectedCredit, setSelectedCredit] = useState<AvailableCredit | undefined>(replacement);
  const [balancePayment, setBalancePayment] = useState<"cash" | "card" | "split" | "">("");
  const [splitCash, setSplitCash] = useState("");
  const [tendered, setTendered] = useState("");
  const date = todayIsoDate();
  const money = (value: string) => formatMoney(value, currency);
  const totals = basketTotals(rows, rate, currency);
  const usingCredit = payment === "credit";
  const choices = useCounterCredits(activeTenant, company, currency, date, usingCredit && !sale && !pending, pickup?.customerId);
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
    setSplitCash("");
    setTendered("");
  };
  const splitTender = due && tender === "split" ? splitTenderAmounts(due, splitCash, currency) : undefined;
  const cashDue = tender === "split" ? splitTender?.cashAmount : due;
  const cash = cashDue && (tender === "cash" || tender === "split")
    ? cashChange(cashDue, tendered.trim() || cashDue, currency)
    : undefined;
  const current = "pickup" in props ? props.current : undefined;
  const handoff = "pickup" in props && (props.handoff ?? <strong>{props.pickup.customerName}</strong>);
  const taxChanged = pickup && current && pickup.key === current.key && current.taxExempt !== pickup.taxExempt;
  const stale = taxChanged || (pickup && !samePickup(pickup, current));
  const valid = !stale && !!totals && !!stock && cash !== null &&
    (tender !== "split" || !!splitTender) &&
    (!usingCredit || (!!credit && !choices.isFetching && (!split || !!balancePayment)));
  const save = async () => {
    if (submitting.current || sale || taxChanged) return;
    const request = pending ?? (valid ? {
      receipt_id: receiptNumber(), date, currency, company, plant: stock.plant,
      ...(multiple ? { lines: stock.lines } : stock.lines[0]),
      tax_rate: rate, amount_paid: totals.paid, payment: tender, credit,
      cash_tendered: cash?.received,
      ...(tender === "split" && splitTender
        ? { cash_amount: splitTender.cashAmount, card_amount: splitTender.cardAmount }
        : {}),
    } : null);
    if (!request) return;
    const submitted = retry ?? { request, pickup, creditIssued: selected ? selected.date : undefined };
    submitting.current = true;
    setBusy(true);
    setError("");
    try {
      if (!inBrowserSample) rememberSale(pendingKey, submitted);
      let receipt: Receipt;
      if ("lines" in request) {
        receipt = inBrowserSample
          ? sellBasket(client, activeTenant, rows.map(row => row.item), request)
          : await bomcadApi.booksOp<Receipt>(activeTenant, "books.counter.sale", { ...request, confirmed: true });
      } else if (pickup) {
        const body: PickupRequest = {
          ...request, order_version: pickup.orderVersion, line_no: pickup.lineNo,
          customer_id: pickup.customerId, confirmed: true,
        };
        receipt = inBrowserSample
          ? await pickupAtCounter(client, activeTenant, pickup.orderId, body)
          : await bomcadApi.pickupSalesOrder(activeTenant, pickup.orderId, body);
      } else {
        receipt = inBrowserSample ? sellAtCounter(client, activeTenant, item, request)
          : await bomcadApi.booksOp<Receipt>(activeTenant, "books.counter.sale", { ...request, confirmed: true });
      }
      if (!inBrowserSample) rememberSale(pendingKey);
      setRetry(undefined);
      setSale({ ...receipt, creditIssued: submitted.creditIssued });
      for (const name of ["books-invoices", "books-undeposited", "statements", "books-overview", "overview"]) {
        void client.invalidateQueries({ queryKey: [name, activeTenant] });
      }
      if ("onSaved" in props) props.onSaved();
      else if (!inBrowserSample) void refreshShipment(client, activeTenant);
    } catch (err) {
      if (inBrowserSample) {
        setError((err as Error).message);
        return;
      }
      const failure = formatApiError(err);
      if (failure.status && [400, 401, 403, 404, 409, 422].includes(failure.status)) {
        rememberSale(pendingKey);
        setRetry(undefined);
        if (pickup) void refreshShipment(client, activeTenant);
        if (request.credit) void client.invalidateQueries({ queryKey: ["books-invoices", activeTenant] });
        setError(failure.message);
      } else {
        setRetry(submitted);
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
  const finish = () => {
    onClose();
    if (sale && pickup) {
      emitNavHints({ "bomcad.inventory.tab": "shelf" });
      navigate("ops.inventory");
    }
  };
  const viewSale = (receipt: Receipt) => {
    emitNavHints({ "bomcad.books.focusInvoiceId": receipt.invoice_id, "bomcad.books.invoiceDate": receipt.date });
    onClose();
    navigate("books.money-in");
  };
  const soldItems = receiptItems(sale?.counter_sale, sale?.lines);
  const saleCashPortion = sale?.counter_sale.payment === "split"
    ? (sale.counter_sale.cash_amount ?? sale.amount_paid)
    : sale?.amount_paid;
  const paidCash = sale?.counter_sale.cash_tendered && saleCashPortion &&
    cashChange(saleCashPortion, sale.counter_sale.cash_tendered, currency);
  const pendingCredit = pending?.credit && creditAmounts(pending.amount_paid, pending.credit.amount, pending.currency);
  const items = <CounterBasket rows={rows} currency={currency} pickup={!!pickup} holding={holding}
    canEditPrice={inBrowserSample || capabilities.can_override_price}
    onChange={next => { setRows(next); setError(""); }}
    onAdd={find ? setAddingAt : undefined} />;
  const cancelAdd = () => setAddingAt("");
  const recordLabel = () => {
    if (busy) return "Recording…";
    if (pickup) return "Complete pickup";
    if (split) {
      if (!balancePayment) return "Record payment";
      if (balancePayment === "split") return "Record split cash + card";
      return "Record " + money(apply.balance) + (balancePayment === "cash" ? " cash" : " by card");
    }
    if (usingCredit) return "Apply store credit";
    if (tender === "split") return "Record split payment";
    return tender === "cash" ? "Record cash sale" : "Record card payment";
  };
  return (
    <DrawerModal open width="sm" onClose={addingAt ? cancelAdd : () => { if (!busy) finish(); }}
      title={sale ? "Paid receipt" : pickup ? "Order pickup" : holding && !pending ? "Hold for pickup" : "Counter sale"}
      subtitle={[pickup?.orderId, sale?.invoice_id,
        (pickup && !sale ? "Payment date " : "") + formatShortDate(sale?.date ?? pending?.date ?? date, true),
        soldItems.length > 1 && quantitySummary(soldItems)].filter(Boolean).join(" · ")}>
      {sale && soldItems.length ? (
        <div className="stock-entry">
          {pickup && <strong>{sale.customer_name}</strong>}
          {soldItems.map((sold, i) => (
            <div key={i}>
              <strong>{sold.name}</strong>
              <div className="cell-muted">{sold.code} · {sold.shelf}</div>
              <div className="stock-entry-row">
                <span>{sold.quantityLabel} × {money(sold.unit_price)}</span>
                <span className="money">{money(sale.counter_sale.items?.[i]?.subtotal ?? sale.subtotal)}</span>
              </div>
            </div>
          ))}
          <div className="stock-entry-row"><span>Sales tax</span><span className="money">{money(sale.tax_amount)}</span></div>
          {(paidCash || sale.counter_sale.credit) && (
            <div className="stock-entry-row"><span>Total paid</span><strong className="money">{money(sale.grand_total)}</strong></div>
          )}
          {sale.counter_sale.credit && <CounterCreditSummary credit={sale.counter_sale.credit} currency={currency}
            issued={sale.creditIssued} />}
          {sale.counter_sale.payment === "split" && sale.counter_sale.cash_amount && sale.counter_sale.card_amount && <>
            <div className="stock-entry-row"><span>Cash portion</span><span className="money">{money(sale.counter_sale.cash_amount)}</span></div>
            <div className="stock-entry-row"><span>Card portion</span><span className="money">{money(sale.counter_sale.card_amount)}</span></div>
          </>}
          {paidCash && <>
            {sale.counter_sale.credit && sale.counter_sale.payment !== "split" && (
              <div className="stock-entry-row"><span>Cash applied</span><span className="money">{money(sale.amount_paid)}</span></div>
            )}
            <div className="stock-entry-row"><span>Cash received</span><span className="money">{money(paidCash.received)}</span></div>
          </>}
          {sale.counter_sale.payment !== "credit" && <div className="stock-entry-summary" role="status">
            <strong>{paidCash ? "Change due" : sale.counter_sale.payment === "cash" ? "Cash received" : sale.counter_sale.payment === "split" ? "Split paid" : "Paid by card"}</strong>
            <strong className="money">{money(paidCash ? paidCash.change : sale.amount_paid)}</strong>
          </div>}
          {error && <p role="alert">{error}</p>}
          <div className="stock-entry-pair">
            <button type="button" className="btn btn-primary" onClick={() => void download(sale, false)}>{inBrowserSample ? "Print receipt" : "Receipt PDF"}</button>
            <button type="button" className="btn" onClick={() => void download(sale, true)}>{inBrowserSample ? "Print gift receipt" : "Gift receipt PDF"}</button>
          </div>
          <div className="stock-entry-row">
            <button type="button" className="btn btn-ghost" onClick={() => viewSale(sale)}>Open in Books</button>
            <button type="button" className="btn" onClick={finish}>Done</button>
          </div>
        </div>
      ) : pending && !taxChanged ? (
        <div className="stock-entry">
          {handoff}
          {("lines" in pending ? pending.lines : [pending]).map((part, i) =>
            <strong key={i}>{part.part_id} · {part.quantity} × {money(part.unit_price)}</strong>
          )}
          {pending.credit && <div className="stock-entry-row">
            <span>{pending.credit.customer_name} · {creditReference(pending.credit.credit_id, retry?.creditIssued)}</span>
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
      ) : stale ? (
        <div className="stock-entry">
          <strong>{pickup?.customerName} · {item.name}</strong>
          <p role="alert">{taxChanged ? "The customer’s tax status changed."
            : error || "The order or held stock changed. Check the order before taking payment."}</p>
          <button type="button" className="btn btn-primary" disabled={busy} onClick={() => {
            if (taxChanged && current && "pickup" in props) {
              if (pending) rememberSale(pendingKey);
              props.onReview(current);
            } else onClose();
          }}>{taxChanged ? "Review pickup" : "Back to order"}</button>
        </div>
      ) : addingAt && find ? (
        <AddCounterItem rows={rows} currency={currency} plant={addingAt} find={find} onCancel={cancelAdd}
          onPick={option => { setRows([...rows, basketRow(option)]); setError(""); cancelAdd(); }} />
      ) : holding && "onOrder" in props ? (
        <HoldForPickup company={company} currency={currency} item={item} plant={stock?.plant}
          quantity={quantity} price={price} taxField={tax} busy={busy} setBusy={setBusy}
          onBack={() => props.hold ? onClose() : setHolding(false)}
          onSaved={() => { props.onSaved(); onClose(); }}>
          {items}
        </HoldForPickup>
      ) : (
        <form className="stock-entry" onSubmit={e => { e.preventDefault(); void save(); }}>
          {handoff}
          {item.shelves.length ? (
            <fieldset disabled={busy}>
              {items}
              <div className="stock-entry-pair">
                {pickup?.taxExempt ? <div className="field">Sales tax
                  <strong>Tax exempt · 0%</strong>
                </div> : <TillTax field={tax} />}
                <label className="field">Payment method
                  <select className="select" value={payment} onChange={e => {
                    setPayment(e.target.value as CounterSale["payment"]);
                    chooseCredit();
                  }}>
                    <option value="cash">Cash</option>
                    <option value="card">Card at terminal</option>
                    <option value="split">Split (Cash + Card)</option>
                    <option value="credit">Store credit</option>
                  </select>
                </label>
              </div>
              {!totals && quantity && price && rate && <p role="alert">Check the quantity, price and tax rate.</p>}
              <div className="stock-entry-summary" aria-live="polite">
                <span>Sales tax {totals ? money(totals.tax) : "—"}</span>
                <strong>Total {totals ? money(totals.paid) : "—"}</strong>
              </div>
              {usingCredit && (selected ? (
                <CounterCreditSummary credit={selected} currency={currency} preview={apply} onChange={() => chooseCredit()} />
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
                    setSplitCash("");
                    setTendered("");
                  }}>
                    <option value="">Choose payment</option>
                    <option value="cash">Cash</option>
                    <option value="card">Card at terminal</option>
                    <option value="split">Split (Cash + Card)</option>
                  </select>
                </label>
              </div>}
              {tender === "split" && <>
                <div className="stock-entry-pair">
                  <label className="field">Cash portion
                    <input className="input" inputMode="decimal" required value={splitCash}
                      onChange={e => { setSplitCash(e.target.value); setTendered(""); }}
                      placeholder={due ? "Amount in cash" : "Cash portion"} />
                  </label>
                  <div className="field" aria-live="polite">Card portion
                    <strong className="money">{splitTender ? money(splitTender.cardAmount) : "—"}</strong>
                  </div>
                </div>
                {splitCash.trim() && !splitTender && due && (
                  <p role="alert">Enter a cash portion between $0.01 and {money(due)}.</p>
                )}
              </>}
              {(tender === "cash" || (tender === "split" && !!splitTender)) && <>
                <div className="stock-entry-pair">
                  <label className="field">Cash received
                    <input className="input" inputMode="decimal" value={tendered} onChange={e => setTendered(e.target.value)}
                      placeholder={cashDue ? "Exact · " + money(cashDue) : "Exact cash"} />
                  </label>
                  <div className="field" aria-live="polite">Change due
                    <strong className="money">{cash ? money(cash.change) : "—"}</strong>
                  </div>
                </div>
                {cash === null && cashDue && <p role="alert">Enter at least {money(cashDue)} in cash.</p>}
              </>}
            </fieldset>
          ) : <><strong>{item.name}</strong><p role="alert">No stock available for this sale.</p></>}
          {error && <p role="alert">{error}</p>}
          {"onOrder" in props && !multiple && !replacement && item.shelves.some(row => Number(row.available) > 0) && (
            <button type="button" className="btn" disabled={busy} onClick={() => setHolding(true)}>Hold for pickup</button>
          )}
          <div className="stock-entry-row">
            {multiple ? <span aria-live="polite">{quantitySummary(rows.map(row => ({ unit: row.item.unit, quantity: row.quantity })))}</span>
              : replacement ? <button type="button" className="btn btn-ghost" disabled={busy} onClick={onClose}>Cancel</button>
              : "onOrder" in props ? <button type="button" className="btn btn-ghost" disabled={busy} onClick={() => item === first ? props.onOrder(stock?.plant) : props.onOrder(stock?.plant, item.partId)}>Create sales order</button>
              : <button type="button" className="btn btn-ghost" disabled={busy} onClick={onClose}>Back to order</button>}
            {!!item.shelves.length && <button className="btn btn-primary" type="submit" disabled={!valid || busy}>
              {recordLabel()}
            </button>}
          </div>
        </form>
      )}
    </DrawerModal>
  );
}
