import { useState } from "react";
import { useQueryClient } from "@tanstack/react-query";
import { bomcadApi, formatApiError } from "../../../api/client";
import { DrawerModal } from "../../../components/DrawerModal";
import { inBrowserSample } from "../../../lib/browserSample";
import { returnToShop } from "../../operations/sampleCounter";
import { currencyMinorUnits, formatMoney, formatShortDate, parseDecimal, todayIsoDate } from "../../../lib/format";
import { useAppState } from "../../../state/AppStateContext";
import type { CounterSale } from "../../../types/counter";
import { creditNumber, decimal, moneyString, returnAmounts } from "../receiptAmounts";
import { ContactPickerField, contactIdForName } from "./ContactsBookPanel";
import "./creditForm.css";

interface Receipt {
  id: string;
  issueDate: string;
  total: string;
  taxAmount?: string;
  lines?: { description: string; quantity: string }[];
  counterSale?: CounterSale;
  customer?: string;
  customerId?: string;
}

function priorReturns(receipt: Receipt, index: number) {
  return receipt.counterSale?.returns?.filter(r => (r.line_no ?? 1) === index + 1) ?? [];
}

function available(receipt: Receipt, index: number) {
  const sold = parseDecimal(receipt.lines?.[index]?.quantity);
  const returned = priorReturns(receipt, index).reduce((sum, r) => sum + parseDecimal(r.quantity), 0);
  return Number((sold - returned).toFixed(6));
}

export function remainingOnReceipt(receipt: Receipt) {
  return receipt.lines?.some((_, i) => available(receipt, i) > 0);
}

interface Props {
  receipt: Receipt;
  onClose: () => void;
  onPosted: (date: string, id: string) => void;
}

