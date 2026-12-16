import { formatMoney } from "../../lib/format";
import { useId } from "react";
import type { IssueRecord, PurchaseBudget } from "../../api/issuesClient";
import { budgetId, cost, cents, currencies, maxCents, offerError, purchase, total, type Offer } from "./purchase";
import "./purchase.css";

export function purchaseDraft(issue?: IssueRecord, offer = issue && purchase(issue)) {
  return {
    title: issue?.title ?? "", purpose: issue?.description ?? "",
    supplier: offer?.supplier ?? "", quote: offer?.quote ?? "", account: offer?.account ?? "",
    currency: offer?.currency ?? "USD", terms: offer?.terms ?? "",
    price: offer ? (offer.price_cents / 100).toFixed(2) : "",
    extras: offer?.extras_cents ? (offer.extras_cents / 100).toFixed(2) : "",
  };
}

type Draft = ReturnType<typeof purchaseDraft>;

export function purchaseFields(draft: Draft) {
  const offer: Offer = {
    supplier: draft.supplier.trim(), quote: draft.quote.trim(), account: draft.account.trim(),
    currency: draft.currency, terms: draft.terms.trim(), price_cents: cents(draft.price) ?? -1,
    extras_cents: draft.extras.trim() ? cents(draft.extras) ?? -1 : 0,
  };
  const title = draft.title.trim();
  const description = draft.purpose.trim();
  if (!title || offerError(offer, description)) return null;
  return { title, description, custom_fields: { purchase: offer } };
}

export function PurchaseFields({ draft, onChange, budgets }: { budgets?: PurchaseBudget[]; draft: Draft; onChange: (next: Draft) => void }) {
  const list = useId();
  const bind = (field: keyof Draft) => ({
    value: draft[field], required: field !== "extras",
    onChange: (e: React.ChangeEvent<HTMLInputElement | HTMLSelectElement | HTMLTextAreaElement>) =>
      onChange({ ...draft, [field]: e.currentTarget.value }),
  });
  const price = cents(draft.price);
  const extras = cents(draft.extras.trim() || "0");
  const valid = price !== null && price > 0 && extras !== null && price + extras <= maxCents;
  return <div className="purchase-fields">
    <label>Purchase
      <input className="input" {...bind("title")} maxLength={240} placeholder="Replace the lift on truck 6" />
    </label>
    <div>
      <label>Supplier<input className="input" {...bind("supplier")} maxLength={180} /></label>
      <label>Quote reference<input className="input" {...bind("quote")} maxLength={120} /></label>
    </div>
    <label>Quoted terms
      <textarea className="textarea" {...bind("terms")} maxLength={2000} rows={2} placeholder="Quantity, installation, warranty and delivery" />
    </label>
    <div className="purchase-prices">
      <label>Currency<select className="select" {...bind("currency")}>{currencies.map((c) => <option key={c}>{c}</option>)}</select></label>
      <label>Price<input className="input num" {...bind("price")} inputMode="decimal" placeholder="0.00" /></label>
      <label>Additional costs<input className="input num" {...bind("extras")} inputMode="decimal" placeholder="0.00" /></label>
    </div>
    <strong className="work-row" aria-live="polite"><span>Total requested</span>
      {valid ? formatMoney((price + extras) / 100, draft.currency) : draft.price ? "Enter a positive price and costs to two decimal places." : "—"}
    </strong>
    <label>Budget<input className="input" list={list} {...bind("account")} maxLength={150} placeholder="Fleet equipment" /></label>
    <datalist id={list}>{budgets?.filter(b => b.currency === draft.currency).map(b =>
      <option key={budgetId(b)} value={b.account}>{b.available_cents != null ? formatMoney(b.available_cents / 100, b.currency) + " available" : b.currency}</option>
    )}</datalist>
    <label>Business case (internal)
      <textarea className="textarea" {...bind("purpose")} rows={2} placeholder="What happens if you wait or choose another option?" />
    </label>
  </div>;
}

export function BudgetCheck({ offer, value, onChange }: { offer: Offer; value: string; onChange: (input: string) => void }) {
  const balance = cents(value);
  const remaining = balance === null ? null : balance - total(offer);
  return <div className="purchase-balance">
    <label>Opening budget for {offer.account} ({offer.currency})
      <input className="input num" value={value} required autoFocus inputMode="decimal"
        placeholder="0.00" onChange={ev => onChange(ev.currentTarget.value)} />
    </label>
    <span className={remaining !== null && remaining >= 0 ? "work-state" : "work-hold"} aria-live="polite">
      {remaining === null ? (value ? "Enter a balance to two decimal places." : "") : remaining < 0 ?
        cost(offer, -remaining) + " short. Return the request for changes." : cost(offer, remaining) + " would remain"}
    </span>
  </div>;
}
