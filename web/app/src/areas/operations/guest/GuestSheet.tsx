import { useEffect, useId, useMemo, useState } from "react";
import { ArrowRight, Download, Printer, Share2, Tag } from "lucide-react";
import { MailingLabels } from "../../../components/MailingLabels";
import { saveFile } from "../../../kept/save";
import { keepWork } from "../../../kept/store";
import { newWork, reviseWork } from "../../../kept/work";
import { countOf, formatMoney, todayIsoDate } from "../../../lib/format";
import { blankAddress, postalLines } from "../../../lib/postalAddress";
import { printDocument } from "../../../lib/printDocument";
import { readTableFile } from "../../../lib/table/table";
import { salesCopyHtml, type SalesCustomerCopy } from "../SalesCustomerCopy";
import { ServiceSaleLines } from "../ServiceSaleEditor";
import { keepCustomers } from "./customerList";
import { customerSheet, sheetCustomer, sheetEstimate, sheetFields, type CustomerSheet, type SheetCustomer, type SheetField } from "./customerSheet";
import { salesPapersPdf } from "./guestSalesCopy";
import {
  emptySalesLine, estimates, formatSalesAmount, guestSaleTotals, salesReviewProblem,
  type GuestSalesFields, type GuestSalesRecord,
} from "./guestSalesRecord";

const chosenFields: SheetField[] = ["name", "street", "city", "state", "zip", "job", "price", "phone", "email"];

/**
 * What in the row itself keeps it from becoming an estimate: its name, job or price. A row in a
 * sheet with prices needs one when the part written for everyone has no line of its own.
 */
function rowProblem(shared: GuestSalesFields, customer: SheetCustomer, priced: boolean) {
  return customer.problem || (priced && !sheetEstimate(shared, customer).lines.length ? "Add a price" : "");
}

/**
 * Estimates for every customer in a spreadsheet: the columns as understood, ready to correct; the
 * rows with anything that keeps one from becoming an estimate, by the sheet's own row number; the
 * part of the estimate that is the same for everyone, written once; then one estimate per row.
 */
