import { useLayoutEffect, useRef, useState } from "react";
import { FileUp, Plus, Search } from "lucide-react";
import "../SalesQuotes.css";
import "../SalesCustomerCopy.css";
import "./guestSales.css";
import { ServiceSaleEditor } from "../ServiceSaleEditor";
import type { SalesInvitation } from "../../../lib/salesWorkspaceTransfer";
import { GuestSalesReview } from "./GuestSalesReview";
import { downloadEditableSale } from "./guestSalesCopy";
import {
  formatSalesAmount, guestSaleTotals, newGuestSale, parseGuestSalesFile, reviewGuestSale, salesFieldsEqual,
  type GuestSalesKind, type GuestSalesRecord,
} from "./guestSalesRecord";
import { openRecentGuestSale, readGuestSale, rememberOpenGuestSale, savedGuestSales, writeGuestSale } from "./guestSalesStore";

type View = "edit" | "saved" | number;

function recordView(record: GuestSalesRecord): View {
  const latest = record.revisions.at(-1);
  return latest && salesFieldsEqual(latest.fields, record.draft) ? latest.revision : "edit";
}

export function GuestSales({ kind, invitation, onOpenKind }: {
  kind: GuestSalesKind;
  invitation?: SalesInvitation;
  onOpenKind?: (record: GuestSalesRecord, persisted: boolean) => void;
}) {
  const [record, setRecord] = useState(() => openRecentGuestSale(kind));
  const [view, setView] = useState<View>(() => recordView(record));
  const [storageIssue, setStorageIssue] = useState(false);
  const [issue, setIssue] = useState("");
  const [search, setSearch] = useState("");
  const [saved, setSaved] = useState<GuestSalesRecord[]>([]);
  const [lastDownload, setLastDownload] = useState<{ recordId: string; name: string; from: "record" | "storage" }>();
  const editablePicker = useRef<HTMLInputElement>(null);
  const reviewActions = useRef<HTMLDivElement>(null);
  const previousView = useRef(view);
  const originatingEstimate = record.sourceEstimate && readGuestSale(record.sourceEstimate);
  const matching = saved.filter(entry => [entry.draft.customer, entry.draft.job, entry.id]
    .some(value => value.toLowerCase().includes(search.trim().toLowerCase())));

  useLayoutEffect(() => {
    if (typeof view === "number" && typeof previousView.current !== "number") reviewActions.current?.focus();
    previousView.current = view;
  }, [view]);

  const persist = (next: GuestSalesRecord, previous?: GuestSalesRecord) => {
    const stored = writeGuestSale(next, previous);
    setStorageIssue(!stored);
    setRecord(next);
    if (next.kind !== record.kind) onOpenKind?.(next, stored);
  };
  const open = (next: GuestSalesRecord) => {
    setIssue("");
    setStorageIssue(false);
    setLastDownload(undefined);
    setRecord(next);
    setView(recordView(next));
    rememberOpenGuestSale(next);
    if (next.kind !== record.kind) onOpenKind?.(next, Boolean(readGuestSale(next.id)));
  };
  const showSaved = () => {
    setIssue("");
    setSearch("");
    setSaved(savedGuestSales(record.kind));
    setView("saved");
  };
  const importEditable = async (file: File) => {
    setIssue("");
    try {
      const imported = parseGuestSalesFile(await file.text());
      if (invitation && imported.id !== invitation.recordId) {
        throw new Error("Choose the editable copy for " + invitation.recordId + ".");
      }
      persist(imported);
      setLastDownload(undefined);
      setView(recordView(imported));
    } catch (error) {
      setIssue(error instanceof Error ? error.message : "Couldn’t open this file. Try another copy.");
    }
  };
  const downloadCopy = (from: "record" | "storage") => {
    setLastDownload({ recordId: record.id, name: downloadEditableSale(record), from });
  };
  const convert = () => {
    const existing = savedGuestSales("invoice").find(invoice => invoice.sourceEstimate === record.id);
    if (existing) {
      open(existing);
      return;
    }
    const invoice = newGuestSale("invoice", record);
    persist(invoice);
    setView("edit");
  };

  const revision = typeof view === "number" ? record.revisions[view - 1] : undefined;
  const waitingForCopy = invitation && record.id !== invitation.recordId;
  const copyDetails = lastDownload?.recordId === record.id ? <div className="gs-copy-details">
    <button type="button" className="btn" onClick={() => editablePicker.current?.click()}>
      <FileUp size={15} /> Open editable file
    </button>
    <span role="status">Look in Downloads for <strong>{lastDownload.name}</strong></span>
  </div> : null;
  const recordCopyDetails = lastDownload?.from === "record" ? copyDetails : null;
  return <section className="guest-sales" aria-label={record.kind === "estimate" ? "Electrical estimate" : "Invoice maker"}>
    <div className="gs-toolbar">
      {originatingEstimate && <button className="btn btn-ghost" type="button" onClick={() => open(originatingEstimate)}>
        Back to estimate
      </button>}
      {!invitation && (view === "saved"
        ? <button className="btn" type="button" onClick={() => setView(recordView(record))}>Back to current {record.kind}</button>
        : <button className="btn btn-ghost" type="button" onClick={showSaved}>Saved {record.kind}s</button>)}
      {!invitation && (view === "saved" || revision) && <button className="btn" type="button" onClick={() => open(newGuestSale(record.kind))}>
        <Plus size={15} /> New {record.kind}
      </button>}
      {view === "edit" && record.revisions.length > 0 && <button className="btn btn-ghost" type="button"
        onClick={() => setView(record.revisions.length)}>Last customer copy</button>}
      <label className="btn btn-ghost sq-file">
        <FileUp size={15} /> Open editable file
        <input ref={editablePicker} type="file" accept=".bomcad.json,.json,application/json" aria-label="Open editable file"
          onChange={event => {
            const file = event.currentTarget.files?.[0];
            event.currentTarget.value = "";
            if (file) void importEditable(file);
          }} />
      </label>
    </div>
    {storageIssue && <div className="gs-storage">
      <p><span role="status">This copy couldn’t be saved to the device.</span>{" "}
        <button type="button" className="btn-link" onClick={() => downloadCopy("storage")}>Download an editable copy</button>
      </p>
      {lastDownload?.from === "storage" && copyDetails}
    </div>}
    {issue && <p className="gs-issue" role="alert">{issue}</p>}
    {waitingForCopy ? <div className="gs-storage">
      <p>Open editable copy <strong>{invitation.recordId}</strong> to continue it in {invitation.host}.</p>
      <a className="btn-link" href={invitation.address}>Open the workspace on its own</a>
    </div> : view === "saved" ? <section className="gs-saved" aria-labelledby="gs-saved-heading">
      <h2 id="gs-saved-heading">Saved {record.kind}s</h2>
      {saved.length ? <>
        <label className="sq-field">Find by customer or job
          <span className="gs-search">
            <Search size={15} aria-hidden="true" />
            <input className="input" type="search" value={search} onChange={e => setSearch(e.target.value)} />
          </span>
        </label>
        {matching.length === 0 && <p>No {record.kind}s match that search.</p>}
        <ul className="gs-saved-list">
          {matching.map(entry => {
            const fields = entry.draft;
            const selected = recordView(entry);
            return <li key={entry.id}>
              <button type="button" className="gs-saved-row" onClick={() => open(entry)}>
                <strong>{fields.customer.trim() || "Untitled customer"}</strong>
                <span>{fields.job.trim() || `Untitled ${entry.kind}`}</span>
                <span className="gs-saved-state">{selected === "edit" ? "Draft" : formatSalesAmount(guestSaleTotals(fields).total)}</span>
              </button>
            </li>;
          })}
        </ul>
      </> : <p>{`Your ${record.kind}s will appear here as you write them.`}</p>}
    </section> : revision ? <GuestSalesReview record={record} revision={revision} actionsRef={reviewActions} invitation={invitation}
      onDownload={() => downloadCopy("record")} afterDownload={recordCopyDetails}
      onRevise={() => setView("edit")}
      onConvert={!invitation && record.kind === "estimate" && revision.revision === record.revisions.length ? convert : undefined}
      onSelectRevision={setView} /> :
      <ServiceSaleEditor record={record} key={record.id} onDownload={() => downloadCopy("record")} afterDownload={recordCopyDetails} onChange={draft => {
        persist({ ...record, draft, updatedAt: new Date().toISOString() }, record);
      }} onReview={() => {
        try {
          const reviewed = reviewGuestSale(record);
          persist(reviewed, record);
          setView(reviewed.revisions.length);
        } catch (error) {
          setIssue(error instanceof Error ? error.message : "Check the customer and lines.");
        }
      }} />}
  </section>;
}
