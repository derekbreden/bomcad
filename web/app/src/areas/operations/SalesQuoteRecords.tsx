import { useState } from "react";
import { useQueryClient } from "@tanstack/react-query";
import { bomcadApi, formatApiError } from "../../api/client";
import { DrawerModal } from "../../components/DrawerModal";
import type { CustomerRecord } from "../../types/domain";
import type { SalesCustomer, SalesItem } from "./SalesQuoteModel";
import { normalizeOrderUnit } from "./SalesQuoteModel";

export function NewCustomer({ customers, tenant, company, onClose, onCreated }: {
  customers: SalesCustomer[]; tenant: string; company: string;
  onClose: () => void; onCreated: (customer: CustomerRecord) => void;
}) {
  const client = useQueryClient();
  const [name, setName] = useState("");
  const [email, setEmail] = useState("");
  const [terms, setTerms] = useState("30");
  const [code, setCode] = useState(() => {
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
        company, code: code.trim(), payment_terms_days: Number(terms), customer_tier: "Standard",
      };
      const saved = await bomcadApi.createMaster(tenant, "customers", customer);
      await Promise.all([
        client.invalidateQueries({ queryKey: ["master-customers-cpq", tenant] }),
        client.invalidateQueries({ queryKey: ["master", tenant, "customers"] }),
      ]);
      onCreated({ ...customer, id: saved.id || customer.id });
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
        <div className="sq-account">
          <label className="sq-field">Customer code
            <input className="input" required value={code} onChange={(e) => setCode(e.target.value)} />
          </label>
          <label className="sq-field">Payment terms (days)
            <input className="input" required type="number" min="0" max="365" value={terms} onChange={(e) => setTerms(e.target.value)} />
          </label>
        </div>
        {error && <p role="alert">{error}</p>}
        <div className="sq-actions">
          <button type="button" className="btn" disabled={busy} onClick={onClose}>Cancel</button>
          <button type="submit" className="btn btn-primary" disabled={busy || !name.trim() || !code.trim()}>{busy ? "Saving…" : "Save customer"}</button>
        </div>
      </form>
    </DrawerModal>
  );
}

export function NewQuoteItem({ tenant, company, name, price, unit, onClose, onCreated }: {
  tenant: string; company: string; name: string; price?: string; unit?: string;
  onClose: () => void; onCreated: (item: SalesItem) => void;
}) {
  const client = useQueryClient();
  const [label, setLabel] = useState(name);
  const [sku, setSku] = useState("");
  const [kind, setKind] = useState("");
  const [cost, setCost] = useState("");
  const [sell, setSell] = useState(price ?? "");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const baseUnit = normalizeOrderUnit(unit);
  const save = async () => {
    if (!label.trim() || !sku.trim() || !kind || busy) return;
    setBusy(true);
    try {
      const item = {
        company, id: sku.trim(), sku: sku.trim(), name: label.trim(), kind, base_unit: baseUnit,
        standard_unit_cost_6dp: cost, default_sell_price: sell,
      };
      const saved = await bomcadApi.createMaster(tenant, "items", item);
      await Promise.all([
        client.invalidateQueries({ queryKey: ["master-items-sales", tenant] }),
        client.invalidateQueries({ queryKey: ["master", tenant, "items"] }),
      ]);
      onCreated({ ...item, id: saved.id || item.id });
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
            <select className="input" required value={kind} onChange={(e) => setKind(e.target.value)}>
              <option value="">Choose type</option>
              <option value="manufactured">Manufactured</option>
              <option value="purchased">Purchased</option>
              <option value="service">Service</option>
              <option value="non_inventory">Non-inventory</option>
            </select>
          </label>
        </div>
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
