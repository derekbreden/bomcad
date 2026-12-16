import { formatMoney, normalizeZero } from "../../lib/format";
import type { priceStudy, PriceChoice } from "./quoteStudy";

interface Props {
  pricing: ReturnType<typeof priceStudy>;
  costKnown: boolean;
  choice?: PriceChoice;
  onPrice: (choice?: PriceChoice) => void;
  suggested: string;
  description: string;
  onDescription: (wording?: string) => void;
}

export function StudyPricing({ pricing, costKnown, choice, onPrice, suggested, description, onDescription }: Props) {
  const { total, remainder, margin, listPrice, marginInput, priceInput } = pricing;
  const belowCost = remainder !== null && remainder < 0;
  const targetUnavailable = !costKnown && choice?.by === "margin";
  const warning = total !== null ? "" : targetUnavailable
    ? "Enter a unit price while material costs are pending."
    : choice?.by === "margin" ? pricing.targetMargin === null
      ? "Enter a margin from 0 to 99.99%." : "Enter a positive unit price."
    : "Enter a positive unit price with up to two decimal places.";
  return (
    <section className="study-pricing">
      <div className="study-pricing-title">
        <h3>Customer quote</h3>
        {listPrice && (choice
          ? <button className="btn-link" type="button" onClick={() => onPrice()}>Use list price {formatMoney(listPrice)}</button>
          : <span>List price {formatMoney(listPrice)}</span>)}
      </div>
      <div className="study-terms">
        <label>Target margin (%)
          <input className="input" inputMode="decimal" disabled={!costKnown} placeholder="—" value={marginInput}
            onChange={event => onPrice(event.target.value ? { by: "margin", value: event.target.value } : undefined)} />
        </label>
        <label>Unit price
          <input className="input" inputMode="decimal" placeholder="Enter a price" value={priceInput}
            onChange={event => onPrice({ by: "unit", value: event.target.value })} />
        </label>
        <div aria-live="polite">Quote total<strong>{total === null ? "—" : formatMoney(total)}</strong></div>
        <div aria-live="polite" className={belowCost ? "study-loss" : ""}>After materials
          <strong>{remainder === null || margin === null ? (costKnown ? "—" : "Margin pending") :
            <>{formatMoney(remainder)} <small>{normalizeZero(margin, 1).toFixed(1)}%</small></>}</strong>
        </div>
      </div>
      {warning && <p className="study-price-warning" role="status">{warning}</p>}
      {belowCost && <p className="study-price-warning" role="status">The price is below the cost of materials.</p>}
      <div className="study-pricing-title">
        <label htmlFor="study-description">Customer description</label>
        {description !== suggested && <button type="button" className="btn-link" onClick={() => onDescription()}>
          Use suggested wording
        </button>}
      </div>
      <textarea className="input" id="study-description" rows={2} value={description}
        onChange={event => onDescription(event.target.value)} />
      {!description.trim() && <p className="study-price-warning" role="status">Describe the proposed assembly for the customer.</p>}
    </section>
  );
}
