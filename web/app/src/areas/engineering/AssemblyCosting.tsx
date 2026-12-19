import { useRef, useState } from "react";
import { Download, FileSpreadsheet } from "lucide-react";
import { saveFile } from "../../kept/save";
import { formatMoney } from "../../lib/format";
import { readTable, readTableFile, spreadsheetFiles, tableText, type Table } from "../../lib/table/table";
import {
  assemblyPlan, assemblySheet, buyList, columns, fields, numericValue, starterAssemblySheet, starterKitName,
  type AssemblySheet,
} from "./assemblySheet";
import "../operations/OpeningStock.css";
import "./assemblyCosting.css";

const unitPrice = new Intl.NumberFormat("en-US", { style: "currency", currency: "USD", maximumFractionDigits: 6 });
const quickBatches = ["1", "10", "24", "50"] as const;

function stockBasis({ mapping, headers, protectReserved }: AssemblySheet) {
  const { stock, onHand, reserved } = mapping;
  if (stock !== undefined) return "Stock from " + headers[stock];
  if (onHand === undefined) return "No stock count";
  if (reserved === undefined) return headers[onHand] + " · No reservations deducted";
  return protectReserved === false
    ? headers[onHand] + " · Reserved stock included"
    : headers[onHand] + " − " + headers[reserved];
}

