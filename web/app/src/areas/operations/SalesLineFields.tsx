import { Trash2 } from "lucide-react";
import { unitOptions } from "../../lib/stockUnits";
import { normalizeOrderUnit } from "./SalesQuoteModel";

const commonUnits = new Set(["ea", "hr"]);
const quoteUnitOptions = [
  ...unitOptions.filter(unit => commonUnits.has(unit.value)),
  ...unitOptions.filter(unit => !commonUnits.has(unit.value)),
];

export function QuoteLineDescription({ index, value, onChange, labeled, placeholder = "Description shown on the quote" }: {
  index: number;
  value: string;
  onChange: (description: string) => void;
  labeled?: boolean;
  placeholder?: string;
}) {
  const name = `Description ${index + 1}`;
  if (!labeled) return <input aria-label={name} placeholder={placeholder}
    className="input sq-description" value={value} onChange={e => onChange(e.target.value)} />;
  return <label className="sq-field sq-description">Description
    <span className="sq-description-editor" data-description={value}>
      <textarea className="input" aria-label={name} placeholder={placeholder} rows={1}
        value={value} onChange={event => onChange(event.target.value)} onKeyDown={event => {
          if (event.key !== "Enter" || event.nativeEvent.isComposing) return;
          event.preventDefault();
          event.currentTarget.form?.querySelector<HTMLButtonElement>('button[type="submit"]')?.click();
        }} />
    </span>
  </label>;
}

export function QuoteLinePriceFields(props: {
  index: number;
  unit: string;
  quantity: string;
  unitPrice: string;
  total: string;
  quantityReadOnly?: boolean;
  checkingPrice?: boolean;
  onQuantity: (quantity: string) => void;
  onUnitPrice: (price: string) => void;
  onRemove?: () => void;
}) {
  const { index, quantity, unit, unitPrice, total, quantityReadOnly, checkingPrice, onQuantity, onUnitPrice, onRemove } = props;
  return <>
    <label className="sq-field">Qty · {normalizeOrderUnit(unit)}
      <input className="input" inputMode="decimal" readOnly={quantityReadOnly}
        value={quantity} onChange={e => onQuantity(e.target.value)} data-testid={`quote-qty-${index}`} />
    </label>
    <label className="sq-field">Unit price
      <input className="input" inputMode="decimal" data-testid={`quote-price-${index}`}
        placeholder={checkingPrice ? "Checking…" : "0.00"} value={unitPrice} onChange={e => onUnitPrice(e.target.value)} />
    </label>
    <div className="sq-field sq-money">Amount<strong>{total}</strong></div>
    <button type="button" className="btn sq-remove" disabled={!onRemove} aria-label={`Remove line ${index + 1}`}
      onClick={onRemove}><Trash2 size={14} /></button>
  </>;
}

export function QuoteLineUnit({ index, value, onChange }: { index: number; value: string; onChange: (unit: string) => void }) {
  return <label>Unit <select aria-label={`Unit for line ${index + 1}`} value={value} className="select"
    onChange={e => onChange(e.target.value)}>
    {quoteUnitOptions.map(unit => <option key={unit.value} value={unit.value}>{unit.label}</option>)}
  </select></label>;
}
