import { useState, type ChangeEvent, type FormEvent } from "react";
import { Download } from "lucide-react";
import { triggerBlobDownload } from "../../lib/format";
import { cents, cost, currencies, maxCents, total, type Offer } from "./purchase";
import { localPurchaseCopy } from "./purchaseCopy";
import "./localPurchaseDecision.css";

const blank = {
  title: "", supplier: "", quote: "", currency: "USD", price: "", extras: "", available: "", decision: "", reason: "",
};

export function LocalPurchaseDecision() {
  const [draft, setDraft] = useState(blank);
  const [filename, setFilename] = useState("");
  const bind = (field: keyof typeof blank) => ({
    value: draft[field],
    onChange: (event: ChangeEvent<HTMLInputElement | HTMLSelectElement | HTMLTextAreaElement>) => {
      const value = event.currentTarget.value;
      setDraft(current => ({ ...current, [field]: value }));
      setFilename("");
    },
  });
  const offer: Offer = {
    supplier: draft.supplier.trim(), quote: draft.quote.trim(), currency: draft.currency,
    price_cents: cents(draft.price) ?? -1, extras_cents: cents(draft.extras.trim() || "0") ?? -1,
    account: "", terms: "",
  };
  const amount = total(offer);
  const amountValid = offer.price_cents > 0 && offer.extras_cents >= 0 && amount <= maxCents;
  const available = cents(draft.available);
  const remaining = amountValid && available !== null ? available - amount : null;

  function save(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    if (available === null || !amountValid || !draft.title.trim() || !offer.supplier || !offer.quote ||
      !draft.reason.trim() || !draft.decision) return;
    const file = localPurchaseCopy(draft.title.trim(), offer, available, draft.decision, draft.reason.trim());
    const reference = offer.quote.replace(/[^\p{L}\p{N} -]+/gu, "-").trim().slice(0, 60);
    const name = ["Purchase decision", reference].filter(Boolean).join(" - ") + ".html";
    triggerBlobDownload(new Blob([file], {type: "text/html;charset=utf-8"}), name);
    setFilename(name);
  }

  return <form className="local-purchase" onSubmit={save}>
    <label>Purchase<input className="input" {...bind("title")} required maxLength={120} /></label>
    <div className="local-purchase-pair">
      <label>Supplier<input className="input" {...bind("supplier")} required maxLength={180} /></label>
      <label>Quote reference<input className="input" {...bind("quote")} required maxLength={120} /></label>
    </div>
    <div className="local-purchase-pair">
      <label>Quoted price<input className="input" {...bind("price")} required inputMode="decimal" /></label>
      <label>Additional costs<input className="input" {...bind("extras")} inputMode="decimal" placeholder="Optional" /></label>
      <label>Available budget<input className="input" {...bind("available")} required inputMode="decimal" /></label>
      <label>Currency<select className="select" {...bind("currency")}>
        {currencies.map(currency => <option key={currency}>{currency}</option>)}
      </select></label>
    </div>
    {(amountValid || draft.price || (draft.available && available === null)) && <div className="local-purchase-summary" aria-live="polite">
      {amountValid ? <span>Quote total <strong>{cost(offer)}</strong></span> :
        draft.price && <span>Enter a positive quote and costs to two decimal places.</span>}
      {remaining !== null ? <strong className={remaining < 0 ? "local-purchase-over" : undefined}>
        {cost(offer, Math.abs(remaining))} {remaining < 0 ? "over budget" : "would remain"}
      </strong> :
        draft.available && available === null && <span>Enter a budget to two decimal places.</span>}
    </div>}
    <label>Decision<select className="select" {...bind("decision")} required>
      <option value="">Choose a decision</option>
      <option>Approve</option>
      <option>Hold for review</option>
      <option>Decline</option>
    </select></label>
    <label>Reason<textarea className="textarea" rows={3} {...bind("reason")} required maxLength={2000} /></label>
    <button className="btn btn-primary" type="submit" disabled={remaining === null}>
      <Download size={15} /> Save decision file
    </button>
    {filename && <p role="status" className="local-purchase-saved">Decision file <strong>{filename}</strong></p>}
  </form>;
}
