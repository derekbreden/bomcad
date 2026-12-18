import { useState } from "react";
import { useQueryClient } from "@tanstack/react-query";
import { bomcadApi, formatApiError } from "../../api/client";
import { inBrowserSample } from "../../lib/browserSample";
import type { ItemKind } from "../../types/domain";
import { recordSampleMovement } from "./InventorySample";
import { DrawerModal } from "../../components/DrawerModal";
import { currencyMinorUnits, formatMoney, todayIsoDate } from "../../lib/format";
import { countedUnit, priceUnit, unitOptions } from "../../lib/stockUnits";
import { decimal, moneyString } from "../books/receiptAmounts";
import type { StockPositionRow } from "./InventoryRemnantsView";
import "./StockEntry.css";

export interface CountItem {
  partId: string;
  name: string;
  unit: string;
  unitCost: string;
  positions: StockPositionRow[];
}

interface CountProps {
  tenant: string;
  company: string;
  currency: string;
  plants: string[];
  plantNames: Map<string, string>;
  initialPlant: string;
  item?: CountItem;
  ids: ReadonlySet<string>;
  load: (plant: string, part: string) => Promise<StockPositionRow[]>;
  onClose?: () => void;
  onSaved: (part: string, name: string, location: string, qty: string, unit: string, changed: boolean) => void;
}

export function partNumber(name: string) {
  return name.toUpperCase().replace(/[^A-Z0-9]+/g, "-").slice(0, 40).replace(/^-|-$/g, "");
}

/** The code itself, or the first of code-2, code-3… that `taken` (given lowercase) does not claim. */
export function unused(base: string, taken: (code: string) => boolean) {
  let code = base;
  for (let n = 2; taken(code.toLowerCase()); n++) code = `${base}-${n}`;
  return code;
}

function positionName(row: StockPositionRow) {
  return [row.storageLocation, row.lotId && "Lot " + row.lotId, row.serialNo && "Serial " + row.serialNo].filter(Boolean).join(" · ");
}

export function countDifference(counted: string, onHand: string) {
  if (!/^\d+(?:\.\d{1,28})?$/.test(counted) || !/^-?\d+(?:\.\d{1,28})?$/.test(onHand)) return "";
  const digits = Math.max(...[counted, onHand].map((n) => n.split(".")[1]?.length ?? 0));
  const scaled = (n: string) => {
    const [whole, fraction = ""] = n.split(".");
    return BigInt(whole + fraction.padEnd(digits, "0"));
  };
  const difference = scaled(counted) - scaled(onHand);
  if (!digits) return difference.toString();
  const value = (difference < 0 ? -difference : difference).toString().padStart(digits + 1, "0");
  const tail = value.slice(-digits).replace(/0+$/, "");
  return (difference < 0 ? "-" : "") + value.slice(0, -digits) + (tail ? "." + tail : "");
}

function countable(positions: StockPositionRow[], plant: string) {
  return positions.filter((p) => p.plant === plant && p.bucket === "Unrestricted");
}

