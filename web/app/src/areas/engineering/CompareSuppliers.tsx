import { useState } from "react";
import { createPortal } from "react-dom";
import { RecordLink } from "../../components/RecordLink";
import type { VendorRecord } from "../../types/domain";
import { inBrowserSample } from "../../lib/browserSample";
import { formatMoney, formatShortDate, todayIsoDate } from "../../lib/format";
import { useAppState } from "../../state/AppStateContext";
import { NewPurchaseOrder } from "../operations/purchasing/NewPurchaseOrder";
import type { PurchaseOrderStart } from "../operations/purchasing/orderDraft";
import { usePurchasingRights } from "../operations/purchasing/purchaseOrders";
import { priceBid, readSupplierReply, validDay, type RequestedPart, type SupplierBid } from "./supplierOffers";
import { readTableFile, spreadsheetFiles } from "../../lib/table/table";

interface Props {
  parts: RequestedPart[];
  vendors: VendorRecord[];
  plant: string;
  currency: string;
  storageKey: string;
}

type Comparison = { offers: SupplierBid[]; need: string };

function emptyRequest(): Comparison {
  return { offers: [], need: todayIsoDate(14) };
}

function loadOffers(key: string, count: number): Comparison {
  try {
    const text = (inBrowserSample ? sessionStorage : localStorage).getItem(key);
    const stored: Comparison = text && JSON.parse(text);
    if (Array.isArray(stored?.offers) && typeof stored.need === "string" &&
      stored.offers.every(b => typeof b.supplier === "string" &&
      (!b.placed || (typeof b.placed.id === "string" && typeof b.placed.status === "string")) &&
      Array.isArray(b.lines) && b.lines.length === count &&
      b.lines.every(l => typeof l.date === "string" && typeof l.price === "string"))) return stored;
  } catch { /* The list is usable without browser storage. */ }
  return emptyRequest();
}

