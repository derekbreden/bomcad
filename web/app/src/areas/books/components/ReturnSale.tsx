import { countedUnit } from "../../../lib/stockUnits";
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
import { itemQuantity, receiptItems } from "../receiptItems";
import { ContactPickerField, contactIdForName } from "./ContactsBookPanel";
import "../../operations/StockEntry.css";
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
  const sold = decimal(receipt.lines?.[index]?.quantity ?? "", 6) ?? 0n;
  return priorReturns(receipt, index).reduce((left, r) => left - (decimal(r.quantity, 6) ?? 0n), sold);
}

function initialQuantity(left: bigint) {
  return left >= 1000000n ? "1" : itemQuantity(moneyString(left, 6));
}

export function remainingOnReceipt(receipt: Receipt) {
  return receipt.lines?.some((_, i) => available(receipt, i) > 0n);
}

interface Props {
  receipt: Receipt;
  onClose: () => void;
  onPosted: (date: string, id: string, stock: string) => void;
}

export function ReturnSale({ receipt, onClose, onPosted }: Props) {
  const { activeTenant } = useAppState();
  const client = useQueryClient();
  const [id] = useState(creditNumber);
  const { credit, pickup } = receipt.counterSale ?? {};
  const [customerId, setCustomerId] = useState((pickup ? receipt.customerId : credit?.customer_id) ?? "");
  const [name, setName] = useState((pickup ? receipt.customer : credit?.customer_name) ?? "");
  const [day, setDay] = useState(() => [todayIsoDate(), receipt.issueDate].sort()[1]);
  const [destination, setDestination] = useState("fg");
  const balances = receipt.lines?.map((_, i) => available(receipt, i)) ?? [];
  const choices = balances.filter(left => left > 0n).length;
  const [index, setIndex] = useState(() => choices === 1 ? balances.findIndex(left => left > 0n) : -1);
  const remaining = balances[index] ?? 0n;
  const [quantity, setQuantity] = useState(() => initialQuantity(remaining));
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const sale = receipt.counterSale;
  const items = receiptItems(sale, receipt.lines);
  if (!sale) return null;
  if (index < 0) return <DrawerModal open title="Item to return" width="md" testId="return-sale"
    subtitle={receipt.id + " · " + formatShortDate(receipt.issueDate, true)} onClose={onClose}
    footer={<button type="button" className="btn" onClick={onClose}>Cancel</button>}>
    <div className="stock-credit-results">
      {items.map((item, i) => <button type="button" className="stock-credit-option" key={i}
        disabled={balances[i] <= 0n} onClick={() => {
          setError("");
          setIndex(i);
          setQuantity(initialQuantity(balances[i]));
        }}>
        <strong>{item.name}</strong>
        <span>{balances[i] <= 0n ? "Returned" : itemQuantity(moneyString(balances[i], 6), item.unit) + " available"}</span>
        <span className="cell-muted">{item.code} · {item.quantityLabel} sold</span>
      </button>)}
    </div>
  </DrawerModal>;
  const line = items[index];
  if (!line) return null;
  const { currency } = sale;
  const details = sale.items?.[index];
  const stock = sale.items ? details : sale;
  if (!stock) return null;
  const { unit, shelf } = line;
  const whole = !!stock.serial_no || countedUnit(unit);
  const step = whole ? 1 : 0.000001;
  const digits = currencyMinorUnits(currency);
  const tax = details?.tax_amount ?? receipt.taxAmount ?? "0";
  const subtotal = details && decimal(details.subtotal, digits);
  const included = decimal(tax, digits);
  const paid = details ? (subtotal && included !== null ? moneyString(subtotal + included, digits) : "") : receipt.total;
  const totals = whole && decimal(quantity, 0) === null ? undefined :
    returnAmounts(line.quantity, priorReturns(receipt, index).map(r => r.quantity), quantity, paid, tax, currency);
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
      const result = destination === "fg" ? "Restocked at " : "Held for inspection at ";
      onPosted(day, id, itemQuantity(quantity, unit) + " × " + line.name + " · " + result + shelf);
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
      <div>
        <div className="stock-entry-row">
          <strong>{line.name}</strong>
          {choices > 1 && <button type="button" className="btn-link" disabled={busy} onClick={() => setIndex(-1)}>Change item</button>}
        </div>
        <div>{line.code} · {shelf}</div>
        <div className="cell-muted">{line.quantityLabel} sold · {receipt.id} · {formatShortDate(receipt.issueDate, true)}</div>
      </div>
      <div className="form-grid">
        <div className="field">
          <label htmlFor="back-qty">Return quantity · {itemQuantity(moneyString(remaining, 6), unit)} available</label>
          <input id="back-qty" className="input" type="number" inputMode={whole ? "numeric" : "decimal"} value={quantity} required
            min={step} max={moneyString(remaining, 6)} step={step}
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
      </dl> : <p role="alert">{remaining > 0n ? "Check the quantity on this receipt." : "Everything on this receipt has been returned."}</p>}
      {error && <p role="alert">{error}</p>}
    </form>
  </DrawerModal>;
}