export function InventoryCount({ tenant, company, currency, item, ids, plants, plantNames, initialPlant, onClose, onSaved, load }: CountProps) {
  const client = useQueryClient();
  const [name, setName] = useState(item?.name ?? "");
  const [code, setCode] = useState<string>();
  const [unit, setUnit] = useState(item?.unit ?? "ea");
  const [kind, setKind] = useState<ItemKind>("purchased");
  const [count, setCount] = useState("");
  const [sellPrice, setSellPrice] = useState("");
  const [owned, setOwned] = useState(!item);
  const [plant, setPlant] = useState(initialPlant);
  const [positions, setPositions] = useState(item?.positions ?? []);
  const [selection, setSelection] = useState(() => {
    const rows = countable(positions, plant);
    if (!rows.length) return "new";
    return rows.length === 1 && !rows[0].lotId && !rows[0].serialNo ? rows[0].id : "";
  });
  const [place, setPlace] = useState("");
  const [lot, setLot] = useState("");
  const [cost, setCost] = useState<string>();
  const [created, setCreated] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const part = item?.partId ?? (code ?? partNumber(name)).trim();
  const locations = countable(positions, plant);
  const selected = locations.find((p) => p.id === selection);
  const location = selected?.storageLocation ?? place.trim();
  const lotId = selected ? selected.lotId : lot.trim();
  const serialNo = selected?.serialNo;
  const onHand = selected?.onHand ?? "0";
  const difference = countDifference(count.trim(), onHand);
  const gain = Number(difference) > 0;
  const price = cost ?? (item && Number(item.unitCost) > 0 ? item.unitCost : "");
  const creating = !item && !created;
  const opening = owned && selection === "new";
  const needsValue = !item || (gain && !(Number(selected?.unitCost) > 0));
  const duplicate = creating && ids.has(part.toLowerCase());
  const sameLocation = (p: StockPositionRow) => p.storageLocation.toLowerCase() === location.toLowerCase()
    && p.lotId.toLowerCase() === lotId.toLowerCase() && !p.serialNo;
  const conflict = selection === "new" && locations.some(sameLocation);
  const tooFew = selected && count && Number(count) < Number(selected.reserved);
  const excluded = positions.filter((p) => p.plant === plant && p.bucket !== "Unrestricted" && Number(p.onHand) > 0);
  const fractionalCount = !serialNo && countedUnit(unit) && /\.\d*[1-9]/.test(count);
  const digits = currencyMinorUnits(currency);
  const selling = decimal(sellPrice.trim() || "0", digits);
  const valid = !fractionalCount && selling !== null && !duplicate && !conflict && !tooFew && name.trim() && part && plant && location && selection && difference
    && (!needsValue || /^\d+(\.\d{1,6})?$/.test(price.trim()))
    && ((!!item && !opening) || gain) && (!serialNo || count === "0" || count === "1");

  const resetCount = (key: string) => {
    setSelection(key);
    setCount("");
    setCost(undefined);
    setPlace("");
    setLot("");
    setError("");
  };

  const balanceChanged = async () => {
    const latest = await load(plant, part);
    const fresh = countable(latest, plant);
    const current = selected
      ? fresh.find((p) => p.storageLocation === location && p.lotId === lotId && p.serialNo === serialNo)
      : fresh.find(sameLocation);
    if (current?.onHand === selected?.onHand && current?.reserved === selected?.reserved) return false;
    setPositions([...positions.filter((p) => p.plant !== plant), ...latest]);
    resetCount(current?.id ?? (fresh.length ? "" : "new"));
    setError("The stock changed while you were counting. Check the new balance and enter the count again.");
    return true;
  };

  const save = async () => {
    if (!valid || busy) return;
    setBusy(true);
    setError("");
    let catalogSaved = created;
    const newItem = creating ? {
      id: part, company, sku: part, name: name.trim(), base_unit: unit, kind,
      standard_unit_cost_6dp: price.trim(), default_sell_price: moneyString(selling, digits),
    } : undefined;
    const reason = opening ? `Opening stock at ${location}` : `Counted ${count.trim()} ${unit} at ${location} · previous balance ${onHand}`;
    try {
      if (inBrowserSample) {
        if (difference !== "0") recordSampleMovement(client, {
          tenant, company, currency, name: name.trim(), part, plant, location, lot: lotId, unit,
          price: needsValue ? price.trim() : selected?.unitCost ?? price.trim(),
          difference, reason, newItem, opening,
        });
      } else {
        if (await balanceChanged()) return;
        if (newItem) {
          await bomcadApi.createMaster(tenant, "items", newItem);
          catalogSaved = true;
          setCreated(true);
          await client.invalidateQueries({ queryKey: ["master", tenant, "items"], refetchType: "none" });
          await client.invalidateQueries({ queryKey: ["master-items-sales", tenant] });
        }
        if (difference !== "0") {
          await bomcadApi.postStockMovement(tenant, {
            movement_type: opening ? "561" : gain ? "701" : "702", company, plant, part_id: part, storage_location: location,
            lot_id: lotId || undefined, serial_no: serialNo || undefined, unit, qty: difference,
            expected_on_hand: onHand, expected_reserved: selected?.reserved ?? "0",
            unit_cost: needsValue && gain ? price.trim() : undefined, posting_date: todayIsoDate(),
            reference: opening ? "OPENING" : "COUNT", reason,
          });
        }
      }
      onSaved(part, name.trim(), location, count.trim(), unit, difference !== "0");
    } catch (err) {
      const failure = formatApiError(err);
      if (failure.status === 409 && (item || catalogSaved) && await balanceChanged().catch(() => false)) return;
      setError((catalogSaved ? "Item saved. Count unconfirmed. " : "") + failure.message);
    } finally {
      setBusy(false);
    }
  };

  const close = () => {
    if (busy) return;
    if (created) void client.invalidateQueries({ queryKey: ["master", tenant, "items"] });
    onClose?.();
  };
  const form = (
    <form className="stock-entry" onSubmit={(e) => { e.preventDefault(); void save(); }} data-testid="inventory-count">
      {!onClose && <h2>Count your first item</h2>}
      {item ? <div><strong>{item.name}</strong><div className="cell-muted">{part}</div></div> : (
        <fieldset className="stock-entry-pair" disabled={busy || created}>
          <label className="field">Item name
            <input className="input" value={name} onChange={(e) => setName(e.target.value)} placeholder="M8 hex bolts" required />
          </label>
          <label className="field">Part number
            <input className="input" value={code ?? partNumber(name)} onChange={(e) => setCode(e.target.value)} required placeholder="From item name" />
          </label>
        </fieldset>
      )}
      {duplicate && <p role="alert">That part number is already in the catalog. Count it from the shelf or choose another number.</p>}
      <fieldset disabled={busy}>
        {plants.length > 1 && <label className="field">Plant
          <select className="select" value={plant} onChange={(e) => {
            setPlant(e.target.value);
            if (item) resetCount(countable(positions, e.target.value).length ? "" : "new");
          }}>
            <option value="">Choose a plant</option>
            {plants.map((id) => <option key={id} value={id}>
              {plantNames.get(id) ? `${plantNames.get(id)} (${id})` : id}
            </option>)}
          </select>
        </label>}
        {excluded.length > 0 && <div className="cell-muted">
          Count unrestricted stock only. Excluded here · {excluded.map((p) => `${positionName(p)} (${p.onHand} ${p.unit})`).join(", ")}
        </div>}
        {locations.length > 0 && <label className="field">Count at
          <select className="select" value={selection} onChange={(e) => resetCount(e.target.value)}>
            <option value="">Choose a location or lot</option>
            {locations.map((p) => <option key={p.id} value={p.id}>{positionName(p)} · {p.onHand} {p.unit}</option>)}
            <option value="new">Another location or lot</option>
          </select>
        </label>}
        {selection === "new" && <label className="field">Location
          <input className="input" value={place} required onChange={(e) => setPlace(e.target.value)} placeholder="Garage · blue crate" />
        </label>}
        {selection === "new" && item && <label className="field">Lot number (if tracked)
          <input className="input" value={lot} onChange={(e) => setLot(e.target.value)} />
        </label>}
        {conflict && <p role="alert">Choose the existing location and lot above to count this stock.</p>}
        <div className="stock-entry-pair">
          <label className="field">{item ? `Quantity counted (${unit})` : "Quantity counted"}
            <input className="input" required inputMode="decimal" value={count} onChange={(e) => setCount(e.target.value)} disabled={!selection} />
          </label>
          {item ? <div className="count-previous">
            <span>On hand</span><strong>{selection ? `${onHand} ${unit}` : "—"}</strong>
          </div> : <label className="field">Unit
            <select className="select" value={unit} disabled={created} onChange={(e) => setUnit(e.target.value)}>
              {unitOptions.map(u => <option key={u.value} value={u.value}>{u.label}</option>)}
            </select>
          </label>}
        </div>
        {count && !difference && <p role="alert">Enter a nonnegative count in numbers.</p>}
        {difference && fractionalCount && <p role="alert">
          {item ? "Enter a whole quantity for this item." : "Enter a whole quantity or choose a unit of measure like yards or pounds."}
        </p>}
        {tooFew && <p role="alert">{selected.reserved} {unit} reserved. Review reservations before reducing this balance.</p>}
        {serialNo && count && count !== "0" && count !== "1" && <p role="alert">Count one or zero for this serial number.</p>}
        {selection === "new" && <label className="field">Why are you adding this stock?
          <select className="select" value={opening ? "owned" : "found"} onChange={e => setOwned(e.target.value === "owned")}>
            <option value="owned">Owned at the start</option>
            <option value="found">Extra stock found in a count</option>
          </select>
        </label>}
        {needsValue && <div className="stock-entry-pair">
          <label className="field">Unit cost ({priceUnit(currency, unit)})
            <input className="input" inputMode="decimal" value={price} required disabled={created} placeholder="Unit cost"
              onChange={(e) => setCost(e.target.value)} pattern="[0-9]+([.][0-9]{1,6})?" />
          </label>
          {!item && <div><label className="field">Selling price ({priceUnit(currency, unit)})
            <input className="input" inputMode="decimal" value={sellPrice} disabled={created} placeholder="Optional"
              onChange={(e) => setSellPrice(e.target.value)} aria-invalid={selling === null}
              aria-describedby={selling === null ? "selling-price-error" : undefined} />
          </label>
            {selling === null && <span role="alert" id="selling-price-error">{digits ? `Use up to ${digits} decimal places for ${currency}.` : `Use whole amounts for ${currency}.`}</span>}
          </div>}
          {!item && <label className="field">Item type
            <select className="select" disabled={created} value={kind} onChange={(e) => setKind(e.target.value as ItemKind)}>
              <option value="purchased">Purchased</option>
              <option value="manufactured">Manufactured</option>
            </select>
          </label>}
        </div>}
      </fieldset>
      {(opening || !item) && difference === "0" && <p role="alert">Enter the quantity you have on the shelf.</p>}
      {difference && !fractionalCount && selection && !conflict && ((!opening && item) || gain) && <div className="stock-entry-summary" aria-live="polite">
        <span>{opening ? "Opening inventory and equity" : "Change on shelf"}</span>
        <strong>{!opening ? difference === "0" ? "No change" : `${gain ? "+" : ""}${difference} ${unit}`
          : price && Number.isFinite(Number(price)) ? formatMoney(Number(difference) * Number(price), currency) : "—"}</strong>
      </div>}
      {error && <p role="alert">{error}</p>}
      <div className="stock-entry-actions">
        {onClose && <button type="button" className="btn" disabled={busy} onClick={close}>{created ? "Close" : "Cancel"}</button>}
        <button className="btn btn-primary" type="submit" disabled={busy || !valid} data-testid="save-inventory-count">
          {busy ? "Checking stock…" : creating ? "Add item and count" : difference === "0" ? "Check balance" : "Save count"}
        </button>
      </div>
    </form>
  );
  return onClose
    ? <DrawerModal open title={item ? "Count stock" : "Add an item"} width="sm" onClose={close}>{form}</DrawerModal>
    : <div className="card first-count">{form}</div>;
}
