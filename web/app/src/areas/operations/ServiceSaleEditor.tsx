import { useState, type ReactNode } from "react";
import { ArrowRight, Plus } from "lucide-react";
import { QuoteLineDescription, QuoteLinePriceFields, QuoteLineUnit } from "./SalesLineFields";
import { CustomerNameField, type CustomerChoice } from "./CustomerNameField";
import { postalLines, type PostalAddress } from "../../lib/postalAddress";
import {
  emptySalesLine, formatSalesAmount, guestSaleTotals, salesReviewProblem,
  type GuestSalesFields, type GuestSalesLine, type GuestSalesRecord,
} from "./guest/guestSalesRecord";

export function ServiceSaleEditor({ record, originating, onChange, onReview, actions, customers, customerChoice, customerLocked, submitLabel, busy = false }: {
  record: GuestSalesRecord;
  originating?: GuestSalesRecord;
  onChange: (fields: GuestSalesFields) => void;
  onReview: () => void;
  /** Shown under the review button. */
  actions?: ReactNode;
  /** Customers to offer as the name is typed. */
  customers?: CustomerChoice[];
  customerChoice?: ReactNode;
  customerLocked?: boolean;
  submitLabel?: string;
  busy?: boolean;
}) {
  const { draft } = record;
  const totals = guestSaleTotals(draft);
  const previous = record.revisions.at(-1);
  const baseline = previous ?? originating?.revisions.at(-1);
  const before = baseline && guestSaleTotals(baseline.fields).total;
  const priced = totals.complete && totals.tax !== null;
  const [problem, setProblem] = useState("");
  const update = (changes: Partial<GuestSalesFields>) => {
    setProblem("");
    onChange({ ...draft, ...changes });
  };
  const changeAddress = (changes: Partial<PostalAddress>) => update({ address: { ...draft.address, ...changes } });
  const estimate = record.kind === "estimate";
  return <form className="sq-editor gs-editor" onSubmit={event => {
    event.preventDefault();
    if (busy) return;
    const issue = salesReviewProblem(draft);
    setProblem(issue);
    if (!issue) onReview();
  }}>
    <fieldset className="sq-fields" disabled={busy}>
      <div className="gs-parties">
        <CustomerNameField value={draft.customer} choices={customers} readOnly={customerLocked}
          onChange={customer => update({ customer })}
          onChoose={choice => update({ customer: choice.name, address: { ...choice.address } })} />
        <label className="sq-field">Job
          <input className="input" value={draft.job} required onChange={e => update({ job: e.target.value })} />
        </label>
        <label className="sq-field">Your business name
          <input className="input" value={draft.seller} required autoComplete="organization"
            onChange={e => update({ seller: e.target.value })} />
        </label>
      </div>
      <details className="sq-inquiry gs-details gs-address">
        <summary>Customer address{postalLines(draft.address).length > 0 &&
          <span> · {postalLines(draft.address).join(", ")}</span>}</summary>
        <div className="gs-address-fields">
          <label className="sq-field gs-street">Street
            <input className="input" value={draft.address.street} autoComplete="off"
              onChange={e => changeAddress({ street: e.target.value })} />
          </label>
          <label className="sq-field">City
            <input className="input" value={draft.address.city} autoComplete="off"
              onChange={e => changeAddress({ city: e.target.value })} />
          </label>
          <label className="sq-field">State
            <input className="input" value={draft.address.state} autoComplete="off" maxLength={40}
              onChange={e => changeAddress({ state: e.target.value })} />
          </label>
          <label className="sq-field">ZIP
            <input className="input" value={draft.address.postalCode} autoComplete="off" maxLength={12}
              onChange={e => changeAddress({ postalCode: e.target.value })} />
          </label>
        </div>
      </details>
      {customerChoice}
      <ServiceSaleLines draft={draft} estimate={estimate} update={update} />
    </fieldset>
    <aside className="sq-summary gs-editor-summary">
      <div className="gs-amount" role="status">
        {before !== undefined && priced && before !== totals.total && <dl>
          <dt>{previous ? "Last customer copy" : "Latest estimate"}</dt>
          <dd>{formatSalesAmount(before)}</dd>
          <dt>Change</dt>
          <dd>{totals.total > before && "+"}{formatSalesAmount(totals.total - before)}</dd>
        </dl>}
        <h2>{priced ? "Total" : "Subtotal"}</h2>
        <strong className="sq-total">{totals.amounts.some(amount => amount !== null)
          ? formatSalesAmount(priced ? totals.total : totals.subtotal) : "—"}</strong>
      </div>
      {problem && <p role="alert">{problem}</p>}
      <button className="btn btn-primary" type="submit" disabled={busy}>
        {busy ? "Saving…" : submitLabel ?? (estimate ? "Review estimate" : "Review invoice")} <ArrowRight size={15} />
      </button>
      {actions}
    </aside>
  </form>;
}

