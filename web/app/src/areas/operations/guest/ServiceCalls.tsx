import { useEffect, useMemo, useState } from "react";
import { Download, FileSpreadsheet, Printer } from "lucide-react";
import { useWorkDrop } from "../../../kept/useKeptWork";
import { countOf, formatShortDate, todayIsoDate, triggerBlobDownload, validDate } from "../../../lib/format";
import { postalLines } from "../../../lib/postalAddress";
import { spreadsheetFiles, tableCsv } from "../../../lib/table/table";
import { printLedgerTable } from "../../books/components/booksExportUtils";
import { callList, oneYearAgo, type ServiceCall } from "./callList";
import { customersFromRows, keepCustomers, keptCustomers, type KeptCustomer } from "./customerList";
import { sheetCustomer } from "./customerSheet";
import { useCustomerSheet } from "./useCustomerSheet";
import "../SalesQuotes.css";
import "./guestSales.css";
import "./serviceCalls.css";

const headings = ["Customer", "Phone", "Address", "Job", "Last visit"];
const addressOf = (customer: KeptCustomer) => postalLines(customer.address).join(", ");
const visitDate = (date: string) => validDate(date) ? formatShortDate(date, true) : date ? `Check “${date}”` : "No date";

function CallTable({ rows, label }: { rows: ServiceCall[]; label: string }) {
  return <table className="data-table stack-on-phone gs-calls" aria-label={label}>
    <thead><tr>{headings.map(title => <th scope="col" key={title}>{title}</th>)}</tr></thead>
    <tbody>{rows.map(({ customer, number, job, lastVisit }) => <tr key={customer.id}>
      <td className="lead-on-phone"><strong>{customer.name}</strong></td>
      <td className="inline-on-phone">{number
        ? <a className="btn-link" href={"tel:" + number}>{customer.phone}</a>
        : customer.phone ? `Check “${customer.phone}”` : "No phone"}</td>
      <td>{addressOf(customer)}</td>
      <td data-label="Job">{job || "—"}</td>
      <td data-label="Last visit">{visitDate(lastVisit)}</td>
    </tr>)}</tbody>
  </table>;
}

function Calls({ customers }: { customers: KeptCustomer[] }) {
  const [job, setJob] = useState("");
  const [place, setTown] = useState("");
  const [cutoff, setCutoff] = useState(oneYearAgo);
  const [printFailed, setPrintFailed] = useState(false);
  const { calls, check, town, towns } = useMemo(() => callList(customers, job, place, cutoff), [customers, job, place, cutoff]);
  const download = () => {
    const data = tableCsv([
      ["Customer", "Phone", "Street", "City", "State", "ZIP", "Job", "Last visit"],
      ...calls.map(({ customer, job, lastVisit }) => {
        const { street, city, state, postalCode } = customer.address;
        return [customer.name, customer.phone, street, city, state, postalCode, job, lastVisit];
      }),
    ]);
    triggerBlobDownload(new Blob([data], { type: "text/csv;charset=utf-8" }), `Service calls - ${town || todayIsoDate()}.csv`);
  };
  const print = () => setPrintFailed(!printLedgerTable({
    title: "Service calls", headers: headings,
    subtitle: [town, job.trim(), cutoff && "Last visit on or before " + formatShortDate(cutoff, true)].filter(Boolean).join(" · "),
    rows: calls.map(({ customer, job, lastVisit }) => [customer.name, customer.phone, addressOf(customer), job, visitDate(lastVisit)]),
  }));
  return <>
    <div className="gs-call-filters">
      <label className="sq-field">Job
        <input className="input" type="search" placeholder="Any job" value={job} onChange={event => setJob(event.target.value)} />
      </label>
      <label className="sq-field">Town
        <select className="select" value={town} onChange={event => setTown(event.target.value)}>
          <option value="">All towns</option>
          {towns.map(place => <option key={place}>{place}</option>)}
        </select>
      </label>
      <label className="sq-field">Last visit on or before
        <input className="input" type="date" value={cutoff} onChange={event => setCutoff(event.target.value)} />
      </label>
      <div className="sq-filters">
        <button type="button" aria-pressed={cutoff === oneYearAgo()} onClick={() => setCutoff(oneYearAgo())}>A year ago</button>
        <button type="button" aria-pressed={!cutoff} onClick={() => setCutoff("")}>Any date</button>
      </div>
    </div>
    <div className="gs-output-actions">
      <h2 aria-live="polite">{countOf(calls.length, "customer")} to call</h2>
      {calls.length > 0 && <>
        <button type="button" className="btn" onClick={download}><Download size={15} /> Download CSV</button>
        <button type="button" className="btn" onClick={print}><Printer size={15} /> Print</button>
      </>}
    </div>
    {printFailed && <p role="alert" className="gs-issue">Couldn’t open the print window. Download the CSV to print the list.</p>}
    {calls.length > 0 && <CallTable rows={calls} label="Call list" />}
    {check.length > 0 && <details className="gs-details sq-inquiry" open={!calls.length || undefined}>
      <summary>Check dates or phone numbers ({check.length})</summary>
      <CallTable rows={check} label="Customers to check" />
    </details>}
  </>;
}

