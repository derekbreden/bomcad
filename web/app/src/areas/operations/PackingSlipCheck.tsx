import { useRef, useState } from "react";
import { Copy, Download, FileSpreadsheet } from "lucide-react";
import { saveFile } from "../../kept/save";
import { countOf } from "../../lib/format";
import { readTable, readTableFile, spreadsheetFiles, tableText, type Table } from "../../lib/table/table";
import { checkSheet, columns, deliveryOutput, deliverySheet, quantities, receiptColumns, type DeliverySheet } from "./deliverySheet";
import { stockQty } from "./planningStock";
import "./OpeningStock.css";
import "./packingSlipCheck.css";

function summary({ entries, errors }: ReturnType<typeof checkSheet>) {
  if (errors.length) return "Check " + countOf(errors.length, "row");
  const differences = entries.filter(({ result }) => result?.short || result?.extra);
  if (!differences.length) return countOf(entries.length, "SKU") + (entries.length === 1 ? " matches" : " match") + " the slip";
  if (differences.length === 1) {
    const { sku, result } = differences[0];
    return sku + " · " + (result!.short ? stockQty(result!.short) + " short" : stockQty(result!.extra) + " extra");
  }
  const short = differences.filter(({ result }) => result?.short).length;
  const extra = differences.length - short;
  return [short && countOf(short, "SKU") + " short", extra && countOf(extra, "SKU") + " with extras"].filter(Boolean).join(" · ");
}

