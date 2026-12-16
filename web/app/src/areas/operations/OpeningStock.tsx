import { useMemo, useRef, useState } from "react";
import { useQueryClient } from "@tanstack/react-query";
import { ArrowLeft, FileSpreadsheet, Upload } from "lucide-react";
import { bomcadApi, formatApiError } from "../../api/client";
import { DrawerModal } from "../../components/DrawerModal";
import { inBrowserSample } from "../../lib/browserSample";
import { sampleCompanies } from "../../lib/studios";
import { countOf, formatMoney, todayIsoDate, triggerBlobDownload } from "../../lib/format";
import { recordSampleMovement } from "./InventorySample";
import { columns, fields, readSheet, reviewSheet, sheetError, template, type Sheet } from "./stockSheet";
import "./OpeningStock.css";

interface Props {
  tenant: string;
  company: string;
  currency: string;
  plants: string[];
  plantNames: Map<string, string>;
  initialPlant: string;
  ids: ReadonlySet<string>;
  onClose: () => void;
  onSaved: (count: number, amount: string, plant: string) => void;
}

const pageSize = 25;
const example = template + "0012,Amber rear light,4,13.50,Wall,ea,24\r\nAV-26,26 inch tube,2,4.25,Front,ea,11.50";

export function OpeningStock({ tenant, company, currency, plants, plantNames, initialPlant, ids, onClose, onSaved }: Props) {
  const client = useQueryClient();
  const input = useRef<HTMLInputElement>(null);
  const [text, setText] = useState("");
  const [sheet, setSheet] = useState<Sheet>();
  const [editing, setEditing] = useState(true);
  const [location, setLocation] = useState("");
  const [plant, setPlant] = useState(initialPlant);
  const [date, setDate] = useState(todayIsoDate);
  const [page, setPage] = useState(0);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const review = useMemo(() => !editing && sheet ? reviewSheet(sheet, ids, currency, location) : undefined, [sheet, ids, currency, location, editing]);
  const entries = review?.errors.length ? review.errors : review?.entries ?? [];
  const first = page * pageSize;
  const canSave = review && !busy && plant && date && !review.problem && !review.errors.length;
  const price = (n: string) => formatMoney(n, currency);
  const costs = useMemo(() => new Intl.NumberFormat("en-US", {
    style: "currency", currency, maximumFractionDigits: 6,
  }), [currency]);

  function preview(source: string) {
    setError("");
    setPage(0);
    try {
      const next = readSheet(source);
      if (sheet && next.headers.length === sheet.headers.length && next.headers.every((name, i) => sheet.headers[i] === name)) {
        next.mapping = sheet.mapping;
      }
      setSheet(next);
      setEditing(false);
    } catch (e) {
      setError((e as Error).message);
    }
  }

  async function chooseFile(file: File) {
    setBusy(true);
    try {
      const source = await file.text();
      if (source.includes("\0") || source.includes("\uFFFD")) {
        setError("Save your spreadsheet as CSV UTF-8 or paste the cells here.");
        return;
      }
      setText(source);
      preview(source);
    } catch {
      setError("Couldn’t read this file. Try pasting the cells.");
    } finally {
      setBusy(false);
    }
  }

  async function save() {
    if (!canSave || !review || !sheet) return;
    setError("");
    setBusy(true);
    try {
      if (inBrowserSample) {
        recordSampleMovement(client, review.entries.map(({ item, value }) => ({
          tenant, company, currency, name: item.name, part: item.part_id, plant,
          location: item.storage_location, lot: "", unit: item.unit, price: item.unit_cost, difference: item.qty,
          reason: "Opening stock at " + item.storage_location, opening: true, date, value,
          newItem: { id: item.part_id, company, sku: item.part_id, name: item.name, base_unit: item.unit,
            kind: "purchased" as const, standard_unit_cost_6dp: item.unit_cost, default_sell_price: item.sell_price ?? "0" },
        })));
        onSaved(review.entries.length, review.total, plant);
      } else {
        const result = await bomcadApi.postOpeningStock(tenant, {
          company, plant, posting_date: date, rows: review.entries.map(({ item }) => item),
        });
        onSaved(result.items, result.total_value, plant);
      }
    } catch (e) {
      setError(sheetError(formatApiError(e).message, sheet));
    } finally {
      setBusy(false);
    }
  }

  const cancel = () => { if (!busy) onClose(); };
  const footer = <div className="opening-actions">
    {!editing ? <button className="btn" disabled={busy} onClick={() => { setEditing(true); setError(""); }}>
      <ArrowLeft size={14} />Edit rows
    </button> : <button className="btn" disabled={busy} onClick={cancel}>Cancel</button>}
    {!editing && sheet ? <button className="btn btn-primary" disabled={!canSave} onClick={() => void save()}>
      {busy ? "Saving…" : "Add " + countOf(sheet.rows.length, "item")}
    </button> : <button className="btn btn-primary" disabled={busy || !text.trim()} onClick={() => preview(text)}>
      Review stock
    </button>}
  </div>;
  const onePlant = plants.length === 1;
  const needsLocation = sheet && (sheet.mapping.storage_location === undefined ||
    sheet.rows.some(row => !row[sheet.mapping.storage_location!]));
  return <DrawerModal open title="Import opening stock" width={!editing ? "xl" : "md"} footer={footer}
    subtitle={[company, onePlant && (plantNames.get(plant) || plant), currency].filter(Boolean).join(" · ")}
    testId="opening-stock" onClose={cancel}>
    <div className="opening-sheet">
      {error && <div role="alert">{error}</div>}
      {sheet && review ? <>
        <div className="opening-controls">
          {!onePlant && <label className="field">Plant
            <select className="select" disabled={busy} value={plant} onChange={e => setPlant(e.target.value)}>
              {!plant && <option value="">Choose a plant</option>}
              {plants.map(id => <option key={id} value={id}>{plantNames.get(id) || id}</option>)}
            </select>
          </label>}
          <label className="field">Opening date
            <input className="input" type="date" disabled={busy} value={date} onChange={e => setDate(e.target.value)} />
          </label>
          {needsLocation && <label className="field">{sheet.mapping.storage_location === undefined ? "Location for all items" : "Location for blank cells"}
            <input className="input" disabled={busy} value={location} placeholder="Shelf or bin"
              onChange={e => { setLocation(e.target.value); setPage(0); }} />
          </label>}
        </div>
        <details open={review.problem ? true : undefined}>
          <summary>Match columns</summary>
          <div className="opening-controls">
            {columns.map(field => <label className="field" key={field}>{fields[field]}
              <select className="select" disabled={busy} value={sheet.mapping[field] ?? ""}
                onChange={e => {
                  setPage(0);
                  setSheet({ ...sheet, mapping: { ...sheet.mapping, [field]: e.target.value === "" ? undefined : Number(e.target.value) } });
                }}>
                <option value="">{field === "storage_location" ? "One location" : field === "unit" ? "Each" :
                  field === "sell_price" ? "No selling price" : "Choose a column"}</option>
                {sheet.headers.map((title, i) => <option key={i} value={i}>{title || "Column " + (i + 1)} · {sheet.rows[0][i]}</option>)}
              </select>
            </label>)}
          </div>
        </details>
        {review.problem ? <div role="alert">{review.problem}</div> : <>
          {review.errors.length ? <div role="alert">
            Check {countOf(review.errors.length, "row")} before adding any items. Only those rows are shown.
          </div> : <div className="opening-value" role="status">
            <div><strong>{countOf(entries.length, "new item")}</strong><span>Purchased stock on hand</span></div>
            <div><strong>{price(review.total)}</strong><span>Inventory and opening equity</span></div>
          </div>}
          <table aria-label="Opening stock review">
            <thead><tr><th>Row</th><th>Item</th><th>Location</th><th>Quantity</th><th>Unit cost</th><th>Sell for</th><th>Value</th></tr></thead>
            <tbody>{entries.slice(first, first + pageSize).map(({ item, number, value, issue }) =>
              <tr key={number}>
                <td data-label="Row">{number}</td>
                <td data-label="Item"><strong>{item.name}</strong><span>{item.part_id}</span>{issue && <b>{issue}</b>}</td>
                <td data-label="Location">{item.storage_location || "—"}</td>
                <td data-label="Quantity">{item.qty} {item.unit}</td>
                <td data-label="Unit cost">{issue ? item.unit_cost || "—" : costs.format(Number(item.unit_cost))}</td>
                <td data-label="Sell for">{item.sell_price && !issue ? price(item.sell_price) : item.sell_price || "—"}</td>
                <td data-label="Value">{issue ? "—" : price(value)}</td>
              </tr>)}</tbody>
          </table>
          {entries.length > pageSize && <div className="opening-actions">
            <button className="btn" disabled={!page} onClick={() => setPage(page - 1)}>Previous</button>
            {first + 1}–{Math.min(first + pageSize, entries.length)} of {entries.length}
            <button className="btn" disabled={first + pageSize >= entries.length} onClick={() => setPage(page + 1)}>Next</button>
          </div>}
        </>}
      </> : <>
        {inBrowserSample && tenant === sampleCompanies.smb_general.slug && !ids.has("0012") && !ids.has("av-26") && !text.trim() && (
          <div className="opening-value">
            <div><strong>Try two items</strong><span>Four lights and two tubes</span></div>
            <button className="btn" disabled={busy} onClick={() => {
              setText(example);
              preview(example);
            }}>Review example</button>
          </div>
        )}
        <p>{inBrowserSample ? "Your sheet stays in this tab. Reloading clears the sample." : "Start with the items you already own."} Include a part number, item name, quantity and unit cost for each new item.</p>
        <div className="opening-actions">
          <button className="btn" disabled={busy} onClick={() => input.current?.click()}><Upload size={14} />Choose CSV or TSV</button>
          <input type="file" ref={input} hidden accept=".csv,.tsv,text/csv,text/tab-separated-values" onChange={e => {
            const file = e.target.files?.[0];
            e.target.value = "";
            if (file) void chooseFile(file);
          }} />
          <button className="btn-link" onClick={() => triggerBlobDownload(new Blob([template], { type: "text/csv" }), "opening-stock.csv")}>
            <FileSpreadsheet size={15} />Download template
          </button>
        </div>
        <label className="field">Or paste cells with column headings
          <textarea rows={9} className="input" value={text} disabled={busy} spellCheck={false}
            placeholder={"SKU,Item,Qty,Cost,Shelf\nB-12,Bell,3,4.75,Front"}
            onChange={e => { setText(e.target.value); setError(""); }} />
        </label>
      </>}
    </div>
  </DrawerModal>;
}