export function GuestSheet({ file, seller, onOpen, onMade }: {
  file: File;
  seller: string;
  onOpen: (record: GuestSalesRecord) => void;
  onMade: () => void;
}) {
  const [chosenSheet, setChosenSheet] = useState<string>();
  const [read, setRead] = useState<{ sheet: CustomerSheet; name?: string; names?: string[] }>();
  const [error, setError] = useState("");
  const [jobs, setJobs] = useState<Record<number, string>>({});
  const [leftOut, setLeftOut] = useState<ReadonlySet<number>>(new Set());
  const [shared, setShared] = useState<GuestSalesFields>(() => ({
    seller, customer: "", address: blankAddress(), job: "", date: todayIsoDate(), dueDate: todayIsoDate(30),
    notes: "", tax: "", lines: [emptySalesLine()],
  }));
  const [tried, setTried] = useState(false);
  const [making, setMaking] = useState(false);
  const [made, setMade] = useState<GuestSalesRecord[]>();
  const rowIds = useId();

  useEffect(() => {
    let live = true;
    setError("");
    readTableFile(file, chosenSheet).then(table => {
      if (!live) return;
      setRead({ sheet: customerSheet(table), name: table.sheet, names: table.sheets });
      setJobs({});
      setLeftOut(new Set());
    }).catch(problem => { if (live) setError(problem instanceof Error ? problem.message : "Couldn’t read this spreadsheet."); });
    return () => { live = false; };
  }, [file, chosenSheet]);

  const customers = useMemo(() => read ? read.sheet.rows.map((_, index) =>
    sheetCustomer(read.sheet, index, jobs[read.sheet.numbers[index]])) : [], [read, jobs]);
  if (made) return <MadeEstimates records={made} source={file.name} onOpen={onOpen} />;
  if (error) return <section className="gs-sheet"><h2>{file.name}</h2><p className="gs-issue" role="alert">{error}</p></section>;
  if (!read) return <p className="tool-opening" role="status">Reading {file.name}…</p>;

  const { sheet } = read;
  const priced = sheet.mapping.price !== undefined;
  const included = customers.filter(customer => !leftOut.has(customer.number));
  const sharedProblem = salesReviewProblem({ ...shared, customer: "Customer", job: "Job",
    lines: priced && shared.lines.every(line => !line.description.trim() && !line.unitPrice.trim())
      ? [{ description: "Job", quantity: "1", unit: "ea", unitPrice: "1" }] : shared.lines });
  const blocked = included.find(customer => rowProblem(shared, customer, priced));
  const unreviewable = included.find(customer => salesReviewProblem(sheetEstimate(shared, customer)));
  const problem = !included.length ? "Choose at least one customer." : sharedProblem
    || (blocked ? `Row ${blocked.number} · ${rowProblem(shared, blocked, priced)}`
    : unreviewable ? `Row ${unreviewable.number} · ${salesReviewProblem(sheetEstimate(shared, unreviewable))}` : "");
  const totals = included.map(customer => guestSaleTotals(sheetEstimate(shared, customer)).total);
  const least = totals.reduce((low, total) => total < low ? total : low, totals[0] ?? 0n);
  const most = totals.reduce((high, total) => total > high ? total : high, totals[0] ?? 0n);
  const remap = (field: SheetField, column: string) => {
    setRead({ ...read, sheet: { ...sheet, mapping: { ...sheet.mapping, [field]: column === "" ? undefined : Number(column) } } });
  };
  const make = async () => {
    setTried(true);
    if (problem || making) return;
    setMaking(true);
    const records = included.map(customer => reviseWork(estimates, newWork(estimates, sheetEstimate(shared, customer))));
    for (const record of records) await keepWork(record);
    await keepCustomers(included.map(({ name, address, phone, email }) => ({ name, address, phone, email })));
    setMade(records);
    setMaking(false);
    onMade();
  };

  return <section className="gs-sheet" aria-labelledby="gs-sheet-heading">
    <h2 id="gs-sheet-heading">Estimates for the customers in {file.name}</h2>
    {read.names && read.names.length > 1 && <label className="sq-field gs-sheet-choice">Sheet
      <select className="select" value={read.name} onChange={event => setChosenSheet(event.target.value)}>
        {read.names.map(name => <option key={name}>{name}</option>)}
      </select>
    </label>}
    <details className="sq-inquiry gs-details" open={sheet.mapping.name === undefined && sheet.mapping.first === undefined || undefined}>
      <summary>Match columns</summary>
      <div className="gs-columns">
        {chosenFields.map(field => <label className="sq-field" key={field}>{sheetFields[field]}
          <select className="select" value={sheet.mapping[field] ?? ""} onChange={event => remap(field, event.target.value)}>
            <option value="">{field === "price" ? "No price column" : "None"}</option>
            {sheet.headings.map((heading, column) => <option key={column} value={column}>
              {heading || `Column ${column + 1}`}{sheet.rows[0]?.[column] ? ` · ${sheet.rows[0][column]}` : ""}
            </option>)}
          </select>
        </label>)}
      </div>
    </details>
    <div className="table-wrap">
      <table className="data-table stack-on-phone gs-sheet-rows" aria-label={`Customers in ${file.name}`}>
        <thead><tr>
          <th aria-label="Make an estimate" />
          <th>Row</th><th>Customer</th><th>Address</th><th>Job</th>{priced && <th className="align-right">Price</th>}
        </tr></thead>
        <tbody>{customers.map(customer => {
          const out = leftOut.has(customer.number);
          const issue = out ? "" : rowProblem(shared, customer, priced);
          const typing = jobs[customer.number] !== undefined || !customer.job;
          return <tr key={customer.number} id={`${rowIds}-${customer.number}`} className={out ? "gs-left-out" : undefined}>
            <td className="inline-on-phone"><input type="checkbox" checked={!out} aria-label={`Make an estimate for row ${customer.number}`}
              onChange={event => {
                const next = new Set(leftOut);
                if (event.target.checked) next.delete(customer.number);
                else next.add(customer.number);
                setLeftOut(next);
              }} /></td>
            <td data-label="Row">{customer.number}</td>
            <td className="lead-on-phone">{customer.name || "—"}</td>
            <td data-label="Address">{postalLines(customer.address).join(", ") || "—"}</td>
            <td data-label="Job">
              {typing ? <input className="input" aria-label={`Job for row ${customer.number}`} placeholder="Job"
                value={jobs[customer.number] ?? ""} onChange={event => setJobs({ ...jobs, [customer.number]: event.target.value })} />
                : customer.job}
              {issue && <b>{issue}</b>}
            </td>
            {priced && <td data-label="Price" className="align-right">{customer.price ? formatMoney(customer.price) : "—"}</td>}
          </tr>;
        })}</tbody>
      </table>
    </div>
    <form className="sq-editor gs-editor gs-every" onSubmit={event => { event.preventDefault(); void make(); }}>
      <fieldset className="sq-fields" disabled={making}>
        <h2>On every estimate</h2>
        <label className="sq-field">Your business name
          <input className="input" value={shared.seller} required autoComplete="organization"
            onChange={event => setShared({ ...shared, seller: event.target.value })} />
        </label>
        <ServiceSaleLines draft={shared} estimate update={changes => setShared({ ...shared, ...changes })} />
      </fieldset>
      <aside className="sq-summary gs-editor-summary">
        <div className="gs-amount" role="status">
          <h2>Each estimate</h2>
          <strong className="sq-total">{!included.length ? "—" : least === most ? formatSalesAmount(least)
            : `${formatSalesAmount(least)} to ${formatSalesAmount(most)}`}</strong>
        </div>
        {tried && problem && <p role="alert">{blocked && !sharedProblem
          ? <button type="button" className="btn-link gs-row-problem" onClick={() => {
            const row = document.getElementById(`${rowIds}-${blocked.number}`);
            row?.scrollIntoView({ block: "center" });
            (row?.querySelector<HTMLInputElement>("input.input") ?? row?.querySelector("input"))?.focus({ preventScroll: true });
          }}>{problem}</button> : problem}</p>}
        <button className="btn btn-primary" type="submit" disabled={making}>
          {making ? "Making estimates…" : `Make ${countOf(included.length, "estimate")}`} <ArrowRight size={15} />
        </button>
      </aside>
    </form>
  </section>;
}

