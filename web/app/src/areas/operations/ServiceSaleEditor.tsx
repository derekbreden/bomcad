import { useState, type ReactNode } from "react";
import { ArrowRight, Plus } from "lucide-react";
import { QuoteLineDescription, QuoteLinePriceFields, QuoteLineUnit } from "./SalesLineFields";
import {
  emptySalesLine, formatSalesAmount, guestSaleTotals, salesReviewProblem,
  type GuestSalesFields, type GuestSalesLine, type GuestSalesRecord,
} from "./guest/guestSalesRecord";

export function ServiceSaleEditor({ record, onChange, onReview, onDownload, afterDownload, customerChoice, customerLocked, submitLabel, busy = false }: {
  record: GuestSalesRecord;
  onChange: (fields: GuestSalesFields) => void;
  onReview: () => void;
  onDownload?: () => void;
  afterDownload?: ReactNode;
  customerChoice?: ReactNode;
  customerLocked?: boolean;
  submitLabel?: string;
  busy?: boolean;
}) {
  const { draft } = record;
  const totals = guestSaleTotals(draft);
  const [problem, setProblem] = useState("");
  const update = (changes: Partial<GuestSalesFields>) => {
    setProblem("");
    onChange({ ...draft, ...changes });
  };
  const changeLine = (index: number, changes: Partial<GuestSalesLine>) => {
    update({ lines: draft.lines.map((line, i) => i === index ? { ...line, ...changes } : line) });
  };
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
        <label className="sq-field">Customer
          <input className="input" value={draft.customer} required readOnly={customerLocked}
            onChange={e => update({ customer: e.target.value })} />
        </label>
        <label className="sq-field">Job
          <input className="input" value={draft.job} required onChange={e => update({ job: e.target.value })} />
        </label>
        <label className="sq-field">Your business name
          <input className="input" value={draft.seller} required autoComplete="organization"
            onChange={e => update({ seller: e.target.value })} />
        </label>
      </div>
      {customerChoice}
      <div className="sq-line-heading"><h2>Work and materials</h2></div>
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
      <details className="sq-inquiry gs-details">
        <summary>Dates, tax and notes</summary>
        <div className="gs-parties">
          <label className="sq-field">Issue date
            <input className="input" type="date" value={draft.date} onChange={e => update({ date: e.target.value })} />
          </label>
          <label className="sq-field">{estimate ? "Valid until" : "Payment due"}
            <input className="input" type="date" value={draft.dueDate}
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
    </fieldset>
    <aside className="sq-summary gs-editor-summary">
      <div className="gs-amount" role="status">
        <h2>{totals.complete ? "Total" : "Subtotal"}</h2>
        <strong className="sq-total">{totals.amounts.some(amount => amount !== null)
          ? formatSalesAmount(totals.complete ? totals.total : totals.subtotal) : "—"}</strong>
      </div>
      {problem && <p role="alert">{problem}</p>}
      <button className="btn btn-primary" type="submit" disabled={busy}>
        {busy ? "Saving…" : submitLabel ?? (estimate ? "Review estimate" : "Review invoice")} <ArrowRight size={15} />
      </button>
      {onDownload && (draft.customer.trim() || draft.job.trim()) && <button type="button" className="btn-link" disabled={busy}
        onClick={onDownload}>Download editable draft</button>}
      {afterDownload}
    </aside>
  </form>;
}