/** The work and materials lines with Add a line, then the dates, tax and notes, as every estimate and invoice has them. */
export function ServiceSaleLines({ draft, estimate, update, heading = "Work and materials" }: {
  draft: GuestSalesFields;
  estimate: boolean;
  heading?: string;
  update: (changes: Partial<GuestSalesFields>) => void;
}) {
  const totals = guestSaleTotals(draft);
  const changeLine = (index: number, changes: Partial<GuestSalesLine>) => {
    update({ lines: draft.lines.map((line, i) => i === index ? { ...line, ...changes } : line) });
  };
  return <>
    <div className="sq-line-heading"><h2>{heading}</h2></div>
    {draft.lines.map((line, index) => {
      const amount = totals.amounts[index];
      return <div className="sq-line sq-service-line" role="group" aria-label={`Line ${index + 1}`} key={index}>
        <QuoteLineDescription index={index} value={line.description} labeled
          placeholder="Labor, materials or other work" onChange={description => changeLine(index, { description })} />
        <QuoteLinePriceFields index={index} unit={line.unit} quantity={line.quantity} unitPrice={line.unitPrice}
          total={amount !== null ? formatSalesAmount(amount) : "—"}
          onQuantity={quantity => changeLine(index, { quantity })}
          onUnitPrice={unitPrice => changeLine(index, { unitPrice })}
          onRemove={draft.lines.length > 1 ? () => update({ lines: draft.lines.filter((_, i) => i !== index) }) : undefined} />
        <div className="sq-source sq-unlisted">
          <QuoteLineUnit index={index} value={line.unit} onChange={unit => changeLine(index, { unit })} />
        </div>
      </div>;
    })}
    <div><button type="button" className="btn" onClick={() => update({ lines: [...draft.lines, emptySalesLine()] })}>
      <Plus size={14} /> Add a line
    </button></div>
    <details className="sq-inquiry gs-details" onInvalid={event => { event.currentTarget.open = true; }}>
      <summary>Dates, tax and notes</summary>
      <div className="gs-parties">
        <label className="sq-field">Issue date
          <input className="input" type="date" value={draft.date} onChange={e => update({ date: e.target.value })} />
        </label>
        <label className="sq-field">{estimate ? "Valid through (optional)" : "Payment due"}
          <input className="input" type="date" value={draft.dueDate} min={estimate ? draft.date : undefined}
            onChange={e => update({ dueDate: e.target.value })} />
        </label>
        <label className="sq-field">Sales tax amount ($)
          <input className="input" inputMode="decimal" placeholder="0.00" value={draft.tax}
            onChange={e => update({ tax: e.target.value })} />
        </label>
      </div>
      <label className="sq-field">{estimate ? "Notes for the customer" : "Notes or payment instructions"}
        <textarea className="input" rows={3} value={draft.notes} onChange={e => update({ notes: e.target.value })} />
      </label>
    </details>
  </>;
}
