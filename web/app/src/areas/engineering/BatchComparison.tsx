import { useMemo, useState, type ReactNode } from "react";
import { countOf, formatMoney, normalizeZero } from "../../lib/format";
import { stockQty } from "../operations/planningStock";
import { durationLabel } from "./machineTime";
import { batchPrice, batchSize, type QuoteStudy } from "./quoteStudy";
import type { batchPlan, BatchOption } from "./batchOptions";
import { Terms, type PricingFields } from "./StudyPricing";
import "./batchComparison.css";

interface Props {
  study: QuoteStudy;
  plan: ReturnType<typeof batchPlan>;
  entries: string[];
  onChange: (values: string[]) => void;
  onSelect: (quantity: number) => void;
  fields?: PricingFields;
  offer?: (batches: QuoteStudy[]) => void;
}

function amount(cost: number | null) {
  return cost === null ? "Pending" : formatMoney(cost);
}

export function BatchComparison({ study, plan, fields, entries, onChange, onSelect, offer }: Props) {
  const [all, setAll] = useState(false);
  const { options, problem, capacity, usingReserve, limit } = useMemo(() => plan.compare(entries), [plan, entries]);
  const valid = entries.map(batchSize);
  const repeated = valid.some((q, i) => q && valid.indexOf(q) !== i);
  const pending = new Set(options.flatMap(option => option?.missing ?? []));
  const parts = new Map(options.flatMap(option => [...option?.parts?.entries() ?? []]));
  const limiting = new Set(limit);
  const ids = [...parts.keys()].sort((a, b) => Number(limiting.has(b)) - Number(limiting.has(a)));
  const shortage = ids.filter(id => options.some(o => o?.parts?.get(id)?.replenish));
  const visible = all || ids.length <= 5 ? ids : shortage.length ? shortage : ids.slice(0, 3);
  const prices = options.map(option => option && batchPrice(option.materials, option.quantity,
    fields?.allowance ?? "", fields?.pricing.listPrice, fields?.choice, fields?.time));
  const batches = options.flatMap((option, i): QuoteStudy[] => {
    const price = prices[i];
    if (!option || !price?.unitPrice || price.extra === null || !study.evidence) return [];
    const shortages = option.parts ? [...option.parts.values()].filter(p => p.shortage > 0)
      .map(p => p.item.id + " · Short " + stockQty(p.shortage)).join(", ") : "Stock unavailable";
    return [{
      ...study, ...option.build, unitPrice: price.unitPrice, targetMargin: price.targetMargin,
      additionalBatchCost: price.extra || price.machine ? price.extra.toFixed(2) : undefined,
      machineTime: price.machine?.estimate,
      evidence: { ...study.evidence, shortages },
    }];
  });
  const large = prices.some(p => p && Math.max(p.cost ?? 0, p.total ?? 0) >= 10_000);
  function row(label: ReactNode, render: (option: BatchOption, index: number) => ReactNode, key?: string) {
    return <tr key={key}><th scope="row">{label}</th>{options.map((option, i) =>
      <td key={i} className={option?.quantity === study.quantity ? "chosen" : undefined}>{option ? render(option, i) : "—"}</td>
    )}</tr>;
  }
  return <section className="batch-options" aria-label="Batch comparison">
    {fields && <Terms {...fields} compare />}
    {pending.size > 0 && <p className="study-price-warning">Missing material cost · {[...pending].join(", ")}</p>}
    {problem && <p className="study-price-warning">{problem}</p>}
    {capacity !== undefined && <div className="batch-coverage">
      {limit ? <>
        <span>Stock covers <strong>{countOf(capacity, "unit")}</strong>
          {usingReserve !== undefined && usingReserve > capacity && <> · <strong>{usingReserve}</strong> using safety stock</>}
          <small>{limit.join(", ")} {limit.length === 1 ? "runs" : "run"} out first</small>
        </span>
        {capacity > 0 && !valid.includes(capacity) && <button className="btn btn-sm" type="button"
          onClick={() => onSelect(capacity)}>Use {countOf(capacity, "unit")}</button>}
      </> : <strong>Stock covers each option without using safety stock.</strong>}
    </div>}
    {valid.includes(undefined) ? <p role="alert">Use 1 to 100,000 whole units in each column.</p> :
      repeated && <p role="alert">Choose different batch sizes for comparison.</p>}
    {offer && <div className="batch-coverage">
      <span>One quote · Customer chooses a quantity</span>
      <button type="button" className="btn btn-primary" disabled={repeated || batches.length !== entries.length}
        onClick={() => offer(batches)}>Offer these quantities</button>
    </div>}
    <table className="study-table" aria-label="Batch sizes" data-large={large}>
      <thead><tr>
        <th scope="col">Batch size</th>
        {entries.map((value, i) => <th scope="col" key={i}>
          <input className="input" aria-label={"Batch option " + (i + 1)} inputMode="numeric" value={value}
            onChange={event => onChange(entries.map((prior, j) => i === j ? event.target.value : prior))} />
        </th>)}
      </tr></thead>
      <tbody>
        {row("Materials", o => amount(o.materials))}
        {fields?.time && row("Machine time", (_, i) => {
          const run = prices[i]?.machine;
          return run ? <>{durationLabel(run.minutes)}<small>{formatMoney(run.charge)}</small></> : "—";
        })}
        {(!!fields?.time || !!fields?.pricing.extra) && row("Batch cost", (_, i) => amount(prices[i]!.cost))}
        {row("Cost per unit", (o, i) => {
          const cost = prices[i]!.cost;
          return cost === null ? "Pending" : formatMoney(cost / o.quantity);
        })}
        {fields && <>
          {row("Price per unit", (_, i) => prices[i]!.unitPrice ? <strong>{formatMoney(prices[i]!.unitPrice)}</strong> : "—")}
          {row("Quote total", (_, i) => prices[i]!.total === null ? "—" : formatMoney(prices[i]!.total))}
          {row("Margin", (_, i) => {
            const { margin, remainder } = prices[i]!;
            return margin === null || remainder === null ? "Pending" :
              <span className={remainder < 0 ? "study-short" : ""}>{formatMoney(remainder)}
                <small>{normalizeZero(margin, 1).toFixed(1)}%</small></span>;
          })}
        </>}
      </tbody>
      <tbody className="batch-pick">
        {row("Preview", o => <button type="button" className="btn btn-sm"
          aria-pressed={study.quantity === o.quantity} onClick={() => onSelect(o.quantity)}>
          {study.quantity === o.quantity ? "Current" : "Use " + stockQty(o.quantity)}
        </button>)}
      </tbody>
      {!problem && !!parts.size && <tbody>
        <tr className="batch-supply"><th colSpan={4}>Parts needed at {study.plant}
          <small>After earlier orders, before incoming stock.</small>
        </th></tr>
        {visible.map(id => {
          const { item, available, reserve, earlier, earlierBuild } = parts.get(id)!;
          const unit = item.base_unit === "ea" ? "" : " " + item.base_unit;
          return row(<>{id}
            <small>{item.name !== id && item.name}</small>
            <small>{stockQty(available)}{unit} available
              {earlier > earlierBuild && " · " + stockQty(earlier - earlierBuild) + " committed"}
              {reserve > 0 && " · " + stockQty(reserve) + " reserve"}</small>
          </>, o => {
            const p = o.parts?.get(id);
            if (!p) return "—";
            return <>{stockQty(p.required)}{unit}
              {p.shortage > 0 && <small className="study-short">Short {stockQty(p.shortage)}</small>}
              {p.replenish > p.shortage && <small className="study-short">{stockQty(p.replenish)} to keep reserve</small>}
              {p.make > 0 && <small>Make {stockQty(p.make)}</small>}
              {p.earlierBuild > 0 && <small>+{stockQty(p.earlierBuild)} for earlier builds</small>}
            </>;
          }, id);
        })}
      </tbody>}
    </table>
    {!problem && ids.length > 5 && (all || visible.length < ids.length) &&
      <button type="button" className="btn-link" onClick={() => setAll(!all)}>{all ? "Show fewer parts" : "Show all " + ids.length + " parts"}</button>}
  </section>;
}
