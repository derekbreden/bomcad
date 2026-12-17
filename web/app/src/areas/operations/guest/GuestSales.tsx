import { useCallback, useEffect, useLayoutEffect, useRef, useState } from "react";
import { FileSpreadsheet, FileUp, Plus, Search, Users } from "lucide-react";
import "../SalesQuotes.css";
import "../SalesCustomerCopy.css";
import "./guestSales.css";
import { ServiceSaleEditor } from "../ServiceSaleEditor";
import type { Invitation } from "../../../kept/workspace";
import { OpenInWorkspace } from "../../../kept/OpenInWorkspace";
import { readWorkInput, workFileTypes } from "../../../kept/open";
import { keepOpened, keptWork, keptWorkOf } from "../../../kept/store";
import { useKeptWork, useWorkDrop } from "../../../kept/useKeptWork";
import { findRevision, latestRevision, sameFields } from "../../../kept/work";
import { spreadsheetFiles } from "../../../lib/table/table";
import { GuestCustomers } from "./GuestCustomers";
import { GuestSheet } from "./GuestSheet";
import { GuestSalesReview } from "./GuestSalesReview";
import { customerLists, keepCustomers, keptCustomers, type CustomerList, type KeptCustomer } from "./customerList";
import {
  estimates, formatSalesAmount, guestSaleTotals, invoices, newGuestSale, reviewGuestSale, salesKind, salesKinds,
  type GuestSalesKind, type GuestSalesRecord,
} from "./guestSalesRecord";

type View = "edit" | "saved" | "customers" | "sheet" | number;

function recordView(record: GuestSalesRecord): View {
  const latest = latestRevision(record);
  return latest && sameFields(latest.fields, record.draft) ? latest.revision : "edit";
}