const sharesFiles = (file: File) => typeof navigator.canShare === "function" && navigator.canShare({ files: [file] });

/** The estimates just made: one PDF of them all, the printout, the share sheet, labels, and each one to open. */
function MadeEstimates({ records, source, onOpen }: { records: GuestSalesRecord[]; source: string; onOpen: (record: GuestSalesRecord) => void }) {
  const [paper, setPaper] = useState<{ file: File; copies: SalesCustomerCopy[] } | "failed">();
  const [labels, setLabels] = useState(false);
  const [issue, setIssue] = useState("");
  const name = `${countOf(records.length, "estimate")} - ${source.replace(/\.[^.]+$/, "")}.pdf`;
  useEffect(() => {
    let live = true;
    salesPapersPdf(records).then(({ blob, copies }) => {
      if (live) setPaper({ file: new File([blob], name, { type: "application/pdf" }), copies });
    }).catch(() => { if (live) setPaper("failed"); });
    return () => { live = false; };
  }, [records, name]);
  const ready = paper && paper !== "failed" ? paper : undefined;
  const addresses = useMemo(() => records.map(record => ({ name: record.draft.customer, ...record.draft.address })), [records]);
  return <section className="gs-saved gs-made" aria-labelledby="gs-made-heading">
    <h2 id="gs-made-heading">{countOf(records.length, "estimate")} for the customers in {source}</h2>
    <div className="gs-output-actions">
      {ready ? <button type="button" className="btn btn-primary" onClick={() => void saveFile(ready.file, ready.file.name)}>
        <Download size={15} /> Download PDF
      </button> : paper !== "failed" && <button type="button" className="btn btn-primary" disabled>Preparing PDF…</button>}
      {ready && sharesFiles(ready.file) && <button type="button" className="btn" onClick={() => {
        void navigator.share({ files: [ready.file], title: ready.file.name }).catch(() => undefined);
      }}><Share2 size={15} /> Share</button>}
      {ready && <button type="button" className="btn" onClick={() => {
        setIssue(printDocument(salesCopyHtml(...ready.copies), name.replace(/\.pdf$/, "")) ? "" : "Open the PDF to print the estimates.");
      }}><Printer size={15} /> Print</button>}
      <button type="button" className="btn" onClick={() => setLabels(true)}><Tag size={15} /> Print labels</button>
    </div>
    {issue && <p className="gs-issue" role="alert">{issue}</p>}
    <ul className="gs-saved-list">
      {records.map(record => <li key={record.id}>
        <button type="button" className="gs-saved-row" onClick={() => onOpen(record)}>
          <strong>{record.draft.customer}</strong>
          <span>{record.draft.job}</span>
          <span className="gs-saved-state">{formatSalesAmount(guestSaleTotals(record.draft).total)}</span>
        </button>
      </li>)}
    </ul>
    {labels && <MailingLabels addresses={addresses} onClose={() => setLabels(false)} />}
  </section>;
}
