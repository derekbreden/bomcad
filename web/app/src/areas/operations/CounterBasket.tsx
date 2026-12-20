import { countedUnit, priceUnit } from "../../lib/stockUnits";
import { useState } from "react";
import { formatMoney } from "../../lib/format";
import type { SaleLine } from "../../types/counter";
import type { CounterItem } from "./CounterSale";
import { decimal, saleTotals } from "../books/receiptAmounts";
import { itemCode, itemQuantity } from "../books/receiptItems";

export interface BasketRow {
  item: CounterItem;
  quantity: string;
  unit_price: string;
  location: string;
  taxable: boolean;
}

export function basketRow(item: CounterItem, quantity = "1"): BasketRow {
  return { item, quantity, unit_price: item.price, location: item.shelves.length === 1 ? "0" : "", taxable: true };
}

function availability(quantity: string, unit: string) {
  return unit === "ea" ? quantity + " ea" : itemQuantity(quantity, unit);
}

function issue({ item, location, quantity }: BasketRow) {
  const shelf = location && item.shelves[Number(location)];
  if (quantity && countedUnit(item.unit) && decimal(quantity, 0) === null) return "Enter a whole quantity.";
  if (shelf && Number(quantity) > Number(shelf.available)) {
    return availability(shelf.available, item.unit) + " available after orders and reserves.";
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
      lot_id: shelf.lotId || undefined, serial_no: shelf.serialNo, quantity, unit_price,
      ...(row.taxable === false ? { taxable: false } : {}) });
  }
  return { plant, lines };
}

function locationName(shelf: CounterItem["shelves"][number], plants: boolean) {
  return [plants && shelf.plant, shelf.storageLocation, shelf.lotId && "Lot " + shelf.lotId,
    shelf.serialNo && "Serial " + shelf.serialNo].filter(Boolean).join(" · ");
}

function shelfLabel(item: CounterItem, pickup = false) {
  if (item.shelves.length !== 1) return item.partId;
  const [shelf] = item.shelves;
  return [itemCode(item.partId, shelf.lotId, shelf.serialNo), pickup && shelf.plant,
    shelf.storageLocation].filter(Boolean).join(" · ");
}

interface Props {
  rows: BasketRow[];
  currency: string;
  pickup: boolean;
  holding: boolean;
  canEditPrice?: boolean;
  onAdd?: (plant: string) => void;
  onChange: (rows: BasketRow[]) => void;
}

export function CounterBasket({ rows, currency, pickup, holding, canEditPrice = true, onAdd, onChange }: Props) {
  const first = rows[0];
  const plant = first.location && first.item.shelves[Number(first.location)]?.plant;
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
            <div className="cell-muted">{shelfLabel(item, pickup)}</div>
          </div>
          {rows.length > 1 && <button type="button" className="btn-link" aria-label={"Remove " + item.name}
            onClick={() => onChange(rows.filter(r => r !== row))}>Remove</button>}
        </div>
        {item.shelves.length > 1 && <label className="field">{pickup ? "Pick up from" : holding ? "Stock location" : "Sell from"}
          <select className="select" required value={location} onChange={e => change({ location: e.target.value, quantity: pickup ? quantity : "1" })}>
            <option value="">Choose a location or lot</option>
            {item.shelves.map((s, i) => <option value={i} key={i}
              disabled={rows.length > 1 && s.plant !== (index ? plant : rows[1].item.shelves[0].plant)}>
              {locationName(s, pickup || plants)} · {availability(s.available, item.unit)} available
            </option>)}
          </select>
        </label>}
        {pickup ? <div className="stock-entry-row">
          <span>{quantity} {item.unit} × {formatMoney(price, currency)}</span>
          <strong className="money">{subtotal ? formatMoney(subtotal, currency) : "—"}</strong>
        </div> : <div className="stock-entry-pair">
          <label className="field">Quantity ({item.unit})
            <input className="input" required inputMode={countedUnit(item.unit) ? "numeric" : "decimal"} value={quantity}
              readOnly={!!shelf?.serialNo} onChange={e => change({quantity: e.target.value})} />
          </label>
          <label className="field">Unit price ({priceUnit(currency, item.unit)})
            <input className="input" required inputMode="decimal" value={price}
              readOnly={!canEditPrice && !!item.price && Number(item.price) > 0}
              title={!canEditPrice && !!item.price && Number(item.price) > 0 ? "Manager approval required to override catalog price" : undefined}
              onChange={e => change({unit_price: e.target.value})} />
          </label>
        </div>}
        {warning ? <p role="alert">{warning}</p> : !pickup && shelf && (
          <div className="stock-entry-row">
            <span className="cell-muted">{availability(shelf.available, item.unit)} available for sale</span>
            <span style={{ display: "inline-flex", alignItems: "center", gap: 10 }}>
              {!holding && (
                <label className="cell-muted" style={{ display: "inline-flex", alignItems: "center", gap: 5, cursor: "pointer" }}>
                  <input
                    type="checkbox"
                    checked={row.taxable}
                    aria-label={"Taxable " + item.name}
                    onChange={e => change({ taxable: e.target.checked })}
                  />
                  <span>{row.taxable ? "Taxable" : "Tax-exempt"}</span>
                </label>
              )}
              {rows.length > 1 && subtotal && <strong className="money">{formatMoney(subtotal, currency)}</strong>}
            </span>
          </div>
        )}
      </div>;
    })}
    {onAdd && !pickup && !holding && plant && (
      <button type="button" className="btn-link basket-add" onClick={() => onAdd(plant)}>Add another item</button>
    )}
  </>;
}

export function CounterItemChoices({ items, currency, onPick }: {
  items: CounterItem[]; currency: string; onPick: (item: CounterItem) => void;
}) {
  if (!items.length) return <div role="status">No matching items available here.</div>;
  return <div className="stock-credit-results">
    {items.map(item => <button className="stock-credit-option" type="button" key={item.partId}
      onClick={() => onPick(item)}>
      <span>{item.name}</span>
      <strong>{item.price ? priceUnit(formatMoney(item.price, currency), item.unit) : "Set price"}</strong>
      <span className="cell-muted">{shelfLabel(item)}
        {item.shelves.length > 1 && " · " + [...new Set(item.shelves.map(s => s.storageLocation))].join(", ")}</span>
    </button>)}
  </div>;
}

export function AddCounterItem({ rows, currency, plant, find, onPick, onCancel }: {
  rows: BasketRow[]; currency: string; plant: string;
  find: (search: string, plant: string, exclude: Set<string>) => CounterItem[];
  onPick: (item: CounterItem) => void; onCancel: () => void;
}) {
  const [search, setSearch] = useState("");
  const items = find(search, plant, new Set(rows.map(row => row.item.partId)));
  return <div className="stock-entry">
    <label className="field">Add another item
      <input className="input" autoFocus type="search" autoComplete="off" value={search}
        placeholder="Item or location" onChange={e => setSearch(e.target.value)} />
    </label>
    <CounterItemChoices items={items} currency={currency} onPick={onPick} />
    <button type="button" className="btn" onClick={onCancel}>Cancel</button>
    <div className="cell-muted">
      <strong>In basket</strong>
      {rows.map(({ item, quantity }) => <div key={item.partId}>
        {quantity ? itemQuantity(quantity, item.unit) : "—"} × {item.name} · {item.partId}
      </div>)}
    </div>
  </div>;
}
