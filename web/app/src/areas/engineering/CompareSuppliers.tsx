import { useState } from "react";
import { useQueryClient } from "@tanstack/react-query";
import { bomcadApi } from "../../api/client";
import { RecordLink } from "../../components/RecordLink";
import type { VendorRecord } from "../../types/domain";
import { inBrowserSample } from "../../lib/browserSample";
import { formatMoney, formatShortDate, todayIsoDate } from "../../lib/format";
import { useAppState, useCapabilities } from "../../state/AppStateContext";
import { priceBid, readSupplierReply, validDay, type RequestedPart, type SupplierBid } from "./supplierOffers";
import { readTableFile, spreadsheetFiles } from "../../lib/table/table";

interface Props {
  parts: RequestedPart[];
  vendors: VendorRecord[];
  plant: string;
  currency: string;
  storageKey: string;
}

type Comparison = { offers: SupplierBid[]; need: string; orderId: string };

function emptyRequest(): Comparison {
  const id = Array.from(crypto.getRandomValues(new Uint8Array(6)), n => n.toString(16).padStart(2, "0")).join("");
  return { offers: [], need: todayIsoDate(14), orderId: "PO-" + id.toUpperCase() };
}

function loadOffers(key: string, count: number): Comparison {
  try {
    const text = (inBrowserSample ? sessionStorage : localStorage).getItem(key);
    const stored: Comparison = text && JSON.parse(text);
    if (Array.isArray(stored?.offers) && typeof stored.need === "string" && /^PO-[A-F0-9]{12}$/.test(stored.orderId) &&
      stored.offers.every(b => typeof b.supplier === "string" && (!b.draft || b.draft === stored.orderId) &&
      Array.isArray(b.lines) && b.lines.length === count &&
      b.lines.every(l => typeof l.date === "string" && typeof l.price === "string"))) return stored;
  } catch { /* The list is usable without browser storage. */ }
  return emptyRequest();
}

export function CompareSuppliers({ parts, vendors, plant, currency, storageKey }: Props) {
  const { activeTenant, activeCompany, liveAuthenticated, reportApiError } = useAppState();
  const caps = useCapabilities();
  const client = useQueryClient();
  const [data, setData] = useState(() => loadOffers(storageKey, parts.length));
  const [unsaved, warn] = useState(false);
  const [error, setError] = useState("");
  const [pending, review] = useState<number>();
  const [saving, busy] = useState(false);
  const { need, offers } = data;
  const chosen = offers.find(b => b.draft);
  const today = todayIsoDate();
  const valid = validDay(need) && need >= today;
  const matches = vendors.filter(v => v.company === activeCompany && v.currency === currency);
  const canDraft = !inBrowserSample && liveAuthenticated && (caps.can_create_draft_po || caps.can_manage_procurement);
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
    review(undefined);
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
  async function draft(i: number) {
    const { bid, price, vendor, stale } = ranked[i];
    if (saving || !price || !vendor || stale || !canDraft || chosen || !valid || i !== pending) return;
    const id = data.orderId;
    const payload = {
      id, company: activeCompany, plant_id: plant, vendor_id: vendor.id, order_date: today,
      expected_date: price.last, required_date: need, currency, status: "draft",
      lines: parts.map(({ item, order }, n) => ({
        line_no: n + 1, item_id: item.id, description: item.name, unit: item.base_unit,
        qty_ordered: String(order), unit_cost: bid.lines[n].price,
        required_date: need, vendor_promise_date: bid.lines[n].date,
      })),
    };
    busy(true);
    try {
      if (caps.can_manage_procurement) await bomcadApi.createMaster(activeTenant, "purchase-orders", payload);
      else await bomcadApi.createProcurePurchaseOrder(activeTenant, payload);
      edit(i, { draft: id });
      void client.invalidateQueries({ queryKey: ["master", activeTenant, "purchase-orders"] });
      void client.invalidateQueries({ queryKey: ["ops-multi-plant-stock", activeTenant] });
    } catch (e) { reportApiError("Save draft purchase order", e); }
    finally { busy(false); }
  }

  return <details className="supplier-bids" open={offers.length > 0 || undefined}>
    <summary>Compare supplier replies</summary>
    {chosen?.draft && <div className="queue-trial">
      <strong role="status">Saved draft · {chosen.draft}</strong>
      <RecordLink kind="purchase_order" id={chosen.draft} mono={false}>Open in Purchasing</RecordLink>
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
            {matches.length ? <select className="select" disabled={!!bid.draft} aria-label={"Supplier " + (i + 1)}
              value={bid.supplier} onChange={e => edit(i, { supplier: e.target.value })}>
              <option value="">Choose a supplier · {currency}</option>
              {matches.map(v => <option key={v.id} value={v.id}>{v.name}</option>)}
            </select> : <input className="input" aria-label={"Supplier " + (i + 1)} placeholder="Supplier name"
              value={bid.supplier} disabled={!!bid.draft} maxLength={128} onChange={e => edit(i, { supplier: e.target.value })}/>}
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
              <label>Unit price · {currency}<input className="input" inputMode="decimal" disabled={!!bid.draft} value={line.price}
                onChange={e => update({ price: e.target.value })}/></label>
              <label>Delivery date<input className="input" type="date" min={today} disabled={!!bid.draft} value={line.date}
                onChange={e => update({ date: e.target.value })}/></label>
            </div>;
          })}
          {price ? <div className="queue-answer">
            <strong className={onTime ? "" : "short"}>{formatMoney(price.total, currency)} · {stale ? "Check past delivery date" :
              (valid ? (onTime ? "On time" : "Late") : "Delivery") + " · " + formatShortDate(price.last, true)}</strong>
            {bid.draft ? <span>Selected · {bid.draft}</span> :
              !chosen && vendor && canDraft && !stale && valid && pending !== i &&
              <button type="button" className="btn-link" onClick={() => review(i)}>Review draft PO</button>}
          </div> : <small>Include delivery in each price and give every part a date.</small>}
          {pending === i && vendor && price && <div className="queue-trial">
            <div>Draft for {vendor.name} · {plant} · {formatMoney(price.total, currency)}
              <small>{parts.map(p => p.order + " " + p.item.base_unit + " " + p.item.id).join(" · ")} · Nothing will be sent</small>
            </div>
            <button type="button" className="btn" onClick={() => review(undefined)}>Cancel</button>
            <button type="button" className="btn btn-primary" onClick={() => void draft(i)}>Save draft PO</button>
          </div>}
        </div>)}
    </fieldset>
  </details>;
}