export function ReturnSale({ receipt, onClose, onPosted }: Props) {
  const { activeTenant, pushToast } = useAppState();
  const client = useQueryClient();
  const [id] = useState(creditNumber);
  const { credit, pickup } = receipt.counterSale ?? {};
  const [customerId, setCustomerId] = useState((pickup ? receipt.customerId : credit?.customer_id) ?? "");
  const [name, setName] = useState((pickup ? receipt.customer : credit?.customer_name) ?? "");
  const [day, setDay] = useState(() => [todayIsoDate(), receipt.issueDate].sort()[1]);
  const [destination, setDestination] = useState("fg");
  const [index, setIndex] = useState(() => Math.max(0, receipt.lines?.findIndex((_, i) => available(receipt, i) > 0) ?? 0));
  const remaining = available(receipt, index);
  const [quantity, setQuantity] = useState(String(Math.min(1, remaining)));
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const line = receipt.lines?.[index];
  const sale = receipt.counterSale;
  if (!sale || !line) return null;
  const { currency } = sale;
  const details = sale.items?.[index];
  const stock = sale.items ? details : sale;
  if (!stock) return null;
  const { unit, storage_location: shelf, serial_no: serial, lot_id: lot } = stock;
  const digits = currencyMinorUnits(currency);
  const tax = details?.tax_amount ?? receipt.taxAmount ?? "0";
  const subtotal = details && decimal(details.subtotal, digits);
  const included = decimal(tax, digits);
  const paid = details ? (subtotal && included !== null ? moneyString(subtotal + included, digits) : "") : receipt.total;
  const totals = returnAmounts(line.quantity, priorReturns(receipt, index).map(r => r.quantity), quantity, paid, tax, currency);
  const valid = totals && parseDecimal(totals.credit) > 0 && name.trim() && day >= receipt.issueDate;
  const submit = async (event: React.FormEvent) => {
    event.preventDefault();
    if (!valid || busy) return;
    setBusy(true);
    try {
      const request = {
        ...(sale.items && { source_receipt_line: index + 1 }),
        company: sale.company, source_receipt_id: receipt.id, credit_id: id, date: day,
        customer_name: name.trim(), customer_id: customerId || contactIdForName("customers", name),
        amount: totals.subtotal, tax_amount: totals.tax,
        rma_restock: { part_id: stock.part_id, quantity, destination },
      };
      if (inBrowserSample) returnToShop(client, activeTenant, request);
      else await bomcadApi.booksOp(activeTenant, "books.invoices.credit", request);
      await Promise.all(["books-invoices", "statements", "overview", "ledger-stock", "ledger-movements",
        "ledger-reconcile", "ops-multi-plant-stock"].map(key => client.invalidateQueries({ queryKey: [key, activeTenant] })));
      pushToast({ tone: "ok", title: name.trim() + " has " + formatMoney(totals.credit, currency) + " in credit",
        detail: destination === "fg" ? quantity + " × " + line.description + " back in " + shelf : "Held for inspection at " + shelf });
      onPosted(day, id);
      onClose();
    } catch (err) {
      setError(formatApiError(err).message);
      setBusy(false);
      void client.invalidateQueries({ queryKey: ["books-invoices", activeTenant] });
    }
  };
  return <DrawerModal open title="Return for store credit" width="md" testId="return-sale"
    onClose={() => { if (!busy) onClose(); }} footer={<>
      <button type="button" className="btn" onClick={onClose} disabled={busy}>Cancel</button>
      <button type="submit" form="return-sale" className="btn btn-primary" disabled={busy || !valid}>
        {busy ? "Saving…" : "Issue credit" + (totals ? " · " + formatMoney(totals.credit, currency) : "")}
      </button>
    </>}>
    <form id="return-sale" className="credit-form" onChange={() => setError("")} onSubmit={submit}>
      {sale.items && <label className="field">Item to return
        <select className="select" disabled={busy} value={index} onChange={event => {
          const next = Number(event.target.value);
          setIndex(next);
          setQuantity(String(Math.min(1, available(receipt, next))));
        }}>
          {receipt.lines?.map((item, i) => <option key={i} value={i} disabled={available(receipt, i) <= 0}>
            {[i + 1, item.description, sale.items?.[i].storage_location, sale.items?.[i].lot_id,
              sale.items?.[i].serial_no, available(receipt, i) <= 0 && "Returned"].filter(Boolean).join(" · ")}
          </option>)}
        </select>
      </label>}
      <div>{!sale.items && <strong>{line.description}</strong>}
        <div className="cell-muted">{receipt.id} · {formatShortDate(receipt.issueDate, true)}</div>
        {[stock.part_id, lot && "Lot " + lot, serial && "Serial " + serial].filter(Boolean).join(" · ")}
      </div>
      <div className="form-grid">
        <div className="field">
          <label htmlFor="back-qty">Return quantity · {remaining}{unit === "ea" ? "" : " " + unit} available</label>
          <input id="back-qty" className="input" type="number" inputMode="decimal" value={quantity} required
            min={unit === "ea" ? 1 : 0.000001} max={remaining} step={unit === "ea" ? 1 : 0.000001}
            onChange={e => setQuantity(e.target.value)} />
        </div>
        <div className="field">
          <label htmlFor="back-date">Date</label>
          <input id="back-date" className="input" type="date" value={day} min={receipt.issueDate} required onChange={e => setDay(e.target.value)} />
        </div>
      </div>
      <div className="field">
        <label htmlFor="back-to">Where does it go?</label>
        <select id="back-to" className="select" value={destination} onChange={e => setDestination(e.target.value)}>
          <option value="fg">Back in stock · {shelf}</option>
          <option value="quarantine">Hold for inspection · {shelf}</option>
        </select>
      </div>
      {credit || pickup ? <dl>
        <dt>Credit to</dt><dd>{name}</dd>
        {pickup && <><dt>Sales order</dt><dd>{pickup.order_id}</dd></>}
        {credit && <><dt>Original credit</dt><dd>{credit.credit_id}</dd></>}
      </dl> : <>
        {!inBrowserSample && <ContactPickerField kind="customers" label="Saved customer" selectedId={customerId} selectedName={name}
          onSelect={c => { setCustomerId(c.id); setName(c.name); }} />}
        <div className="field">
          <label htmlFor="back-name">Name for the credit</label>
          <input id="back-name" className="input" value={name} required
            onChange={e => { setName(e.target.value); setCustomerId(""); }} />
        </div>
      </>}
      {totals ? <dl aria-live="polite">
        <dt>Item</dt><dd className="money">{formatMoney(totals.subtotal, currency)}</dd>
        <dt>Sales tax</dt><dd className="money">{formatMoney(totals.tax, currency)}</dd>
        <dt>Store credit</dt><dd className="money">{formatMoney(totals.credit, currency)}</dd>
      </dl> : <p role="alert">{remaining > 0 ? "Check the quantity on this receipt." : "Everything on this receipt has been returned."}</p>}
      {error && <p role="alert">{error}</p>}
    </form>
  </DrawerModal>;
}
