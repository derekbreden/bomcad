import { useState } from "react";
import { useQueryClient, type QueryClient } from "@tanstack/react-query";
import { bomcadApi, formatApiError } from "../../api/client";
import { DrawerModal } from "../../components/DrawerModal";
import type { CustomerRecord, ItemKind, PostalAddress } from "../../types/domain";
import type { SalesCustomer, SalesItem } from "./SalesQuoteModel";
import { normalizeOrderUnit, VALID_UNITS } from "./SalesQuoteModel";
import { partNumber } from "./InventoryCount";

export function salesCustomersKey(tenant: string, company: string, live: boolean) {
  return live ? ["master-customers-cpq", tenant, company] : ["master-customers-cpq", tenant];
}

type Address = Pick<PostalAddress, "street" | "city" | "state" | "postal_code" | "country_iso2">;
const blankAddress: Address = {street: "", city: "", state: "", postal_code: "", country_iso2: "US"};
const addressFields = [["street", "Street"], ["city", "City"], ["state", "State or province"],
  ["postal_code", "Postal code"], ["country_iso2", "Country code"]] as const;

function AddressFields({ value, onChange }: { value: Address; onChange: (address: Address) => void }) {
  return <>{addressFields.map(([field, title]) => <label key={field} className="sq-field">{title}
    <input className="input" value={value[field]} maxLength={field === "country_iso2" ? 2 : undefined}
      onChange={e => onChange({...value, [field]: e.target.value})}/>
  </label>)}</>;
}

/** A customer's first shipment asks where it goes, once, and keeps the address on the customer. */
export function DeliveryAddress({ tenant, customer, onClose, onSaved }: {
  tenant: string;
  customer: { id: string; version: number; data: CustomerRecord };
  onClose: () => void;
  onSaved: () => void;
}) {
  const client = useQueryClient();
  const saved = customer.data.shipping_address ?? customer.data.billing_address;
  const [address, setAddress] = useState<Address>({...blankAddress, ...saved});
  const [billHere, setBillHere] = useState(!customer.data.billing_address);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const ready = !!(address.street.trim() || address.city.trim());
  const save = async () => {
    if (!ready || busy) return;
    setBusy(true);
    setError("");
    try {
      await bomcadApi.updateMaster(tenant, "customers", customer.id, customer.version, {
        ...customer.data, shipping_address: address, ...(billHere ? {billing_address: address} : {}),
      });
      await Promise.all([["master-customers-cpq", tenant], ["master", tenant, "customers"], ["sales-customer-360", tenant],
        ["sales-order-diagnostics", tenant], ["sales-orders-readiness", tenant]]
        .map(queryKey => client.invalidateQueries({ queryKey })));
      onSaved();
    } catch (err) {
      setError(formatApiError(err).message);
      setBusy(false);
    }
  };
  return (
    <DrawerModal open onClose={() => !busy && onClose()} title="Delivery address" subtitle={customer.data.name} width="sm" testId="delivery-address">
      <form className="sq-section" onSubmit={(e) => { e.preventDefault(); void save(); }}>
        <AddressFields value={address} onChange={setAddress}/>
        {!customer.data.billing_address &&
          <label><input type="checkbox" checked={billHere} onChange={e => setBillHere(e.target.checked)}/> Use for billing too</label>}
        {error && <p role="alert">{error}</p>}
        <div className="sq-actions">
          <button type="button" className="btn" disabled={busy} onClick={onClose}>Cancel</button>
          <button type="submit" className="btn btn-primary" disabled={busy || !ready}>{busy ? "Saving…" : "Save address"}</button>
        </div>
      </form>
    </DrawerModal>
  );
}