export function CompareSuppliers({ parts, vendors, plant, currency, storageKey }: Props) {
  const { activeCompany, liveAuthenticated } = useAppState();
  const { canCreateDraftPo } = usePurchasingRights();
  const [data, setData] = useState(() => loadOffers(storageKey, parts.length));
  const [unsaved, warn] = useState(false);
  const [error, setError] = useState("");
  const [ordering, setOrdering] = useState<{ bid: number; start: PurchaseOrderStart }>();
  const [saving, busy] = useState(false);
  const { need, offers } = data;
  const chosen = offers.find(b => b.placed);
  const today = todayIsoDate();
  const valid = validDay(need) && need >= today;
  const matches = vendors.filter(v => v.company === activeCompany && v.currency === currency);
  const canDraft = liveAuthenticated && canCreateDraftPo;
  const ranked = offers.map((bid, i) => {
    const price = priceBid(parts, bid.lines, currency);
    const stale = bid.lines.some(line => line.date && line.date < today);
    const onTime = !stale && valid && price && price.last <= need;
    return { bid, i, price, stale, onTime, vendor: matches.find(v => v.id === bid.supplier) };
  });
  const byPrice = ranked.filter(r => r.price && (matches.length ? r.vendor : r.bid.supplier.trim()) && !r.stale)
    .sort((a, b) => Number(a.price!.total) - Number(b.price!.total));
  const best = byPrice.find(r => r.onTime);

  function save(next: Comparison) {
    setError("");
    setData(next);
    try {
      (inBrowserSample ? sessionStorage : localStorage).setItem(storageKey, JSON.stringify(next));
      warn(false);
    } catch { warn(true); }
  }
  function edit(i: number, change: Partial<SupplierBid>) {
    save({ ...data, offers: offers.map((b, index) => index === i ? { ...b, ...change } : b) });
  }
  function add() {
    save({ ...data, offers: [...offers, { supplier: "", lines: parts.map(() => ({ price: "", date: "" })) }] });
  }
  function tryOffers() {
    save({ ...data, offers: [
      { supplier: "Sierra Additive & CNC", lines: [{ price: "27.00", date: todayIsoDate(17) }] },
      { supplier: "Pacific PCBA Foundry", lines: [{ price: "29.00", date: todayIsoDate(6) }] },
    ] });
  }
  async function importReply(file: File, i: number) {
    busy(true);
    try {
      if (file.size > 2_000_000) throw new Error("Choose a file under 2 MB.");
      edit(i, { lines: readSupplierReply(await readTableFile(file), parts, currency) });
    } catch (e) { setError(e instanceof Error ? e.message : "Couldn’t read this reply."); }
    finally { busy(false); }
  }
  /** The purchase order drawer, holding this supplier's offer for every part as a draft. */
  function review(i: number) {
    const { bid, vendor } = ranked[i];
    if (!vendor) return;
    setOrdering({ bid: i, start: {
      supplier: vendor.id, plant, status: "draft",
      lines: parts.map(({ item, order }, n) => ({
        item_id: item.id, description: item.name, qty: order, unit: item.base_unit,
        unit_cost: bid.lines[n].price, needed_by: need, promised: bid.lines[n].date,
      })),
    } });
  }

  return <details className="supplier-bids" open={offers.length > 0 || undefined}>
    <summary>Compare supplier replies</summary>
    {chosen?.placed && <div className="queue-trial">
      <strong role="status">{chosen.placed.status === "draft" ? "Saved draft" : "Issued"} · {chosen.placed.id}</strong>
      <RecordLink kind="purchase_order" id={chosen.placed.id} mono={false}>Open in Purchasing</RecordLink>
      <button type="button" className="btn" onClick={() => save(emptyRequest())}>Start another request</button>
    </div>}
    <fieldset disabled={saving || !!chosen}>
      <div className="queue-answer">
        <label>Needed by<input className="input" type="date" min={today} value={need}
          onChange={e => save({ ...data, need: e.target.value })}/></label>
        {inBrowserSample && !matches.length && !offers.length && currency === "USD" &&
          parts.length === 1 && parts[0].item.id === "SP-PCBA-01" &&
          <button type="button" className="btn btn-primary" onClick={tryOffers}>Try two replies</button>}
        {!chosen && <button type="button" className="btn" onClick={add}>Add supplier</button>}
      </div>
      {!chosen && !valid && <span role="alert">Choose today or a later date.</span>}
      {unsaved && <span role="alert">These offers are available until you close the planner.</span>}
      {error && <span role="alert">{error}</span>}
      {best && byPrice.length > 1 && <strong aria-live="polite">{best.vendor?.name || best.bid.supplier} · Lowest on time at {formatMoney(best.price!.total, currency)}
        {best !== byPrice[0] && " · " + formatMoney(Number(best.price!.total) - Number(byPrice[0].price!.total), currency) + " more than the late offer"}</strong>}
      {ranked.map(({ bid, i, price, stale, onTime, vendor }) =>
        <div className="supplier-bid" key={i}>
          <div className="queue-answer">
            {matches.length ? <select className="select" disabled={!!bid.placed} aria-label={"Supplier " + (i + 1)}
              value={bid.supplier} onChange={e => edit(i, { supplier: e.target.value })}>
              <option value="">Choose a supplier · {currency}</option>
              {matches.map(v => <option key={v.id} value={v.id}>{v.name}</option>)}
            </select> : <input className="input" aria-label={"Supplier " + (i + 1)} placeholder="Supplier name"
              value={bid.supplier} disabled={!!bid.placed} maxLength={128} onChange={e => edit(i, { supplier: e.target.value })}/>}
            {!chosen && <button type="button" className="btn-link" onClick={() =>
              save({ ...data, offers: offers.filter(b => b !== bid) })}>Remove</button>}
          </div>
          {!chosen && <label className="supplier-file">{price ? "Replace from sheet" : "Load completed sheet"}
            <input type="file" accept={spreadsheetFiles} aria-label={"Load supplier " + (i + 1) + " sheet"} onChange={event => {
              const file = event.target.files?.[0];
              event.target.value = "";
              if (file) void importReply(file, i);
            }}/>
          </label>}
          {parts.map(({ item, order }, j) => {
            const line = bid.lines[j];
            const update = (patch: Partial<typeof line>) => edit(i, { lines: bid.lines.map((l, k) => k === j ? { ...l, ...patch } : l) });
            return <div key={item.id} className="supplier-line">
              <div>{item.name}<small>{order} {item.base_unit} · {item.id}</small></div>
              <label>Unit price · {currency}<input className="input" inputMode="decimal" disabled={!!bid.placed} value={line.price}
                onChange={e => update({ price: e.target.value })}/></label>
              <label>Delivery date<input className="input" type="date" min={today} disabled={!!bid.placed} value={line.date}
                onChange={e => update({ date: e.target.value })}/></label>
            </div>;
          })}
          {price ? <div className="queue-answer">
            <strong className={onTime ? "" : "short"}>{formatMoney(price.total, currency)} · {stale ? "Check past delivery date" :
              (valid ? (onTime ? "On time" : "Late") : "Delivery") + " · " + formatShortDate(price.last, true)}</strong>
            {bid.placed ? <span>Selected · {bid.placed.id}</span> :
              !chosen && vendor && canDraft && !stale && valid &&
              <button type="button" className="btn-link" onClick={() => review(i)}>Review draft PO</button>}
          </div> : <small>Include delivery in each price and give every part a date.</small>}
        </div>)}
    </fieldset>
    {ordering && createPortal(<NewPurchaseOrder start={ordering.start} onClose={placed => {
      if (placed) edit(ordering.bid, { placed: { id: placed.id, status: placed.status ?? "draft" } });
      setOrdering(undefined);
    }} />, document.body)}
  </details>;
}
