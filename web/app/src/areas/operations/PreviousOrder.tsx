import { ArrowUpRight, LockKeyhole } from "lucide-react";
import { countOf, formatMoney, formatShortDate, formatSignedMoney } from "../../lib/format";
import type { SalesOrderRecord } from "../../types/domain";
import type { MultiPlantPartDto } from "./InventoryRemnantsView";
import type { QuoteEntry } from "./SalesQuoteInput";
import type { UnifiedQuoteRow } from "./SalesQuoteModel";
import { stockQty } from "./planningStock";
import { repeatStock } from "./repeatOffer";
import "./previousOrder.css";

export function PreviousOrder({ order }: {order: SalesOrderRecord}) {
  const total = order.lines.reduce((sum, l) => sum + Number(l.qty_ordered) * Number(l.unit_price), 0);
  const notes = order.notes?.filter(n => n.body?.trim()) ?? [];
  const other = Number(order.lines[0]?.configuration_json?.additional_batch_cost);
  return <div className="previous-order">
    <div>
      <strong>From {order.id}</strong> · {formatShortDate(order.order_date, true)}
      <span>{formatMoney(total, order.currency)} before tax</span>
    </div>
    {other > 0 && <div>Previous batch included {formatMoney(other, order.currency)} beyond materials.</div>}
    {notes.length > 0 && <details>
      <summary><LockKeyhole size={12}/> {countOf(notes.length, "order note")} · private</summary>
      {notes.map(note => <p key={note.id}><strong>{note.author}</strong> · {note.body}</p>)}
    </details>}
  </div>;
}

export function SourceOrder({quote, onOpen}: {quote: UnifiedQuoteRow; onOpen: (id: string) => void}) {
  const id = quote.lines[0]?.configuration_json?.repeat_order_id;
  return typeof id === "string" && id ?
    <button type="button" className="btn-link previous-order-link" onClick={() => onOpen(id)}>
      From {id} <ArrowUpRight size={13} aria-hidden/>
    </button> : null;
}

export function PriceComparison({ order, entries, entry, current, unitCost, tracked, stock, useLast }: {
  order: SalesOrderRecord; entries: QuoteEntry[]; entry: QuoteEntry; current: number; unitCost: number;
  tracked: boolean; stock: MultiPlantPartDto[]; useLast: (price: string) => void;
}) {
  const line = order.lines.find(l => l.line_no === entry.previousLine);
  if (!line) return null;
  const previous = Number(line.unit_price);
  const priorCost = Number(line.configuration_json?.estimated_unit_cost ?? NaN);
  const delta = current - previous;
  const shelf = repeatStock(order, entries, entry, stock);
  return <div className="price-comparison">
    <div>
      <span>Last order · {stockQty(Number(line.qty_ordered))} × {formatMoney(previous, order.currency)}</span>
      {Number.isFinite(delta) && <strong>{Math.abs(delta) < .005 ? "Same price" : formatSignedMoney(delta) + " each"}</strong>}
      {previous > 0 && !(Math.abs(delta) < .005) &&
        <button type="button" className="btn-link" onClick={() => useLast(previous.toFixed(2))}>Use last price</button>}
    </div>
    <div><span>Estimated unit cost</span>
      <span>{Number.isFinite(priorCost) ? formatMoney(priorCost, order.currency) : "Unknown"} → {Number.isFinite(unitCost) ? formatMoney(unitCost) : "Unknown"}</span>
    </div>
    {tracked && !line.is_configured_mto && (shelf ? <div>
      <span>{shelf.plant} · {stockQty(shelf.free)} free now
        {shelf.demand > 0 && " · " + stockQty(shelf.demand) + " committed"}
        {shelf.reserve > 0 && " · " + stockQty(shelf.reserve) + " safety stock"}</span>
      {shelf.short > 0 && <strong className="sq-warning">{stockQty(shelf.short)} short</strong>}
    </div> : <span>Stock at the original plant is unknown.</span>)}
  </div>;
}
