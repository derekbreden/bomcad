import { formatMoney, normalizeZero } from "../../lib/format";
import { MachiningFields, type TimeFields } from "./MachiningFields";
import type { batchPrice, PriceChoice } from "./quoteStudy";

export interface PricingFields extends TimeFields {
  quantity: number;
  pricing: ReturnType<typeof batchPrice>;
  costKnown: boolean;
  choice?: PriceChoice;
  onPrice: (choice?: PriceChoice) => void;
  allowance: string;
  showSetup?: boolean;
  onAllowance: (value: string) => void;
}

interface Props extends PricingFields {
  suggested: string;
  description: string;
  onDescription: (wording?: string) => void;
}

export function Terms({ pricing, costKnown, choice, onPrice, allowance, onAllowance, compare, showSetup, quantity, time, onTime }: PricingFields & { compare?: boolean }) {
  const { total, remainder, margin, listPrice, marginInput, priceInput } = pricing;
  const belowCost = remainder !== null && remainder < 0;
  const targetUnavailable = !costKnown && choice?.by === "margin";
  const warning = pricing.extra === null ? time ? "" : "Enter a batch cost in dollars and cents." : total !== null ? "" : targetUnavailable
    ? "Enter a unit price while material costs are pending."
    : choice?.by === "margin" ? pricing.targetMargin === null
      ? "Enter a margin from 0 to 99.99%." : "Enter a positive unit price."
    : "Enter a positive unit price with up to two decimal places.";
  return <>
    <div className="study-pricing-title">
      <h3>{compare ? "Pricing" : "Customer quote"}</h3>
      {listPrice && (choice
        ? <button className="btn-link" type="button" onClick={() => onPrice()}>Use list price {formatMoney(listPrice)}</button>
        : <span>List price {formatMoney(listPrice)}</span>)}
    </div>
    <MachiningFields time={time} onTime={onTime} fixed={allowance} quantity={compare ? undefined : quantity}/>
    <div className={compare ? "study-terms comparing" : "study-terms"}>
      {(compare || allowance || showSetup || time) && <label className="study-allowance">{time ? "Other fixed costs" : "Fixed cost per batch"}
        <input className="input" inputMode="decimal" placeholder={time ? "Tooling, freight…" : "Setup, freight…"} value={allowance}
          onChange={event => onAllowance(event.target.value)} />
      </label>}
      <label>Target margin (%)
        <input className="input" inputMode="decimal" disabled={!costKnown} placeholder="—" value={marginInput}
          onChange={event => onPrice(event.target.value ? { by: "margin", value: event.target.value } : undefined)} />
      </label>
      <label>Unit price
        <input className="input" inputMode="decimal" placeholder={compare && marginInput ? "By margin" : "Enter a price"}
          value={compare && marginInput ? "" : priceInput}
          onChange={event => onPrice({ by: "unit", value: event.target.value })} />
      </label>
      {!compare && <>
        <div aria-live="polite">Quote total<strong>{total === null ? "—" : formatMoney(total)}</strong></div>
        <div aria-live="polite" className={belowCost ? "study-loss" : ""}>{pricing.extra ? "After costs" : "After materials"}
          <strong>{remainder === null || margin === null ? (costKnown ? "—" : "Margin pending") :
            <>{formatMoney(remainder)} <small>{normalizeZero(margin, 1).toFixed(1)}%</small></>}</strong>
        </div>
      </>}
    </div>
    {warning && <p className="study-price-warning" role="status">{warning}</p>}
    {!compare && belowCost && <p className="study-price-warning" role="status">
      {pricing.extra ? "The price is below the cost of this batch." : "The price is below the cost of materials."}
    </p>}
  </>;
}

export function StudyPricing({ suggested, description, onDescription, ...fields }: Props) {
  return (
    <section className="study-pricing">
      <Terms {...fields} />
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
