import { useState } from "react";
import { inBrowserSample } from "../../lib/browserSample";
import { decimal } from "../books/receiptAmounts";

function valid(rate: string) {
  const percent = decimal(rate, 4);
  return percent !== null && percent <= 1000000n;
}

function storage() {
  return inBrowserSample ? sessionStorage : localStorage;
}

function read(key: string, quoted?: string) {
  if (!key) return { key, rate: quoted ?? "", saved: "", error: "" };
  try {
    const saved = storage().getItem(key) ?? "";
    if (!saved || valid(saved)) return { key, rate: saved, saved, error: "" };
  } catch {
    // A sale can still use a rate entered by the clerk.
  }
  return { key, rate: "", saved: "", error: "Couldn’t read the saved rate." };
}

export function useTillTax(tenant: string, company: string, plant?: string, pickup?: { taxRate?: string }) {
  const key = !pickup && plant && company && tenant ? "bomcad.till.tax." + JSON.stringify([tenant, company, plant]) : "";
  const [field, setField] = useState(() => read(key, pickup?.taxRate));
  if (field.key !== key) setField(read(key, pickup?.taxRate));
  function save(saved: string) {
    if (!key || (saved && !valid(saved))) return;
    try {
      if (saved) storage().setItem(key, saved);
      else storage().removeItem(key);
      setField({ ...field, saved, error: "" });
    } catch {
      setField({ ...field, error: saved ? "Couldn’t save the rate." : "Couldn’t clear the rate." });
    }
  }
  return {
    ...field, save,
    change: (rate: string) => setField({ ...field, rate, error: "" }),
  };
}

export function TillTax({ field, hold }: { field: ReturnType<typeof useTillTax>; hold?: boolean }) {
  const { key, rate, saved, error, save, change } = field;
  const canSave = key && valid(rate) && rate !== saved;
  return <div>
    <label className="field">Sales tax (%)
      <input className="input" inputMode="decimal" required={!hold} value={rate}
        placeholder={hold ? "At pickup" : "0 for no tax"} onChange={e => change(e.target.value)} />
    </label>
    {canSave ? <button type="button" className="btn-link till-rate" onClick={() => save(rate)}>
      {saved ? "Update" : "Save"} {inBrowserSample ? "sample" : "till"} rate
    </button> : saved && <button type="button" className="btn-link till-rate" onClick={() => save("")}>
      Clear saved {saved}%
    </button>}
    {error && <span role="alert">{error}</span>}
  </div>;
}
