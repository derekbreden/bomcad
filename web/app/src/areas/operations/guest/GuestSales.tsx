import { useCallback, useEffect, useLayoutEffect, useRef, useState } from "react";
import { FileSpreadsheet, FileUp, Plus, Search, Users } from "lucide-react";
import "../SalesQuotes.css";
import "../SalesCustomerCopy.css";
import "./guestSales.css";
import { ServiceSaleEditor } from "../ServiceSaleEditor";
import type { Invitation } from "../../../kept/workspace";
import { isCustomerWorkLink } from "../../../kept/link";
import { OpenInWorkspace } from "../../../kept/OpenInWorkspace";
import { readWorkChoices, readWorkInput, workFileTypes } from "../../../kept/open";
import { keepOpened, keptWork, keptWorkOf } from "../../../kept/store";
import { useKeptWork, useWorkDrop } from "../../../kept/useKeptWork";
import { findRevision, latestRevision } from "../../../kept/work";
import { spreadsheetFiles } from "../../../lib/table/table";
import { GuestCustomers } from "./GuestCustomers";
import { GuestSalesCustomerView } from "./GuestSalesCustomerView";
import { GuestSalesList } from "./GuestSalesList";
import { postalLines } from "../../../lib/postalAddress";
import { GuestSheet } from "./GuestSheet";
import { GuestSalesReview } from "./GuestSalesReview";
import { customerLists, keepCustomers, keptCustomers, type CustomerList, type KeptCustomer } from "./customerList";
import {
  estimates, invoices, newGuestSale, recordView, reviewGuestSale, salesKind, salesKinds,
  type GuestSalesKind, type GuestSalesRecord,
} from "./guestSalesRecord";

type View = "edit" | "saved" | "packet" | "customers" | "sheet" | number;

const invoiceFor = async (estimateId: string) =>
  (await keptWorkOf(invoices)).find(invoice => invoice.from === estimateId);

export function GuestSales({ kind, invitation, onOpenKind, onCustomerView }: {
  kind: GuestSalesKind;
  invitation?: Invitation;
  onOpenKind?: (record: GuestSalesRecord, kept: boolean) => void;
  onCustomerView?: (active: boolean, title?: string) => void;
}) {
  const [customerHref, setCustomerHref] = useState<string | null>(() =>
    !invitation && isCustomerWorkLink(window.location.href) ? window.location.href : null,
  );
  const [handedRecord, setHandedRecord] = useState<GuestSalesRecord>();

  if (customerHref) {
    return <GuestSalesCustomerView
      href={customerHref}
      fallbackKind={kind}
      onLoaded={record => {
        const fields = record ? (latestRevision(record)?.fields ?? record.draft) : undefined;
        const label = record?.kind === "invoice" ? "Invoice" : "Estimate";
        const title = fields?.seller ? `${label} from ${fields.seller}` : undefined;
        onCustomerView?.(Boolean(record), title);
      }}
      onOpenBlank={() => {
        window.history.replaceState(window.history.state, "", window.location.pathname);
        setCustomerHref(null);
        onCustomerView?.(false);
      }}
      onOpenSeller={record => {
        window.history.replaceState(window.history.state, "", window.location.pathname);
        setHandedRecord(record);
        setCustomerHref(null);
        onCustomerView?.(false);
      }}
    />;
  }

  return <GuestSalesSeller kind={kind} invitation={invitation} onOpenKind={onOpenKind} initialRecord={handedRecord}
    onPreviewCustomer={link => {
      const next = new URL(link, window.location.href);
      window.history.replaceState(window.history.state, "", next.pathname + next.hash);
      setCustomerHref(next.href);
    }} />;
}

