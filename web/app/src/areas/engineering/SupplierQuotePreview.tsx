import { useEffect, useRef, useState } from "react";
import { countOf, formatMoney, formatSignedMoney } from "../../lib/format";
import type { BomLineRecord, BomRecord } from "../../types/domain";
import { decimal, moneyString } from "../books/receiptAmounts";
import { buildPlan, materialCost, type BuildData } from "./buildPlan";

const usdAmount = new Intl.NumberFormat("en-US", {
  useGrouping: false, minimumFractionDigits: 2, maximumFractionDigits: 2,
});

function totalCents(total: number | null) {
  return total === null ? null : decimal(usdAmount.format(total), 2);
}

interface Props {
  bom: BomRecord;
  replacedLine: BomLineRecord;
  units: number;
  proposedQty: string;
  quantityReady: boolean;
  data: BuildData;
  currentCost: number | null;
}

export function SupplierQuotePreview({ bom, replacedLine, units, proposedQty, quantityReady, data, currentCost }: Props) {
  const [code, setCode] = useState("");
  const [price, setPrice] = useState("");
  const [compared, setCompared] = useState<{ id: string; price: bigint; units: number; usage: string }>();
  const result = useRef<HTMLElement>(null);
  const id = code.trim();
  const unit = replacedLine.unit || "ea";
  const unitCost = decimal(price.startsWith(".") ? "0" + price : price, 6);
  const listed = !!id && [...data.itemById.keys(), ...data.bomByParent.keys()]
    .some(known => known.toUpperCase() === id.toUpperCase());

  const ready = !!id && !listed && unitCost !== null && quantityReady;
  const showing = ready && compared?.id === id && compared.price === unitCost &&
    compared.units === units && compared.usage === proposedQty;

  useEffect(() => {
    if (showing) result.current?.scrollIntoView?.({ block: "nearest" });
  }, [showing]);

  let projected;
  if (showing) {
    const itemById = new Map(data.itemById);
    const stockByPart = new Map(data.stockByPart);
    stockByPart.delete(id);
    itemById.set(id, {
      id, sku: id, company: bom.company, name: id, kind: "purchased",
      base_unit: unit, standard_unit_cost_6dp: moneyString(compared.price, 6), default_sell_price: "",
    });
    const revised = { ...bom, lines: bom.lines.map(line => line === replacedLine
      ? { ...line, component_item_id: id, qty_per: proposedQty } : line) };
    projected = buildPlan(revised, units, { ...data, itemById, stockByPart });
  }
  const revisedCost = projected ? materialCost(projected.lines) : null;
  const currentCents = totalCents(currentCost);
  const revisedCents = totalCents(revisedCost);
  const change = currentCents === null || revisedCents === null ? null : revisedCents - currentCents;
  const quoted = projected?.lines.find(line => line.id === id);
  const otherPurchases = projected?.lines.filter(line =>
    line.id !== id && line.makeOrBuy === "Buy" && (!line.stock || line.shortageQty > 0)) ?? [];

  return <section className="study-supplier-quote" aria-labelledby="study-supplier-quote-title">
    <h3 id="study-supplier-quote-title">Supplier quote</h3>
    <form className="study-quote-form" onSubmit={event => {
      event.preventDefault();
      if (ready) setCompared({ id, price: unitCost, units, usage: proposedQty });
    }}>
      <div className="study-quote-inputs">
        <label>Part number
          <input className="input" value={code} onChange={event => setCode(event.target.value)} autoFocus />
        </label>
        <label>Quoted unit price (USD)
          <input className="input" type="number" min="0" step="any" inputMode="decimal"
            value={price} onChange={event => setPrice(event.target.value)} />
        </label>
      </div>
      <button type="submit" className="btn btn-primary" disabled={!ready || showing}>Compare quote</button>
    </form>
    {listed && <p role="alert">This part is in the catalog. Choose it under Proposed component to use its records.</p>}
    {quoted && <section ref={result} aria-label="Quote comparison" aria-live="polite">
      <div className="study-costs">
        <div>Current materials<strong>{currentCost === null ? "Cost pending" : formatMoney(currentCost)}</strong></div>
        <div>With quoted part<strong>{revisedCost === null ? "Cost pending" : formatMoney(revisedCost)}</strong></div>
        <div>Change for {countOf(units, "unit")}<strong>{
          change === null ? "Cost pending" : formatSignedMoney(moneyString(change, 2))
        }</strong></div>
      </div>
      <table className="study-table">
        <thead><tr><th>Part</th><th>Required</th><th>Usable on hand</th><th>To buy</th></tr></thead>
        <tbody>
          <tr>
            <th>{quoted.id}<small>{quoted.plantId}</small></th>
            <td>{quoted.requiredQty} {quoted.unit}</td>
            <td>Unknown</td>
            <td>Check stock</td>
          </tr>
          {otherPurchases.map(line => <tr key={line.key}>
            <th>{line.id}<small>{line.plantId}</small></th>
            <td>{line.requiredQty} {line.unit}</td>
            <td>{line.stock ? line.usableQty + " " + line.unit : "Unknown"}</td>
            <td>{line.stock ? line.moqRoundedOrderQty + " " + line.unit : "Check stock"}</td>
          </tr>)}
        </tbody>
      </table>
    </section>}
  </section>;
}