async function addRecord<T extends { id: string; company: string }>(
  client: QueryClient, live: boolean, tenant: string, kind: "items" | "customers", record: T,
) {
  const master = ["master", tenant, kind];
  const sales = kind === "items" ? ["master-items-sales", tenant] : salesCustomersKey(tenant, record.company, live);
  const key = !live && kind === "items" ? master : sales;
  type List = { items: { id: string; data: T; version: number; archived: boolean }[]; total?: number };
  const existing = client.getQueryData<List>(key);
  if (existing?.items.some(row => row.id.toLowerCase() === record.id.toLowerCase())) {
    throw new Error(kind === "items" ? "That part number is already in the catalog." : "That customer code is already in use.");
  }
  const saved = live ? await bomcadApi.createMaster(tenant, kind, record) : undefined;
  const data = { ...record, id: saved?.id || record.id };
  if (live) await Promise.all([sales, master].map(queryKey => client.invalidateQueries({ queryKey })));
  client.setQueryData<List>(key, current => {
    if (current?.items.some(row => row.id === data.id)) return current;
    const rows = current?.items ?? [];
    return {
      ...current, items: [...rows, { id: data.id, data, version: saved?.version ?? 1, archived: false }],
      total: Math.max(current?.total ?? 0, rows.length + 1),
    };
  });
  return data;
}

export function NewCustomer({ live, sender, customers, tenant, company, onClose, onCreated, pickup }: {
  pickup?: boolean;
  live: boolean; sender?: { name?: string; email?: string };
  customers: SalesCustomer[]; tenant: string; company: string;
  onClose: () => void; onCreated: (customer: CustomerRecord) => void;
}) {
  const client = useQueryClient();
  const [name, setName] = useState(sender?.name ?? "");
  const [email, setEmail] = useState(sender?.email ?? "");
  const [phone, setPhone] = useState("");
  const [address, setAddress] = useState<Address>(blankAddress);
  const [billHere, setBillHere] = useState(false);
  const [terms, setTerms] = useState(pickup ? "0" : "30");
  const [code, setCode] = useState(() => {
    if (pickup) return "CUST-" + crypto.randomUUID().slice(0, 8).toUpperCase();
    let n = customers.length + 101;
    while (customers.some((c) => c.id === `CUST-${n}`)) n++;
    return `CUST-${n}`;
  });
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const save = async () => {
    if (!name.trim() || !code.trim() || busy) return;
    setBusy(true);
    try {
      const customer = {
        id: code.trim(), name: name.trim(), email: email.trim() || undefined,
        ...((address.street.trim() || address.city.trim()) && {
          shipping_address: address, billing_address: billHere ? address : undefined,
        }),
        phone: phone.trim() || undefined, company, code: code.trim(), payment_terms_days: Number(terms), customer_tier: "Standard",
      };
      onCreated(await addRecord(client, live, tenant, "customers", customer));
    } catch (err) {
      setError(formatApiError(err).message);
      setBusy(false);
    }
  };
  return (
    <DrawerModal open onClose={() => !busy && onClose()} title="New customer" width="sm" testId="quote-add-customer">
      <form className="sq-section" onSubmit={(e) => { e.preventDefault(); void save(); }}>
        <label className="sq-field">Customer name
          <input required autoFocus className="input" value={name} onChange={(e) => setName(e.target.value)} />
        </label>
        <label className="sq-field">Email
          <input type="email" className="input" placeholder="Optional" value={email} onChange={(e) => setEmail(e.target.value)} />
        </label>
        <label className="sq-field">Phone
          <input type="tel" className="input" placeholder="Optional" value={phone} onChange={(e) => setPhone(e.target.value)} />
        </label>
        {!pickup && <details onInvalid={(event) => { event.currentTarget.open = true; }}>
          <summary style={{cursor: "pointer"}}>Billing and delivery details</summary>
          <div className="sq-section" style={{paddingTop: 10}}>
            <div className="sq-account">
              <label className="sq-field">Customer code
                <input className="input" required pattern=".*\S.*" value={code} onChange={(e) => setCode(e.target.value)} />
              </label>
              <label className="sq-field">Payment terms (days)
                <input className="input" required type="number" min="0" max="365" value={terms} onChange={(e) => setTerms(e.target.value)} />
              </label>
            </div>
            <AddressFields value={address} onChange={setAddress}/>
            <label><input type="checkbox" checked={billHere} onChange={e => setBillHere(e.target.checked)}/> Use for billing too</label>
          </div>
        </details>}
        {error && <p role="alert">{error}</p>}
        <div className="sq-actions">
          <button type="button" className="btn" disabled={busy} onClick={onClose}>Cancel</button>
          <button type="submit" className="btn btn-primary" disabled={busy || !name.trim()}>{busy ? "Saving…" : "Save customer"}</button>
        </div>
      </form>
    </DrawerModal>
  );
}