export function ServiceCalls() {
  const [saved, setSaved] = useState<KeptCustomer[]>();
  const [file, setFile] = useState<File>();
  const [keeping, setKeeping] = useState(false);
  const [error, setError] = useState("");
  useEffect(() => {
    let live = true;
    void keptCustomers().then(customers => { if (live) setSaved(customers); });
    return () => { live = false; };
  }, []);
  const { sheet, controls } = useCustomerSheet(file);
  const rows = useMemo(() => sheet?.rows.map((_, index) => sheetCustomer(sheet, index)) ?? [], [sheet]);
  const customers = useMemo(() => file ? customersFromRows(rows) : saved ?? [], [file, rows, saved]);
  const missing = rows.filter(row => !row.name);
  const open = (next?: File) => {
    setError("");
    setFile(next);
  };
  const holding = useWorkDrop(input => { if (typeof input !== "string") open(input); });
  if (!saved) return <p className="tool-opening" role="status">Opening customers…</p>;
  const keep = async () => {
    setKeeping(true);
    const list = await keepCustomers(rows);
    setKeeping(false);
    if (!list) return setError("Couldn’t keep these customers. Download the call list to keep a copy.");
    setSaved(list.draft.customers);
    open();
  };
  return <section className={"guest-sales gs-sheet gs-service" + (holding ? " kept-holding" : "")} aria-label="Service calls">
    <div className="gs-toolbar">
      <label className={`btn sq-file ${file || saved.length ? "" : "btn-primary"}`}>
        <FileSpreadsheet size={15} /> Open spreadsheet
        <input type="file" accept={spreadsheetFiles} aria-label="Open spreadsheet" onChange={event => {
          const chosen = event.currentTarget.files?.[0];
          event.currentTarget.value = "";
          if (chosen) open(chosen);
        }} />
      </label>
      {file && saved.length > 0 && <button type="button" className="btn btn-ghost" onClick={() => open()}>Saved customers ({saved.length})</button>}
      {file ? <strong>{file.name}</strong> : saved.length ? <span>{countOf(saved.length, "customer")} on this device</span> : <span>Excel or CSV · On this device</span>}
      {sheet && customers.length > 0 && <button type="button" className="btn-link" disabled={keeping} onClick={() => void keep()}>
        Keep {countOf(customers.length, "customer")} on this device
      </button>}
    </div>
    {controls}
    {error && <p role="alert" className="gs-issue">{error}</p>}
    {sheet && !customers.length && <p role="alert">{rows.length
      ? "Match the customer name column to see your list." : "No customer rows found. Choose a sheet with headings and customers below them."}</p>}
    {customers.length > 0 && missing.length > 0 && <p role="status">Skipped {countOf(missing.length, "row")} without a name, starting at row {missing[0].number}.</p>}
    {customers.length > 0 && <Calls customers={customers} />}
  </section>;
}