function GuestSalesSeller({ kind, invitation, onOpenKind, initialRecord, onPreviewCustomer }: {
  kind: GuestSalesKind;
  invitation?: Invitation;
  onOpenKind?: (record: GuestSalesRecord, kept: boolean) => void;
  initialRecord?: GuestSalesRecord;
  onPreviewCustomer?: (link: string) => void;
}) {
  const kept = useKeptWork(salesKinds, salesKind(kind), () => newGuestSale(kind));
  const acceptedInitial = useRef<string>(undefined);
  const [chosenView, setView] = useState<View>();
  const [issue, setIssue] = useState("");
  const [search, setSearch] = useState("");
  const [saved, setSaved] = useState<GuestSalesRecord[]>([]);
  const [related, setRelated] = useState<GuestSalesRecord>();
  const [customers, setCustomers] = useState<KeptCustomer[]>([]);
  const [customerList, setCustomerList] = useState<CustomerList>();
  const [listOpened, setListOpened] = useState(false);
  const [sheet, setSheet] = useState<{ file: File; seller: string }>();
  const reviewActions = useRef<HTMLDivElement>(null);
  const askedForReview = useRef(false);
  const opened = kept.opened;
  const record = opened?.work;
  const view = chosenView ?? (opened && (opened.shown ?? recordView(opened.work)));
  const billingId = record?.kind === "estimate" && typeof view === "number" ? record.id : undefined;
  const originating = related?.id === record?.from ? related : undefined;
  const invoice = related?.from === record?.id ? related : undefined;

  useEffect(() => {
    if (!initialRecord || !opened || acceptedInitial.current === initialRecord.id) return;
    acceptedInitial.current = initialRecord.id;
    void kept.accept(initialRecord).then(result => {
      const shown = result.shown ?? recordView(result.work);
      askedForReview.current = typeof shown === "number";
      setView(shown);
      if (result.work.kind !== kind) onOpenKind?.(result.work, result.stored);
    });
  }, [initialRecord, opened, kept, kind, onOpenKind]);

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
    const other = record?.from ? keptWork(record.from, [estimates]) : billingId ? invoiceFor(billingId) : undefined;
    void other?.then(found => { if (live) setRelated(found); });
    return () => { live = false; };
  }, [record?.from, billingId]);

  /** Starts estimates for the customers in a spreadsheet, with the business name of the latest estimate. */
  const startSheet = async (file: File) => {
    setIssue("");
    setSheet({ file, seller: (await keptWorkOf(estimates))[0]?.draft.seller ?? "" });
    setView("sheet");
  };
  const accept = async (choice: GuestSalesRecord) => {
    const result = await kept.accept(choice);
    const shown = result.shown ?? recordView(result.work);
    askedForReview.current = typeof shown === "number";
    setView(shown);
    if (result.work.kind !== kind) onOpenKind?.(result.work, result.stored);
  };
  const openFrom = async (input: File | string) => {
    setIssue("");
    if (typeof input !== "string" && kind === "estimate" && /\.(xlsx|xlsm|csv|tsv)$/i.test(input.name)) {
      await startSheet(input);
      return;
    }
    const choices = await readWorkChoices(input, salesKinds).catch(() => []);
    if (choices.length > 1) {
      setSearch("");
      setSaved(choices);
      setView("packet");
    } else if (choices.length) await accept(choices[0]);
    else if (!await openList(input)) setIssue("Choose the PDF of an estimate or invoice made here.");
  };
  const holding = useWorkDrop(input => void openFrom(input));

  if (!record) return <p className="tool-opening" role="status">{kind === "estimate" ? "Opening electrical estimate…" : "Opening invoice maker…"}</p>;
  const noun = salesKind(record.kind).noun;
  const matching = saved.filter(entry => [entry.draft.customer, entry.draft.job, entry.id, ...postalLines(entry.draft.address)]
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
    const existing = await invoiceFor(record.id);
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
      <label className="btn btn-ghost sq-file">
        <FileUp size={15} /> Open PDF
        <input type="file" accept={workFileTypes} aria-label="Open PDF"
          onChange={event => {
            const file = event.currentTarget.files?.[0];
            event.currentTarget.value = "";
            if (file) void openFrom(file);
          }} />
      </label>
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
    </div>
    {kept.unkept && <p className="gs-storage" role="status">
      This {noun} couldn’t be kept on this device. {revision ? "Download its PDF to keep it." : "Review it to download its PDF."}
    </p>}
    {kept.unread && !listOpened && <p className="gs-issue" role="alert">This link couldn’t be opened. Ask for the PDF or a new link.</p>}
    {issue && <p className="gs-issue" role="alert">{issue}</p>}
    {waitingForCopy && view !== "packet" ? <div className="gs-storage">
      <p>Open the PDF of <strong>{invitation.recordId}</strong> to continue it in {invitation.host}.</p>
      <a className="btn-link" href={invitation.address}>Open the workspace on its own</a>
    </div> : view === "sheet" && sheet ? <GuestSheet key={`${sheet.file.name}:${sheet.file.lastModified}`} file={sheet.file}
      seller={sheet.seller} onOpen={open} onMade={() => void refreshCustomers()} />
    : view === "customers" ? <GuestCustomers customers={customers} list={customerList}
      onEstimate={customer => void estimateFor(customer)} />
    : view === "saved" || view === "packet" ? <section className="gs-saved" aria-labelledby="gs-saved-heading">
      <h2 id="gs-saved-heading">{view === "packet" ? `Choose one of ${saved.length} jobs in this PDF` : `Saved ${noun}s`}</h2>
      {saved.length ? <>
        <label className="sq-field">Find by customer, job or address
          <span className="gs-search">
            <Search size={15} aria-hidden="true" />
            <input className="input" type="search" value={search} onChange={e => setSearch(e.target.value)} />
          </span>
        </label>
        {matching.length === 0 && <p>{view === "packet" ? "No jobs match that search." : `No ${noun}s match that search.`}</p>}
        <GuestSalesList records={matching} onOpen={view === "packet" ? accept : open} />
      </> : <p>{`Your ${noun}s will appear here as you write them.`}</p>}
    </section> : revision ? <GuestSalesReview record={record} revision={revision} actionsRef={reviewActions} aside={workspace} invoice={invoice}
      onRevise={() => setView("edit")}
      onConvert={!invitation && record.kind === "estimate" && revision.revision === latest?.revision ? () => void convert() : undefined}
      onSelectRevision={setView}
      onPreviewCustomer={onPreviewCustomer} /> :
      <ServiceSaleEditor record={record} key={record.id} actions={workspace} originating={originating}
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