export function PackingSlipCheck() {
  const input = useRef<HTMLInputElement>(null);
  const [source, setSource] = useState<{ file: File; table: Table }>();
  const [sheet, setSheet] = useState<DeliverySheet>();
  const [text, setText] = useState<string>();
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const [copy, setCopy] = useState("");
  const review = sheet && checkSheet(sheet);
  const ready = review && !review.problem && !review.errors.length;
  const name = source?.file.name ?? "Pasted rows";

  function preview() {
    try {
      const next = deliverySheet(readTable(text ?? ""));
      if (sheet && sheet.headers.length === next.headers.length && sheet.headers.every((title, i) => next.headers[i] === title)) {
        next.mapping = sheet.mapping;
      }
      setSheet(next);
      setText(undefined);
      setError("");
      setCopy("");
    } catch (issue) {
      setError((issue as Error).message);
    }
  }

  async function open(file: File, tab?: string) {
    setBusy(true);
    setSheet(undefined);
    setText(undefined);
    setSource(undefined);
    setError("");
    try {
      const table = await readTableFile(file, tab);
      setSource({ file, table });
      setSheet(deliverySheet(table));
      setCopy("");
    } catch (issue) {
      setError((issue as Error).message);
    } finally {
      setBusy(false);
    }
  }

  function edit() {
    setError("");
    if (!sheet) setSource(undefined);
    setText(sheet ? tableText({ rows: [sheet.headers, ...sheet.rows], numbers: [1, ...sheet.numbers] }) : "");
  }

  async function output(kind: "csv" | "copy") {
    const data = sheet && deliveryOutput(sheet);
    if (!data) return;
    if (kind === "csv") {
      const stem = source?.file.name.replace(/( - checked)?\.[^.]+$/, "") ?? "Delivery";
      await saveFile(new Blob([data.csv], { type: "text/csv" }), stem + " - checked.csv");
    } else {
      try {
        await navigator.clipboard.writeText(data.shelf);
        setCopy("Shelf counts copied in sheet order. Paste into the first item’s cell.");
      } catch {
        setCopy("Couldn’t copy. Download the CSV for the shelf counts.");
      }
    }
  }

  return <section className="opening-sheet receiving-sheet">
    <div className="receiving-actions">
      <button type="button" className={sheet ? "btn" : "btn btn-primary"} disabled={busy} onClick={() => input.current?.click()}>
        <FileSpreadsheet size={16} />{busy ? "Opening…" : sheet ? "Open another sheet" : "Open CSV or Excel on this device"}
      </button>
      <input type="file" hidden aria-label="Open CSV or Excel on this device" accept={spreadsheetFiles} ref={input} onChange={event => {
        const file = event.target.files?.[0];
        event.target.value = "";
        if (file) void open(file);
      }} />
      {text === undefined && <button type="button" className="btn-link" disabled={busy} onClick={edit}>
        {sheet ? "Edit rows" : "Paste from a sheet"}
      </button>}
      {(source || sheet) && <span>{name}</span>}
      {source?.table.sheets && source.table.sheets.length > 1 && <label className="field">Sheet
        <select className="select" value={source.table.sheet} onChange={event => void open(source.file, event.target.value)}>
          {source.table.sheets.map(tab => <option key={tab}>{tab}</option>)}
        </select>
      </label>}
    </div>
    {(!sheet || text !== undefined) && <p>Use one row per SKU with whole counts for stock before delivery, the packing slip and what came in the box.</p>}
    {text !== undefined && <>
      <label className="field">Rows with column headings
        <textarea className="input" rows={6} value={text} spellCheck={false} autoFocus
          placeholder={"Item,SKU,On hand,On slip,In box\nRear light,L-12,3,6,5"}
          onChange={event => { setText(event.target.value); setError(""); }}/>
      </label>
      <div className="receiving-actions">
        <button type="button" className="btn btn-primary" disabled={!text.trim()} onClick={preview}>Check delivery</button>
        <button type="button" className="btn" onClick={() => { setText(undefined); setError(""); }}>Cancel</button>
      </div>
    </>}
    {error && <p role="alert">{error}</p>}
    {sheet && review && text === undefined && <>
      <details open={review.problem ? true : undefined}>
        <summary>Match columns</summary>
        <div className="opening-controls">
          {columns.map(column => <label className="field" key={column}>{receiptColumns[column]}
            <select className="select" value={sheet.mapping[column] ?? ""} onChange={event => {
              const value = event.target.value;
              setSheet({ ...sheet, mapping: { ...sheet.mapping, [column]: value === "" ? undefined : Number(value) } });
              setCopy("");
            }}>
              <option value="">{column === "item" ? "SKU only" : "Choose a column"}</option>
              {sheet.headers.map((title, i) => <option key={i} value={i}>{i + 1} · {title} · {sheet.rows[0][i]}</option>)}
            </select>
          </label>)}
        </div>
      </details>
      {review.problem ? <p role="alert">{review.problem}</p> : <>
        <h2 role="status">{summary(review)}</h2>
        <table aria-label="Delivery by SKU">
          <thead><tr><th>Item</th>{quantities.map(column => <th key={column}>{receiptColumns[column]}</th>)}
            <th>Difference</th><th>On shelf now</th></tr></thead>
          <tbody>{review.entries.map(({ row, number, index, item, sku, invalid, issue, result }) => <tr key={number}>
            <td data-label="Item"><strong>{item || sku || "—"}</strong><span>{item && sku && sku + " · "}Row {number}</span>
              {issue && <b>{issue}</b>}</td>
            {quantities.map(column => {
              const at = sheet.mapping[column]!;
              const label = receiptColumns[column];
              return <td key={column} data-label={label}>
                <input className="input" inputMode="numeric" aria-label={label + " for " + (sku || "row " + number)}
                  value={row[at] ?? ""} aria-invalid={invalid === column} onChange={event => {
                    const rows = [...sheet.rows];
                    rows[index] = [...row];
                    rows[index][at] = event.target.value;
                    setSheet({ ...sheet, rows });
                    setCopy("");
                  }}/>
              </td>;
            })}
            <td data-label="Difference">{!result ? "—" : result.short ? <b>{stockQty(result.short)} short</b>
              : result.extra ? <strong>{stockQty(result.extra)} extra</strong> : "Matches"}</td>
            <td data-label="On shelf now"><strong>{result ? stockQty(result.shelf) : "—"}</strong></td>
          </tr>)}</tbody>
        </table>
        <div className="receiving-actions">
          <button type="button" className="btn btn-primary" disabled={!ready} onClick={() => void output("csv")}>
            <Download size={15} /> Download checked CSV
          </button>
          <button type="button" className="btn" disabled={!ready} onClick={() => void output("copy")}>
            <Copy size={15} /> Copy shelf counts
          </button>
        </div>
        {copy && <p role="status">{copy}</p>}
      </>}
    </>}
  </section>;
}
