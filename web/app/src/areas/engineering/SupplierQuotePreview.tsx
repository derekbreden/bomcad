import { useEffect, useRef, useState } from "react";
import { Download } from "lucide-react";
import { countOf, formatMoney, formatShortDate, formatSignedMoney, triggerBlobDownload } from "../../lib/format";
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
  const purchases = [
    ...(quoted ? [{ line: quoted, usable: "Unknown", buy: "Check stock" }] : []),
    ...otherPurchases.map(line => ({ line,
      usable: line.stock ? line.usableQty + " " + line.unit : "Unknown",
      buy: line.stock ? line.moqRoundedOrderQty + " " + line.unit : "Check stock",
    })),
  ];
  const amounts = [
    { label: "Current materials", value: currentCost === null ? "Cost pending" : formatMoney(currentCost) },
    { label: "With quoted part", value: revisedCost === null ? "Cost pending" : formatMoney(revisedCost) },
    { label: "Change for " + countOf(units, "unit"), value: change === null ? "Cost pending" : formatSignedMoney(moneyString(change, 2)) },
  ];

  function saveBuyList() {
    if (!showing || !quoted) return;
    const assembly = data.itemById.get(bom.parent_item_id)?.name;
    const part = bom.parent_item_id.replace(/[^a-z0-9_-]/gi, "-");
    const unitPrice = moneyString(compared.price, 6).replace(/(\.\d{2}\d*?)0+$/, "$1");
    const text = [
      "Sample buy list · Supplier quote comparison",
      [assembly, bom.parent_item_id, bom.revision && "Rev " + bom.revision].filter(Boolean).join(" · "),
      countOf(units, "unit") + " · Stock shown for " + formatShortDate(data.date, true),
      "",
      "Replace " + replacedLine.component_item_id + " with " + quoted.id,
      "Quoted unit price · $" + unitPrice + " USD / " + quoted.unit,
      ...amounts.map(({ label, value }) => label + " · " + value),
      "",
      ...purchases.flatMap(({ line, usable, buy }) => [
        [line.id, line.plantId].filter(Boolean).join(" · "),
        "Required " + line.requiredQty + " " + line.unit + " · Usable on hand " + usable,
        buy === "Check stock" ? "Check stock before ordering" : "To buy " + buy,
        "",
      ]),
    ].join("\n");
    triggerBlobDownload(new Blob([text],{ type: "text/plain;charset=utf-8" }), "Buy-list-" + part + "-" + units + ".txt");
  }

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
        {amounts.map(({ label, value }) => <div key={label}>{label}<strong>{value}</strong></div>)}
      </div>
      <div className="study-brief-actions">
        <button type="button" className="btn study-save" onClick={saveBuyList}>
          <Download size={14} /><span>Save buy list</span>
        </button>
      </div>
      <table className="study-table">
        <thead><tr><th>Part</th><th>Required</th><th>Usable on hand</th><th>To buy</th></tr></thead>
        <tbody>
          {purchases.map(({ line, usable, buy }) => <tr key={line.key}>
            <th>{line.id}<small>{line.plantId}</small></th>
            <td>{line.requiredQty} {line.unit}</td>
            <td>{usable}</td>
            <td>{buy}</td>
          </tr>)}
        </tbody>
      </table>
    </section>}
  </section>;
}
