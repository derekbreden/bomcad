import { useEffect, useState } from "react";
import { readTableFile } from "../../../lib/table/table";
import { customerSheet, sheetFields, type CustomerSheet, type SheetField } from "./customerSheet";

const columns = Object.keys(sheetFields) as SheetField[];

interface Workbook {
  sheet: CustomerSheet;
  name?: string;
  names?: string[];
}

/** The same sheet, column choices and row numbers wherever someone opens their customer file. */
export function useCustomerSheet(file?: File, prices = false) {
  const [chosen, setChosen] = useState<{ file: File; name: string }>();
  const [read, setRead] = useState<Workbook>();
  const [error, setError] = useState("");
  const name = chosen?.file === file ? chosen?.name : undefined;
  useEffect(() => {
    let live = true;
    setRead(undefined);
    setError("");
    if (file) readTableFile(file, name).then(table => {
      if (live) setRead({ sheet: customerSheet(table), name: table.sheet, names: table.sheets });
    }).catch(problem => { if (live) setError(problem instanceof Error ? problem.message : "Couldn’t read this spreadsheet."); });
    return () => { live = false; };
  }, [file, name]);

  if (!file) return {};
  if (error) return { controls: <p className="gs-issue" role="alert">{error}</p> };
  if (!read) return { controls: <p className="tool-opening" role="status">Reading {file.name}…</p> };
  const { sheet } = read;
  const remap = (field: SheetField, column: string) => {
    setRead({ ...read, sheet: { ...sheet, mapping: { ...sheet.mapping, [field]: column === "" ? undefined : Number(column) } } });
  };
  const needsName = sheet.mapping.name === undefined && sheet.mapping.first === undefined && sheet.mapping.last === undefined;
  const controls = <>
    {read.names && read.names.length > 1 && <label className="sq-field gs-sheet-choice">Sheet
      <select className="select" value={read.name} onChange={event => setChosen({ file, name: event.target.value })}>
        {read.names.map(name => <option key={name}>{name}</option>)}
      </select>
    </label>}
    <details className="sq-inquiry gs-details" open={needsName || undefined}>
      <summary>Match columns</summary>
      <div className="gs-columns">
        {columns.filter(field => prices || field !== "price" && field !== "requested").map(field => <label className="sq-field" key={field}>{sheetFields[field]}
          <select className="select" value={sheet.mapping[field] ?? ""} onChange={event => remap(field, event.target.value)}>
            <option value="">{field === "price" ? "No price column" : "None"}</option>
            {sheet.headings.map((heading, column) => <option key={column} value={column}>
              {heading || `Column ${column + 1}`}{sheet.rows[0]?.[column] ? ` · ${sheet.rows[0][column]}` : ""}
            </option>)}
          </select>
        </label>)}
      </div>
    </details>
  </>;
  return { sheet, controls };
}
