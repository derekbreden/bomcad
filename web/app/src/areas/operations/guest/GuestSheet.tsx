import { useEffect, useId, useLayoutEffect, useMemo, useRef, useState } from "react";
import { ArrowRight, Tag } from "lucide-react";
import { MailingLabels } from "../../../components/MailingLabels";
import { keepWork } from "../../../kept/store";
import { newWork, reviseWork } from "../../../kept/work";
import { countOf, todayIsoDate } from "../../../lib/format";
import { blankAddress, postalLines } from "../../../lib/postalAddress";
import type { SalesCustomerCopy } from "../SalesCustomerCopy";
import { CustomerPdfActions } from "./CustomerPdfActions";
import { ServiceSaleLines } from "../ServiceSaleEditor";
import { keepCustomers } from "./customerList";
import { sheetCustomer, sheetEstimate, type SheetCustomer } from "./customerSheet";
import { GuestSalesList } from "./GuestSalesList";
import { useCustomerSheet } from "./useCustomerSheet";
import { salesPapersPdf } from "./guestSalesCopy";
import {
  emptySalesLine, estimates, formatSalesAmount, guestSaleTotals, salesReviewProblem, salesTermsProblem,
  type GuestSalesFields, type GuestSalesRecord,
} from "./guestSalesRecord";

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
  const { sheet, controls } = useCustomerSheet(file, true);
  const [jobs, setJobs] = useState<Record<number, string>>({});
  const [prices, setPrices] = useState<Record<number, string>>({});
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
    setJobs({});
    setPrices({});
    setTried(false);
    setLeftOut(new Set());
  }, [sheet?.rows]);
  const customers = useMemo(() => sheet ? sheet.numbers.map((number, index) =>
    sheetCustomer(sheet, index, jobs[number], prices[number])) : [], [sheet, jobs, prices]);
  if (made) return <MadeEstimates records={made} source={file.name} onOpen={onOpen} />;
  if (!sheet) return controls;

  const included = customers.filter(customer => !leftOut.has(customer.number));
  const common = shared.lines.some(line => line.description.trim() || line.unitPrice.trim());
  const sharedProblem = salesTermsProblem(common ? shared : { ...shared, lines: [] });
  const unpriced = (customer: SheetCustomer) => !common && !customer.price;
  const rowProblem = (customer: SheetCustomer) => customer.problem || (unpriced(customer) ? "Add a price" : "");
  const remaining = included.filter(unpriced).length;
  const blocked = included.find(customer => rowProblem(customer));
  const unreviewable = included.find(customer => salesReviewProblem(sheetEstimate(shared, customer)));
  const problem = !included.length ? "Choose at least one customer." : sharedProblem
    || (blocked ? `Row ${blocked.number} · ${rowProblem(blocked)}`
    : unreviewable ? `Row ${unreviewable.number} · ${salesReviewProblem(sheetEstimate(shared, unreviewable))}` : "");
  const totals = included.flatMap(customer => {
    const { complete, tax, total } = guestSaleTotals(sheetEstimate(shared, customer));
    return complete && tax !== null ? [total] : [];
  });
  const least = totals.reduce((low, total) => total < low ? total : low, totals[0] ?? 0n);
  const most = totals.reduce((high, total) => total > high ? total : high, totals[0] ?? 0n);
  const make = async () => {
    setTried(true);
    if (problem || making) return;
    setMaking(true);
    const records = included.map(customer => reviseWork(estimates, newWork(estimates, sheetEstimate(shared, customer))));
    for (const record of records) await keepWork(record);
    await keepCustomers(sheet.mapping.lastVisit === undefined && sheet.mapping.performed === undefined
      ? included.map(({ name, address, phone, email }) => ({ name, address, phone, email }))
      : included);
    setMade(records);
    setMaking(false);
    onMade();
  };

  return <section className="gs-sheet" aria-labelledby="gs-sheet-heading">
    <h2 id="gs-sheet-heading">Estimates for the customers in {file.name}</h2>
    {controls}
    <div className="gs-selected">
      <span>{included.length} of {customers.length} selected</span>
      {remaining > 0 && <span>{remaining} unpriced</span>}
      <button className="btn-link" type="button" onClick={() => setLeftOut(new Set(included.length ? sheet.numbers : []))}>
        {included.length ? "Clear selection" : "Select all"}
      </button>
    </div>
    <div className="table-wrap">
      <table className="data-table stack-on-phone gs-sheet-rows" aria-label={`Customers in ${file.name}`}>
        <thead><tr>
          <th aria-label="Make an estimate" />
          <th>Row</th><th>Customer</th><th>Address</th><th>Job</th><th className="align-right">Job price ($)</th>
        </tr></thead>
        <tbody>{customers.map(customer => {
          const out = leftOut.has(customer.number);
          const issue = out ? "" : tried ? rowProblem(customer) : customer.problem;
          const priceIssue = Boolean(issue && customer.job && customer.name);
          const amounts = guestSaleTotals(sheetEstimate(shared, customer));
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
              {issue && !priceIssue && <b>{issue}</b>}
            </td>
            <td data-label="Job price ($)" className="align-right">
              <input className="input gs-price" inputMode="decimal" aria-label={`Job price for row ${customer.number}`}
                placeholder="—" disabled={out} value={prices[customer.number] ?? customer.price}
                onChange={event => setPrices({ ...prices, [customer.number]: event.target.value })} />
              {priceIssue && <b>{issue}</b>}
              {!out && !issue && !unpriced(customer) && amounts.complete && amounts.tax !== null && (common || amounts.tax > 0n) &&
                <small className="gs-total">Total {formatSalesAmount(amounts.total)}</small>}
            </td>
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
        <ServiceSaleLines draft={shared} estimate heading="Add to every job price" update={changes => setShared({ ...shared, ...changes })} />
      </fieldset>
      <aside className="sq-summary gs-editor-summary">
        <div className="gs-amount" role="status">
          <h2>Each estimate</h2>
          <strong className="sq-total">{!included.length || blocked || totals.length !== included.length ? "—" : least === most ? formatSalesAmount(least)
            : `${formatSalesAmount(least)} to ${formatSalesAmount(most)}`}</strong>
        </div>
        {tried && problem && <p role="alert">{blocked && !sharedProblem
          ? <button type="button" className="btn-link gs-row-problem" onClick={() => {
            const row = document.getElementById(`${rowIds}-${blocked.number}`);
            row?.scrollIntoView({ block: "center" });
            row?.querySelector<HTMLInputElement>(blocked.job ? ".gs-price" : "input.input")?.focus({ preventScroll: true });
          }}>{problem}</button> : problem}</p>}
        <button className="btn btn-primary" type="submit" disabled={making}>
          {making ? "Making estimates…" : `Make ${countOf(included.length, "estimate")}`} <ArrowRight size={15} />
        </button>
      </aside>
    </form>
  </section>;
}

/** The estimates just made: one PDF of them all, the printout, the share sheet, labels, and each one to open. */
function MadeEstimates({ records, source, onOpen }: { records: GuestSalesRecord[]; source: string; onOpen: (record: GuestSalesRecord) => void }) {
  const heading = useRef<HTMLHeadingElement>(null);
  useLayoutEffect(() => { heading.current?.focus(); }, []);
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
    <h2 id="gs-made-heading" tabIndex={-1} ref={heading}>{countOf(records.length, "estimate")} for the customers in {source}</h2>
    <div className="gs-output-actions">
      <CustomerPdfActions file={ready?.file} failed={paper === "failed"} copies={ready?.copies} onIssue={setIssue} />
      <button type="button" className="btn" onClick={() => setLabels(true)}><Tag size={15} /> Print labels</button>
    </div>
    {paper === "failed" && <p role="alert">Couldn’t make a combined PDF. Open each estimate to print it separately.</p>}
    {issue && <p className="gs-issue" role="alert">{issue}</p>}
    {records.length > 1 && <h3>Open an individual estimate</h3>}
    <GuestSalesList records={records} onOpen={onOpen} />
    {labels && <MailingLabels addresses={addresses} onClose={() => setLabels(false)} />}
  </section>;
}