export function AssemblyCosting() {
  const input = useRef<HTMLInputElement>(null);
  const [source, setSource] = useState<{ file: File; table: Table }>();
  const [sheet, setSheet] = useState<AssemblySheet | undefined>(() => starterAssemblySheet());
  const [starter, setStarter] = useState(true);
  const [text, setText] = useState<string>();
  const [qtyEdits, setQtyEdits] = useState<Record<number, string>>({});
  const [busy, setBusy] = useState(false);
  const [matching, setMatching] = useState(false);
  const [error, setError] = useState("");
  const plan = sheet && text === undefined ? assemblyPlan(sheet) : undefined;
  const result = plan?.result;
  const hasReservedToggle = Boolean(
    sheet && sheet.mapping.stock === undefined && sheet.mapping.onHand !== undefined && sheet.mapping.reserved !== undefined,
  );

  async function open(file: File, tab?: string) {
    setBusy(true);
    setMatching(false);
    setStarter(false);
    setQtyEdits({});
    if (!tab) setSource(undefined);
    setSheet(undefined);
    setText(undefined);
    setError("");
    try {
      const table = await readTableFile(file, tab);
      setSource({ file, table });
      setSheet(assemblySheet(table));
    } catch (issue) {
      setError((issue as Error).message);
    } finally {
      setBusy(false);
    }
  }

  function loadStarter() {
    setSource(undefined);
    setSheet(starterAssemblySheet());
    setStarter(true);
    setQtyEdits({});
    setMatching(false);
    setText(undefined);
    setError("");
  }

  function preview() {
    try {
      const next = assemblySheet(readTable(text ?? ""));
      if (sheet) {
        next.build = sheet.build;
        next.protectReserved = sheet.protectReserved;
        if (sheet.headers.length === next.headers.length && sheet.headers.every((h, i) => h === next.headers[i])) next.mapping = sheet.mapping;
      }
      setSheet(next);
      setQtyEdits({});
      setMatching(false);
      setText(undefined);
      setError("");
    } catch (issue) {
      setError((issue as Error).message);
    }
  }

  function updateRowQty(rowIndex: number, raw: string) {
    setQtyEdits(current => ({ ...current, [rowIndex]: raw }));
    if (!sheet || sheet.mapping.qty === undefined || raw.includes(",")) return;
    const parsed = numericValue(raw, 4);
    if (!parsed || parsed <= 0) return;
    const col = sheet.mapping.qty;
    setSheet({
      ...sheet,
      rows: sheet.rows.map((row, index) => (index === rowIndex ? row.map((cell, c) => (c === col ? raw.trim() : cell)) : row)),
    });
  }

  function clearRowQtyEdit(rowIndex: number) {
    setQtyEdits(current => {
      if (!(rowIndex in current)) return current;
      const next = { ...current };
      delete next[rowIndex];
      return next;
    });
  }

  function save() {
    if (!result) return;
    const name = source?.file.name.replace(/( - buy list for \d+)?\.[^.]+$/, "") || (starter ? starterKitName : "Assembly");
    void saveFile(new Blob([buyList(result)], { type: "text/csv" }), name + " - buy list for " + result.size + ".csv");
  }

  return <section className="opening-sheet assembly-costing" aria-label="Your bill of materials">
    <div className="assembly-actions">
      <button type="button" className={starter || !sheet ? "btn btn-primary" : "btn"} disabled={busy} onClick={() => input.current?.click()}>
        <FileSpreadsheet size={16} />{busy ? "Opening…" : source ? "Open another file" : "Open Excel or CSV"}
      </button>
      <input type="file" hidden aria-label="Open Excel or CSV" accept={spreadsheetFiles} ref={input} onChange={event => {
        const file = event.target.files?.[0];
        event.target.value = "";
        if (file) void open(file);
      }} />
      {source ? <span>{source.file.name}</span> : starter && <span className="assembly-kit-label">Starter kit · {starterKitName}</span>}
      {source?.table.sheets && source.table.sheets.length > 1 && <label className="field">Sheet
        <select className="select" disabled={busy} value={source.table.sheet} onChange={event => void open(source.file, event.target.value)}>
          {source.table.sheets.map(tab => <option key={tab}>{tab}</option>)}
        </select>
      </label>}
      {text === undefined && !plan?.formula && <button type="button" className="btn-link" disabled={busy} onClick={() => {
        setError("");
        setText(sheet ? tableText({ rows: [sheet.headers, ...sheet.rows], numbers: [1, ...sheet.numbers] }) : "");
      }}>{sheet ? "Edit parts" : "Paste rows"}</button>}
      {!starter && <button type="button" className="btn-link" disabled={busy} onClick={loadStarter}>Use starter kit</button>}
    </div>
    {!sheet && !error && <p>Open a parts list with quantities and stock counts — unit costs are optional.</p>}
    {text !== undefined && <>
      <label className="field">Parts with column headings
        <textarea className="input" rows={6} value={text} spellCheck={false} autoFocus
          placeholder={"Part number,Qty per unit,On hand,Reserved,Unit cost\nENC-07,1,38,6,16.20"}
          onChange={event => setText(event.target.value)}/>
      </label>
      <div className="assembly-actions">
        <button type="button" className="btn btn-primary" disabled={!text.trim() || busy} onClick={preview}>Check batch</button>
        <button type="button" className="btn" onClick={() => { setText(undefined); setError(""); }}>Cancel</button>
      </div>
    </>}
    {error && <p role="alert">{error}</p>}
    {sheet && plan && <>
      {sheet.rows.length > 0 && <details open={matching || plan.match} onToggle={event => setMatching(event.currentTarget.open)}>
        <summary>Match columns <span>{stockBasis(sheet)}</span></summary>
        {plan.match && <p role="alert">{plan.error}</p>}
        <div className="opening-controls">
          {columns.map(column => <label className="field" key={column}>{fields[column]}
            <select className="select" value={sheet.mapping[column] ?? ""} onChange={event => {
              const value = event.target.value;
              setQtyEdits({});
              setSheet({ ...sheet, confirmed: false, mapping: { ...sheet.mapping, [column]: value === "" ? undefined : Number(value) } });
            }}>
              <option value="">{column === "stock" ? "Use counts below" : column === "unit" ? "Each" : column === "name" ? "Part only" : column === "price" && !sheet.ambiguous.includes("price") ? "Not supplied (quantities only)" : ["part", "qty"].includes(column) || sheet.ambiguous.includes(column) ? "Choose a column" : "Not supplied"}</option>
              {sheet.headers.map((title, i) => <option key={i} value={i}>{i + 1} · {title} · {sheet.rows[0][i]}</option>)}
            </select>
          </label>)}
        </div>
      </details>}
      {plan.formula && <div className="assembly-actions">
        <p role="alert">Excel formulas may be out of date. {plan.formula} shows {plan.value}. Recalculate and save in Excel, or use the saved values for this sheet.</p>
        <button type="button" className="btn" onClick={() => setSheet({ ...sheet, confirmed: true })}>Use saved formula values</button>
      </div>}
      <div className="assembly-controls">
        <div className="assembly-batch">
          <label className="field">Batch size
            <input className="input" inputMode="numeric" value={sheet.build}
              onChange={event => setSheet({ ...sheet, build: event.target.value })}/>
          </label>
          <div className="assembly-presets" role="group" aria-label="Preset quantities">
            {quickBatches.map(size => <button key={size} type="button"
              className={"assembly-preset" + (sheet.build.trim() === size ? " is-active" : "")}
              aria-pressed={sheet.build.trim() === size}
              onClick={() => setSheet({ ...sheet, build: size })}>{size}</button>)}
          </div>
        </div>
        {hasReservedToggle && <label className="assembly-toggle">
          <input type="checkbox" checked={sheet.protectReserved !== false}
            onChange={event => setSheet({ ...sheet, protectReserved: event.target.checked })} />
          <span>Protect reserved stock</span>
        </label>}
      </div>
      {result && <div className="assembly-totals">
        <div role="status">
          {result.hasPrice && result.materials !== null ? <>
            <div>Materials<strong>{formatMoney(result.materials)}</strong></div>
            <div>Per unit<strong>{formatMoney(result.materials / result.size)}</strong></div>
            <div>Cost to buy<strong>{result.purchase === null ? "Check stock" : formatMoney(result.purchase)}</strong></div>
            <div>Parts short<strong>{result.shortCount === 0 && result.purchase !== null ? "None" : `${result.shortCount} of ${result.lines.length}`}</strong></div>
          </> : <>
            <div>Parts short<strong>{result.shortCount === 0 && result.unitsToBuy !== null ? "None" : `${result.shortCount} of ${result.lines.length}`}</strong></div>
            <div>Can build now<strong>{result.canBuild === null ? "Check stock" : result.canBuild}</strong></div>
            <div>Units to buy<strong>{result.unitsToBuy === null ? "Check stock" : result.unitsToBuy}</strong></div>
          </>}
        </div>
        <button type="button" className="btn btn-primary" disabled={busy} onClick={save}><Download size={16}/>Save buy list</button>
      </div>}
      {plan.error && !plan.match && <p role="alert">{plan.error}</p>}
      {result && <table aria-label="Parts for this batch">
        <thead><tr><th>Part</th><th>Required</th><th>Available</th><th>Buy</th></tr></thead>
        <tbody>{result.lines.map(line => {
          const editableQty = line.sourceRow !== undefined && sheet.mapping.qty !== undefined;
          const qtyValue = editableQty ? (qtyEdits[line.sourceRow!] ?? sheet.rows[line.sourceRow!][sheet.mapping.qty!] ?? "") : "";
          const short = Boolean(line.stock && line.moqRoundedOrderQty > 0);
          return <tr key={line.key} className={short ? "assembly-row-short" : undefined}>
            <td><strong>{line.id}</strong>{line.name !== line.id && <span>{line.name}</span>}
              <span className="assembly-part-rate">
                {editableQty ? <>
                  <input className="assembly-qty-input" inputMode="decimal" aria-label={`Qty per unit for ${line.id}`}
                    value={qtyValue}
                    onChange={event => updateRowQty(line.sourceRow!, event.target.value)}
                    onBlur={() => clearRowQtyEdit(line.sourceRow!)} />
                  {" "}{line.unit}{line.unitCost !== null ? ` × ${unitPrice.format(line.unitCost)}` : " per unit"}
                </> : <>{line.qtyPerAssembly} {line.unit}{line.unitCost !== null ? ` × ${unitPrice.format(line.unitCost)}` : " per unit"}</>}
              </span>
              {Number(line.minimum) > 0 && <span>Minimum order {line.minimum}</span>}
              {Number(line.multiple) > 0 && <span>Order in multiples of {line.multiple}</span>}
              {line.available === undefined && line.onHand !== undefined && line.reserved !== undefined &&
                <span>{result.protectReserved ? `${line.onHand} on hand − ${line.reserved} reserved`
                  : `${line.onHand} on hand (${line.reserved} reserved included)`}</span>}</td>
            <td>{line.requiredQty}</td><td>{line.stock ? line.usableQty : "Unknown"}</td>
            <td><strong>{line.stock ? line.moqRoundedOrderQty : "Check stock"}</strong>
              {line.stock && line.moqRoundedOrderQty > 0 && line.buyCost !== null && <span>{formatMoney(line.buyCost)}</span>}</td>
          </tr>;
        })}</tbody>
      </table>}
    </>}
  </section>;
}
