import { useState } from "react";
import { Check, LockKeyhole } from "lucide-react";
import { formatMoney } from "../../lib/format";
import { MachiningFields, type TimeFields } from "../engineering/MachiningFields";
import { durationLabel, type MachineTime } from "../engineering/machineTime";
import { batchPrice, type QuoteStudy } from "../engineering/quoteStudy";
import { DeliveryCheck } from "./DeliveryCheck";
import { revisionLine } from "./SalesStudy";
import type { UnifiedQuoteRow } from "./SalesQuoteModel";
import "./batchOffer.css";

type Choice = { study: QuoteStudy; offered: boolean; price: string | null };

export function useBatchOffer(batches: QuoteStudy[] | undefined, extra: string, time?: MachineTime) {
  const [rows, setRows] = useState<Choice[] | undefined>(() => batches?.map(study => ({
    study, offered: true, price: study.machineTime && study.targetMargin != null ? null : study.unitPrice,
  })));
  if (!rows) return;
  const choices = rows.map(row => {
    const { quantity, materialCost, targetMargin } = row.study;
    const target = targetMargin == null ? "" :
      batchPrice(materialCost, quantity, extra, undefined, {by:"margin", value:String(targetMargin)}, time).unitPrice;
    const price = row.price ?? target;
    const valid = /^\d+(\.\d{1,2})?$/.test(price);
    const pricing = batchPrice(materialCost, quantity, extra, undefined, {by:"unit", value:valid ? price : ""}, time);
    return { ...row, price, pricing, target };
  });
  const selected = choices.filter(c => c.offered);
  const issue = selected.length < 2 ? "Offer at least two quantities." :
    selected.some(c => !c.pricing.unitPrice || c.pricing.extra == null) ? "Check the prices for the quantities on this quote." : "";
  const update = (index: number, fields: Partial<Choice>) =>
    setRows(rows.map((row, i) => index === i ? {...row,...fields} : row));
  return {
    choices, selected, issue, update,
    options(description: string, date: string) {
      return selected.map(({study, pricing}) => {
        const line = {...study, unitPrice:pricing.unitPrice, description, machineTime:pricing.machine?.estimate};
        const quantity = String(line.quantity);
        const total = pricing.total!.toFixed(2);
        return {
          option_id: "QTY-" + quantity, label: quantity + " " + study.unit, qty: quantity, setup_fee: "0.00",
          unit_price: line.unitPrice, total_price: total, selected: false,
          batch: {
            line_no: 10, item_id: study.partId, description, qty: quantity, unit: study.unit, taxable:true,
            unit_price: line.unitPrice, line_total: total, ...revisionLine(line, pricing.machine ? pricing.machine.total.toFixed(2) : extra, date),
          },
        };
      });
    },
  };
}

type Offer = NonNullable<ReturnType<typeof useBatchOffer>>;

export function OfferChoices({ offer }: { offer: Offer }) {
  return <section className="offer-choices" aria-label="Quantities to offer">
    <h2>Quantities to offer</h2>
    <div className="offer-row"><span>Include</span><span>Unit price</span><span>Before tax</span></div>
    {offer.choices.map(({ study, price, pricing, target, offered }, i) =>
      <div className="offer-row" key={study.quantity}>
        <label>
          <input type="checkbox" checked={offered} onChange={() => offer.update(i, {offered:!offered})}
            disabled={offered && offer.selected.length <= 2}/>
          <strong>{study.quantity} {study.unit}</strong>
        </label>
        <input className="input" inputMode="decimal" disabled={!offered}
          aria-label={"Unit price for " + study.quantity} value={price} onChange={e => offer.update(i, {price:e.target.value})}/>
        <strong>{offered && pricing.total != null ? formatMoney(pricing.total) : "—"}</strong>
        {offered && target && target !== pricing.unitPrice && <button type="button" className="btn-link"
          onClick={() => offer.update(i,{price:null})}>Use {formatMoney(target)} for {study.targetMargin}%</button>}
      </div>)}
  </section>;
}

export function OfferCosts({offer, extra, setExtra, time, onTime}: TimeFields & {offer:Offer; extra:string; setExtra:(value:string) => void}) {
  return <>
    <strong className="sq-total">{offer.selected.length} options</strong>
    <small>Customer chooses one quantity.</small>
    <div className="sq-margin">
      <h3><LockKeyhole size={13}/> Internal estimates</h3>
      <MachiningFields time={time} onTime={onTime} fixed={extra}/>
      <label className="sq-field sq-extra">{time ? "Other fixed costs" : "Other costs per batch"}
        <input className="input" inputMode="decimal" value={extra} placeholder={time ? "Tooling, freight…" : "Setup, freight…"} onChange={e => setExtra(e.target.value)}/>
      </label>
      {offer.selected.map(({study, pricing}) => <div className="offer-cost" key={study.quantity}>
        <div className="machine-run">
          <strong>{study.quantity} {study.unit}</strong>
          {pricing.machine && <small>{durationLabel(pricing.machine.minutes)} · {formatMoney(pricing.machine.charge)}</small>}
        </div>
        <dl>
          <dt>{extra || time ? "Estimated cost" : "Materials"}</dt><dd>{pricing.cost == null ? "—" : formatMoney(pricing.cost)}</dd>
          <dt>{extra || time ? "After costs" : "After materials"}</dt>
          <dd className={(pricing.remainder ?? 0) < 0 ? "sq-warning" : ""}>
            {pricing.margin == null || pricing.remainder == null ? "—" :
              formatMoney(pricing.remainder) + " · " + pricing.margin.toFixed(1) + "%"}
          </dd>
        </dl>
      </div>)}
    </div>
  </>;
}

type CheckProps = Omit<Parameters<typeof DeliveryCheck>[0], "study">;

export function OptionDelivery({ studies, ...props }: CheckProps & {studies: QuoteStudy[]}) {
  const [choice, setChoice] = useState<number>();
  const current = studies.find(s => s.quantity === choice) ?? studies[0];
  if (!current) return null;
  if (studies.length === 1) return <DeliveryCheck {...props} key={current.quantity} study={current}/>;
  return <section className="offer-delivery" aria-label="Delivery by quantity">
    <div>
      <span>Check delivery for</span>
      {studies.map(study => <button key={study.quantity} className="btn btn-sm" type="button"
        aria-pressed={current === study} onClick={() => setChoice(study.quantity)}>{study.quantity} {study.unit}</button>)}
    </div>
    <DeliveryCheck {...props} key={current.quantity} study={current} />
  </section>;
}

export function QuotedChoices({quote}: {quote:UnifiedQuoteRow}) {
  const part = quote.qtyOptions[0]?.batch;
  return <>
    {part && <p>{part.description}</p>}
    <div className="sq-tiers">
      {!quote.qtyOptions.some(o => o.selected) && <p>Choose one quantity</p>}
      {quote.qtyOptions.map(o => <div key={o.qty} className={o.selected ? "accepted-choice" : ""}>
        <span>{o.qty} {part?.unit} × {formatMoney(o.unitPrice)}
          {Number(o.setupFee) > 0 && " + " + formatMoney(o.setupFee) + " setup"}
          {o.selected && <small><Check size={13}/> Accepted</small>}</span>
        <strong>{formatMoney(o.totalPrice)}</strong>
      </div>)}
    </div>
  </>;
}