export function NewQuoteItem({ live, tenant, company, name, price, unit, estimate, lockUnit, onClose, onCreated }: {
  live: boolean; lockUnit?: boolean; estimate?: string;
  tenant: string; company: string; name: string; price?: string; unit?: string;
  onClose: () => void; onCreated: (item: SalesItem) => void;
}) {
  const client = useQueryClient();
  const [label, setLabel] = useState(name);
  const [sku, setSku] = useState(() => partNumber(name));
  const [kind, setKind] = useState<ItemKind | "">("");
  const [cost, setCost] = useState(estimate ?? "");
  const [sell, setSell] = useState(price ?? "");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const [baseUnit, setBaseUnit] = useState(() => normalizeOrderUnit(unit));
  const save = async () => {
    if (!label.trim() || !sku.trim() || !kind || busy) return;
    setBusy(true);
    try {
      const item = {
        company, id: sku.trim(), sku: sku.trim(), name: label.trim(), kind, base_unit: baseUnit,
        standard_unit_cost_6dp: cost, default_sell_price: sell,
      };
      onCreated(await addRecord(client, live, tenant, "items", item));
    } catch (err) {
      setError(formatApiError(err).message);
      setBusy(false);
    }
  };
  return (
    <DrawerModal open onClose={() => !busy && onClose()} title="New catalog item" width="sm" testId="quote-add-item">
      <form className="sq-section" onSubmit={(e) => { e.preventDefault(); void save(); }}>
        <label className="sq-field">Item name
          <input className="input" required value={label} onChange={(e) => setLabel(e.target.value)} />
        </label>
        <div className="sq-account">
          <label className="sq-field">Part number
            <input required autoFocus className="input" value={sku} onChange={(e) => setSku(e.target.value)} />
          </label>
          <label className="sq-field">Item type
            <select className="input" required value={kind} onChange={(e) => setKind(e.target.value as ItemKind | "")}>
              <option value="">Choose type</option>
              <option value="manufactured">Manufactured</option>
              <option value="purchased">Purchased</option>
              <option value="service">Service</option>
              <option value="non_inventory">Non-inventory</option>
            </select>
          </label>
        </div>
        {!lockUnit && <label className="sq-field">Unit
          <select className="input" value={baseUnit} onChange={(e) => setBaseUnit(e.target.value)}>
            {VALID_UNITS.map(unit => <option key={unit}>{unit}</option>)}
          </select>
        </label>}
        <div className="sq-account">
          <label className="sq-field">Internal cost per {baseUnit}
            <input className="input" required inputMode="decimal" pattern="[0-9]+([.][0-9]{1,6})?" value={cost} onChange={(e) => setCost(e.target.value)} />
          </label>
          <label className="sq-field">List price per {baseUnit}
            <input className="input" required inputMode="decimal" pattern="[0-9]+([.][0-9]{1,2})?" value={sell} onChange={(e) => setSell(e.target.value)} />
          </label>
        </div>
        {error && <p role="alert">{error}</p>}
        <div className="sq-actions">
          <button type="button" className="btn" disabled={busy} onClick={onClose}>Cancel</button>
          <button type="submit" className="btn btn-primary" disabled={busy || !label.trim() || !sku.trim() || !kind || !cost || !sell}>
            {busy ? "Saving…" : "Save item"}
          </button>
        </div>
      </form>
    </DrawerModal>
  );
}