export function GuestSales({ kind, invitation, onOpenKind }: {
  kind: GuestSalesKind;
  invitation?: Invitation;
  onOpenKind?: (record: GuestSalesRecord, kept: boolean) => void;
}) {
  const kept = useKeptWork(salesKinds, salesKind(kind), () => newGuestSale(kind));
  const [chosenView, setView] = useState<View>();
  const [issue, setIssue] = useState("");
  const [search, setSearch] = useState("");
  const [saved, setSaved] = useState<GuestSalesRecord[]>([]);
  const [originating, setOriginating] = useState<GuestSalesRecord>();
  const [customers, setCustomers] = useState<KeptCustomer[]>([]);
  const [customerList, setCustomerList] = useState<CustomerList>();
  const [listOpened, setListOpened] = useState(false);
  const [sheet, setSheet] = useState<{ file: File; seller: string }>();
  const reviewActions = useRef<HTMLDivElement>(null);
  const askedForReview = useRef(false);
  const opened = kept.opened;
  const record = opened?.work;
  const view = chosenView ?? (opened && (opened.shown ?? recordView(opened.work)));

  useLayoutEffect(() => {
    if (typeof view !== "number" || !askedForReview.current) return;
    askedForReview.current = false;
    reviewActions.current?.focus();
  }, [view]);

  const refreshCustomers = useCallback(async (list?: CustomerList) => {
    setCustomers(await keptCustomers());
    setCustomerList(list ?? (await keptWorkOf(customerLists))[0]);
  }, []);
  useEffect(() => { void refreshCustomers(); }, [refreshCustomers]);

  /** Keeps a customer list someone sent as a file or a link, and shows it. */
  const openList = useCallback(async (input: File | string) => {
    const list = await readWorkInput(input, [customerLists]).catch(() => undefined);
    if (!list) return false;
    await keepOpened(list, [customerLists]);
    await refreshCustomers(await keepCustomers([]));
    setView("customers");
    return true;
  }, [refreshCustomers]);

  useEffect(() => {
    if (!kept.unread) return;
    void openList(window.location.href).then(opened => {
      if (!opened) return;
      setListOpened(true);
      const address = new URL(window.location.href);
      address.hash = "";
      window.history.replaceState(window.history.state, "", address);
    });
  }, [kept.unread, openList]);

  useEffect(() => {
    let live = true;
    setOriginating(undefined);
    if (record?.from) void keptWork(record.from, [estimates]).then(found => { if (live) setOriginating(found); });
    return () => { live = false; };
  }, [record?.from]);

  /** Starts estimates for the customers in a spreadsheet, with the business name of the latest estimate. */
  const startSheet = async (file: File) => {
    setIssue("");
    setSheet({ file, seller: (await keptWorkOf(estimates))[0]?.draft.seller ?? "" });
    setView("sheet");
  };
  const openFrom = async (input: File | string) => {
    setIssue("");
    if (typeof input !== "string" && kind === "estimate" && /\.(xlsx|xlsm|csv|tsv)$/i.test(input.name)) {
      await startSheet(input);
      return;
    }
    const result = await kept.open(input).catch(() => undefined);
    if (!result) {
      if (!await openList(input)) setIssue("Choose the PDF of an estimate or invoice made here.");
      return;
    }
    setView(result.shown ?? recordView(result.work));
    if (result.work.kind !== kind) onOpenKind?.(result.work, result.stored);
  };
  const holding = useWorkDrop(input => void openFrom(input));

  if (!record) return <p className="tool-opening" role="status">{kind === "estimate" ? "Opening electrical estimate…" : "Opening invoice maker…"}</p>;
  const noun = salesKind(record.kind).noun;
  const matching = saved.filter(entry => [entry.draft.customer, entry.draft.job, entry.id]
    .some(value => value.toLowerCase().includes(search.trim().toLowerCase())));

  const open = (next: GuestSalesRecord) => {
    setIssue("");
    kept.show(next);
    const shown = recordView(next);
    askedForReview.current = typeof shown === "number";
    setView(shown);
    if (next.kind !== record.kind) void keptWork(next.id, salesKinds).then(found => onOpenKind?.(next, Boolean(found)));
  };
  const showCustomers = async () => {
    setIssue("");
    await refreshCustomers(await keepCustomers([]));
    setView("customers");
  };
  const estimateFor = async (customer: KeptCustomer) => {
    const seller = (await keptWorkOf(estimates))[0]?.draft.seller ?? "";
    const next = newGuestSale("estimate");
    open({ ...next, draft: { ...next.draft, seller, customer: customer.name, address: { ...customer.address } } });
    setView("edit");
  };
  const showSaved = async () => {
    setIssue("");
    setSearch("");
    setSaved(await keptWorkOf(salesKind(record.kind)));
    setView("saved");
  };
  const convert = async () => {
    const existing = (await keptWorkOf(invoices)).find(invoice => invoice.from === record.id);
    if (existing) {
      open(existing);
      return;
    }
    const invoice = newGuestSale("invoice", record);
    setView("edit");
    onOpenKind?.(invoice, await kept.keep(invoice));
  };

  const latest = latestRevision(record);
  const revision = typeof view === "number" ? findRevision(record, view) : undefined;
  const waitingForCopy = invitation && record.id !== invitation.recordId;
  const workspace = (record.draft.customer.trim() || record.draft.job.trim()) &&
    <OpenInWorkspace key={record.id} kind={salesKind(record.kind)} work={record} invitation={invitation} />;
  return <section className={"guest-sales" + (holding ? " kept-holding" : "")}
    aria-label={record.kind === "estimate" ? "Electrical estimate" : "Invoice maker"}>
    <div className="gs-toolbar">
      {originating && <button className="btn btn-ghost" type="button" onClick={() => open(originating)}>
        Back to estimate
      </button>}
      {!invitation && (view === "saved"
        ? <button className="btn" type="button" onClick={() => setView(recordView(record))}>Back to current {noun}</button>
        : <button className="btn btn-ghost" type="button" onClick={() => void showSaved()}>Saved {noun}s</button>)}
      {!invitation && customers.length > 0 && view !== "customers" && <button className="btn btn-ghost" type="button"
        onClick={() => void showCustomers()}><Users size={15} /> Customers</button>}
      {!invitation && (view === "customers" || view === "sheet") && <button className="btn" type="button"
        onClick={() => setView(recordView(record))}>Back to current {noun}</button>}
      {!invitation && (view === "saved" || revision) && <button className="btn" type="button"
        onClick={() => {
          const next = newGuestSale(record.kind === "invoice" ? "invoice" : "estimate");
          open({ ...next, draft: { ...next.draft, seller: record.draft.seller } });
        }}>
        <Plus size={15} /> New {noun}
      </button>}
      {view === "edit" && latest && <button className="btn btn-ghost" type="button"
        onClick={() => setView(latest.revision)}>Last customer copy</button>}
      {!invitation && record.kind === "estimate" && <label className="btn btn-ghost sq-file">
        <FileSpreadsheet size={15} /> From a spreadsheet
        <input type="file" accept={spreadsheetFiles} aria-label="From a spreadsheet"
          onChange={event => {
            const file = event.currentTarget.files?.[0];
            event.currentTarget.value = "";
            if (file) void startSheet(file);
          }} />
      </label>}
      <label className="btn btn-ghost sq-file">
        <FileUp size={15} /> Open PDF
        <input type="file" accept={workFileTypes} aria-label="Open PDF"
          onChange={event => {
            const file = event.currentTarget.files?.[0];
            event.currentTarget.value = "";
            if (file) void openFrom(file);
          }} />
      </label>
    </div>
    {kept.unkept && <p className="gs-storage" role="status">
      This {noun} couldn’t be kept on this device. {revision ? "Download its PDF to keep it." : "Review it to download its PDF."}
    </p>}
    {kept.unread && !listOpened && <p className="gs-issue" role="alert">This link couldn’t be opened. Ask for the PDF or a new link.</p>}
    {issue && <p className="gs-issue" role="alert">{issue}</p>}
    {waitingForCopy ? <div className="gs-storage">
      <p>Open the PDF of <strong>{invitation.recordId}</strong> to continue it in {invitation.host}.</p>
      <a className="btn-link" href={invitation.address}>Open the workspace on its own</a>
    </div> : view === "sheet" && sheet ? <GuestSheet key={`${sheet.file.name}:${sheet.file.lastModified}`} file={sheet.file}
      seller={sheet.seller} onOpen={open} onMade={() => void refreshCustomers()} />
    : view === "customers" ? <GuestCustomers customers={customers} list={customerList}
      onEstimate={customer => void estimateFor(customer)} />
    : view === "saved" ? <section className="gs-saved" aria-labelledby="gs-saved-heading">
      <h2 id="gs-saved-heading">Saved {noun}s</h2>
      {saved.length ? <>
        <label className="sq-field">Find by customer or job
          <span className="gs-search">
            <Search size={15} aria-hidden="true" />
            <input className="input" type="search" value={search} onChange={e => setSearch(e.target.value)} />
          </span>
        </label>
        {matching.length === 0 && <p>No {noun}s match that search.</p>}
        <ul className="gs-saved-list">
          {matching.map(entry => {
            const fields = entry.draft;
            return <li key={entry.id}>
              <button type="button" className="gs-saved-row" onClick={() => open(entry)}>
                <strong>{fields.customer.trim() || "Untitled customer"}</strong>
                <span>{fields.job.trim() || `Untitled ${noun}`}</span>
                <span className="gs-saved-state">{recordView(entry) === "edit" ? "Draft" : formatSalesAmount(guestSaleTotals(fields).total)}</span>
              </button>
            </li>;
          })}
        </ul>
      </> : <p>{`Your ${noun}s will appear here as you write them.`}</p>}
    </section> : revision ? <GuestSalesReview record={record} revision={revision} actionsRef={reviewActions} aside={workspace}
      onRevise={() => setView("edit")}
      onConvert={!invitation && record.kind === "estimate" && revision.revision === latest?.revision ? () => void convert() : undefined}
      onSelectRevision={setView} /> :
      <ServiceSaleEditor record={record} key={record.id} actions={workspace}
        customers={customers.map(customer => ({ key: customer.id, name: customer.name, address: customer.address }))}
        onChange={draft => {
        void kept.keep({ ...record, draft, updatedAt: new Date().toISOString() }, record);
      }} onReview={() => {
        try {
          const reviewed = reviewGuestSale(record);
          void kept.keep(reviewed, record);
          void keepCustomers([{ name: reviewed.draft.customer, address: reviewed.draft.address, phone: "", email: "" }])
            .then(list => refreshCustomers(list));
          askedForReview.current = true;
          setView(latestRevision(reviewed)?.revision ?? "edit");
        } catch (error) {
          setIssue(error instanceof Error ? error.message : "Check the customer and lines.");
        }
      }} />}
  </section>;
}
