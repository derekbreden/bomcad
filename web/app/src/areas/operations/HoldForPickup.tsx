import { useRef, useState, type ReactNode } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { bomcadApi, formatApiError } from "../../api/client";
import { inBrowserSample } from "../../lib/browserSample";
import { formatMoney, formatShortDate, todayIsoDate } from "../../lib/format";
import { useAppState } from "../../state/AppStateContext";
import type { CustomerRecord, SalesOrderRecord } from "../../types/domain";
import { saleTotals } from "../books/receiptAmounts";
import type { CounterItem } from "./CounterSale";
import { refreshShipment } from "./counterCheckout";
import { NewCustomer, salesCustomersKey } from "./SalesQuoteRecords";
import { TillTax, type useTillTax } from "./TillTax";
import { saveSampleOrder } from "./SalesSampleOrders";

interface Props {
  company: string;
  currency: string;
  item: CounterItem;
  plant?: string;
  quantity: string;
  price: string;
  taxField: ReturnType<typeof useTillTax>;
  onBack: () => void;
  onSaved: () => void;
  busy: boolean;
  setBusy: (value: boolean) => void;
  children: ReactNode;
}

export function HoldForPickup({ company, currency, item, plant, quantity, price, taxField,
  onBack, onSaved, busy, setBusy, children }: Props) {
  const { activeTenant: tenant, pushToast } = useAppState();
  const client = useQueryClient();
  const live = !inBrowserSample;
  const [id] = useState(() => "SO-" + crypto.randomUUID().slice(0, 8).toUpperCase());
  const [pickupDay, setDay] = useState(todayIsoDate);
  const [note, setNote] = useState("");
  const [search, setSearch] = useState("");
  const [customer, setCustomer] = useState<CustomerRecord>();
  const [adding, setAdding] = useState(false);
  const [error, setError] = useState("");
  const posting = useRef(false);
  const text = search.trim();
  const key = salesCustomersKey(tenant, company, live);
  const customers = useQuery({
    queryKey: live ? [...key, "pickup", text] : key,
    queryFn: () => bomcadApi.listMaster<CustomerRecord>(tenant, "customers", {company, search: text, limit: 10}),
    enabled: live && !customer && !!text,
    retry: false,
  });
  const accounts = (customers.data?.items ?? []).filter(c => !c.archived && c.data.company === company).map(c => c.data);
  const matches = accounts.filter(c => live || [c.name, c.code, c.phone, c.email].some(value =>
    value?.toLowerCase().includes(text.toLowerCase()))).slice(0, 8);
  const today = todayIsoDate();
  const tax = customer?.tax_exempt ? "0" : taxField.rate.trim();
  const needsCustomer = !customer && text && !matches.length && (!live || customers.isSuccess) && !customers.isFetching;
  const total = saleTotals(quantity, price, tax || "0", currency);
  const ready = customer && plant && total && pickupDay >= today;
  const save = async () => {
    if (!ready || !plant || !customer || posting.current) return;
    posting.current = true;
    setBusy(true);
    setError("");
    try {
      const order: SalesOrderRecord = {
        id, company, plant_id: plant, customer_id: customer.id, status: "confirmed", currency,
        order_date: today, requested_date: pickupDay, payment_terms_days: 0,
        lines: [{ line_no: 1, item_id: item.partId, description: item.name, qty_ordered: quantity, qty_shipped: "0",
          unit: item.unit, unit_price: price, requested_date: pickupDay,
          configuration_json: { pickup_hold: { tax_rate: tax || undefined, staff_note: note.trim() || undefined } } }],
      };
      if (live) {
        await bomcadApi.holdSalesOrder(tenant, order);
        await refreshShipment(client, tenant);
      } else {
        saveSampleOrder(client, tenant, order);
      }
      pushToast({ tone: "ok", title: quantity + " × " + item.name + " held for " + customer.name,
        detail: "Pickup " + formatShortDate(pickupDay, true) + " · " + id });
      onSaved();
    } catch (e) {
      setError(formatApiError(e).message);
    } finally {
      posting.current = false;
      setBusy(false);
    }
  };
  return <>
    <form className="stock-entry" onSubmit={e => { e.preventDefault(); void save(); }}>
      <fieldset disabled={busy}>
        {children}
        {customer ? <div className="stock-entry-row">
          <div><strong>{customer.name}</strong><div>{customer.phone || customer.email}</div></div>
          <button type="button" className="btn-link" onClick={() => setCustomer(undefined)}>Change customer</button>
        </div> : <>
          <label className="field">Hold for
            <input className="input" autoFocus autoComplete="off" placeholder="Customer name" value={search}
              onChange={e => setSearch(e.target.value)} />
          </label>
          {text && matches.map(c => <button key={c.id} type="button" className="btn" onClick={() => setCustomer(c)}>
            {c.name} · {c.phone || c.email || c.code}
          </button>)}
          {customers.isError && <div role="alert">Couldn’t look up customers. <button type="button" className="btn-link"
            onClick={() => void customers.refetch()}>Try again</button></div>}
          {!needsCustomer && <button type="button" className="btn-link" onClick={() => setAdding(true)}>New customer</button>}
        </>}
        <div className="stock-entry-pair">
          <label className="field">Pickup date
            <input className="input" required type="date" min={today} value={pickupDay} onChange={e => setDay(e.target.value)} />
          </label>
          {customer?.tax_exempt ? <div className="field">Sales tax<strong>Tax exempt · 0%</strong></div> :
            <TillTax field={taxField} hold />}
        </div>
        <label className="field">Staff note (optional)
          <textarea className="input" rows={2} maxLength={240} value={note} onChange={e => setNote(e.target.value)} />
        </label>
        <div className="stock-entry-summary">
          <span>{tax ? "Due at pickup" : "Before tax"}</span>
          <strong className="money">{total ? formatMoney(total.paid, currency) : "—"}</strong>
        </div>
        {!total && price && quantity && <p role="alert">Check the quantity, price and tax rate.</p>}
        {error && <p role="alert">{error}</p>}
        <div className="stock-entry-row">
          <button className="btn btn-ghost" type="button" onClick={onBack}>Back</button>
          {needsCustomer ? <button className="btn btn-primary" type="button" onClick={() => setAdding(true)}>
            New customer
          </button> : <button className="btn btn-primary" type="submit" disabled={!ready || busy}>
            {busy ? "Saving…" : "Set aside"}
          </button>}
        </div>
      </fieldset>
    </form>
    {adding && <NewCustomer pickup live={live} company={company} tenant={tenant} customers={accounts}
      sender={{ name: text }} onClose={() => setAdding(false)}
      onCreated={c => { setCustomer(c); setAdding(false); }} />}
  </>;
}
