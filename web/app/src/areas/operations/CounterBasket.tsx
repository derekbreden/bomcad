import { useState } from "react";
import { formatMoney } from "../../lib/format";
import type { SaleLine } from "../../types/counter";
import type { CounterItem } from "./CounterSale";
import { saleTotals } from "../books/receiptAmounts";

export interface BasketRow {
  item: CounterItem;
  quantity: string;
  unit_price: string;
  location: string;
}

export function basketRow(item: CounterItem, quantity = "1"): BasketRow {
  return { item, quantity, unit_price: item.price, location: item.shelves.length === 1 ? "0" : "" };
}

function counted(item: CounterItem) {
  return ["ea", "pair", "set", "pack", "roll"].includes(item.unit.toLowerCase());
}

function issue({ item, location, quantity }: BasketRow) {
  const shelf = location && item.shelves[Number(location)];
  if (counted(item) && !Number.isInteger(Number(quantity))) return "Enter a whole quantity.";
  if (shelf && Number(quantity) > Number(shelf.available)) {
    return shelf.available + " " + item.unit + " available after orders and reserves.";
  }
}

export function saleLines(rows: BasketRow[]) {
  const lines: SaleLine[] = [];
  const plant = rows[0].item.shelves[Number(rows[0].location)]?.plant;
  for (const row of rows) {
    const { item, quantity, unit_price, location } = row;
    const shelf = location && item.shelves[Number(location)];
    if (!shelf || shelf.plant !== plant || issue(row)) return;
    lines.push({ part_id: item.partId, storage_location: shelf.storageLocation,
      lot_id: shelf.lotId || undefined, serial_no: shelf.serialNo, quantity, unit_price });
  }
  return { plant, lines };
}

function locationName(shelf: CounterItem["shelves"][number], plants: boolean) {
  return [plants && shelf.plant, shelf.storageLocation, shelf.lotId && "Lot " + shelf.lotId,
    shelf.serialNo && "Serial " + shelf.serialNo].filter(Boolean).join(" · ");
}

interface Props {
  rows: BasketRow[];
  currency: string;
  pickup: boolean;
  holding: boolean;
  find?: (search: string, plant: string, exclude: Set<string>) => CounterItem[];
  onChange: (rows: BasketRow[]) => void;
}

export function CounterBasket({ rows, currency, pickup, holding, find, onChange }: Props) {
  const [search, setSearch] = useState<string>();
  const first = rows[0];
  const plant = first.location && first.item.shelves[Number(first.location)]?.plant;
  const options = search !== undefined && find && plant
    ? find(search, plant, new Set(rows.map(r => r.item.partId))) : undefined;
  return <>
    {rows.map((row, index) => {
      const { item, quantity, unit_price: price, location } = row;
      const shelf = location ? item.shelves[Number(location)] : undefined;
      const plants = new Set(item.shelves.map(s => s.plant)).size > 1;
      const warning = issue(row);
      const subtotal = saleTotals(quantity, price, "0", currency)?.subtotal;
      const change = (fields: Partial<BasketRow>) => onChange(rows.map(r => r === row ? { ...r, ...fields } : r));
      return <div key={item.partId} className="basket-item" role="group" aria-label={item.name}>
        <div className="stock-entry-row">
          <div>
            <strong>{item.name}</strong>
            <div className="cell-muted">{item.partId}{item.shelves.length === 1 && shelf && " · " + locationName(shelf, pickup)}</div>
          </div>
          {rows.length > 1 && <button type="button" className="btn-link" aria-label={"Remove " + item.name}
            onClick={() => onChange(rows.filter(r => r !== row))}>Remove</button>}
        </div>
        {item.shelves.length > 1 && <label className="field">{pickup ? "Pick up from" : holding ? "Stock location" : "Sell from"}
          <select className="select" required value={location} onChange={e => change({ location: e.target.value, quantity: pickup ? quantity : "1" })}>
            <option value="">Choose a location or lot</option>
            {item.shelves.map((s, i) => <option value={i} key={i}
              disabled={rows.length > 1 && s.plant !== (index ? plant : rows[1].item.shelves[0].plant)}>
              {locationName(s, pickup || plants)} · {s.available} {item.unit} available
            </option>)}
          </select>
        </label>}
        {pickup ? <div className="stock-entry-row">
          <span>{quantity} {item.unit} × {formatMoney(price, currency)}</span>
          <strong className="money">{subtotal ? formatMoney(subtotal, currency) : "—"}</strong>
        </div> : <div className="stock-entry-pair">
          <label className="field">Quantity ({item.unit})
            <input className="input" required inputMode={counted(item) ? "numeric" : "decimal"} value={quantity}
              readOnly={!!shelf?.serialNo} onChange={e => change({quantity: e.target.value})} />
          </label>
          <label className="field">Unit price ({currency})
            <input className="input" required inputMode="decimal" value={price} onChange={e => change({unit_price: e.target.value})} />
          </label>
        </div>}
        {warning ? <p role="alert">{warning}</p> : !pickup && shelf && (
          <div className="stock-entry-row">
            <span className="cell-muted">{shelf.available} {item.unit} available for sale</span>
            {rows.length > 1 && subtotal && <strong className="money">{formatMoney(subtotal, currency)}</strong>}
          </div>
        )}
      </div>;
    })}
    {find && !pickup && !holding && plant && (options ?
      <div className="stock-credit-options">
        <label className="field">Add another item
          <input className="input" autoFocus type="search" autoComplete="off" value={search}
            placeholder="Item or location" onChange={e => setSearch(e.target.value)}
            onKeyDown={e => { if (e.key === "Enter") e.preventDefault(); }} />
        </label>
        {options.length ? <div className="stock-credit-results">
          {options.map(option => <button className="stock-credit-option" type="button" key={option.partId}
            onClick={() => { onChange([...rows, basketRow(option)]); setSearch(undefined); }}>
            <span>{option.name}</span>
            <strong>{option.price ? formatMoney(option.price, currency) : "Set price"}</strong>
            <span className="cell-muted">{option.partId} · {option.shelves.map(s => s.storageLocation).join(", ")}</span>
          </button>)}
        </div> : <div role="status">No other items available here.</div>}
        <button type="button" className="btn-link" onClick={() => setSearch(undefined)}>Cancel</button>
      </div> :
      <button type="button" className="btn-link basket-add" onClick={() => setSearch("")}>Add another item</button>
    )}
  </>;
}
