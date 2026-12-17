import { useRef, useState } from "react";
import { useQueryClient } from "@tanstack/react-query";
import { formatApiError } from "../../api/client";
import { DrawerModal } from "../../components/DrawerModal";
import { ContactPickerField, contactIdForName } from "../books/components/ContactsBookPanel";
import { saveWorkspaceSale, type WorkspaceSalesCustomer } from "../books/workspaceSalesCopy";
import { ServiceSaleEditor } from "./ServiceSaleEditor";
import { salesCopyBody } from "./SalesCustomerCopy";
import { guestCustomerCopy } from "./guest/guestSalesCopy";
import { sameFields } from "../../kept/work";
import {
  formatSalesAmount, guestSaleTotals, reviewGuestSale,
  type GuestSalesFields, type GuestSalesRecord,
} from "./guest/guestSalesRecord";
import "./SalesQuotes.css";
import "./SalesCustomerCopy.css";
import "./guest/guestSales.css";

interface Props {
  open?: boolean;
  tenant: string;
  company: string;
  record: GuestSalesRecord;
  customer?: WorkspaceSalesCustomer;
  /** A record brought in from the browser tool, finished here before it is saved. */
  importing?: boolean;
  onClose: () => void;
  onSaved?: (record: GuestSalesRecord) => void;
  onQuantityQuote?: () => void;
}

export function WorkspaceServiceSale({ open = true, tenant, company, record, customer, importing = false, onClose, onSaved, onQuantityQuote }: Props) {
  const [draft, setDraft] = useState(record.draft);
  const [selectedCustomer, setSelectedCustomer] = useState(customer);
  const [review, setReview] = useState<GuestSalesRecord>();
  const [error, setError] = useState("");
  const [busy, setBusy] = useState(false);
  const saving = useRef(false);
  const submitted = useRef<GuestSalesRecord>(undefined);
  const client = useQueryClient();
  const invoice = record.kind === "invoice";
  const revising = !importing && record.revisions.length > 0;
  const editing = { ...record, draft };
  const close = () => { if (!saving.current) onClose(); };

  function change(fields: GuestSalesFields) {
    if (fields.customer !== draft.customer && !customer) setSelectedCustomer(undefined);
    submitted.current = undefined;
    setError("");
    setDraft(fields);
  }

  async function save(reviewed: GuestSalesRecord) {
    if (saving.current) return;
    saving.current = true;
    submitted.current = reviewed;
    setError("");
    setBusy(true);
    try {
      const destination = selectedCustomer ?? (importing ? undefined : { id: contactIdForName("customers", reviewed.draft.customer) });
      await saveWorkspaceSale(client, tenant, company, reviewed, destination);
      onSaved?.(reviewed);
      onClose();
    } catch (problem) {
      setError(formatApiError(problem).message);
    } finally {
      saving.current = false;
      setBusy(false);
    }
  }

  function reviewEntries() {
    if (revising && sameFields(record.draft, draft)) {
      close();
      return;
    }
    const reviewed = submitted.current ?? reviewGuestSale(editing);
    if (invoice) {
      if (guestSaleTotals(reviewed.draft).total <= 0n) {
        setError("Enter a total above $0 before posting the invoice.");
        return;
      }
      setReview(reviewed);
    } else {
      void save(reviewed);
    }
  }

  const version = review?.revisions.at(-1);
  const document = review && version && guestCustomerCopy(review, version);
  const title = document ? "Review invoice" : importing ? `Edit ${record.kind}`
    : !invoice && revising ? "Revise estimate" : `New ${record.kind}`;
  return <DrawerModal open={open} title={title} subtitle={record.id} width="xl"
    testId={invoice ? "service-invoice-drawer" : revising ? undefined : "create-estimate-drawer"}
    onClose={close}
    footer={document && review && <>
      <button type="button" className="btn" disabled={busy} onClick={() => setReview(undefined)}>Back to invoice</button>
      <button type="button" className="btn btn-primary" disabled={busy} onClick={() => void save(review)}>
        {busy ? "Posting…" : "Post invoice · " + formatSalesAmount(guestSaleTotals(review.draft).total)}
      </button>
    </>}>
    <div className="guest-sales">
      {error && <p className="gs-issue" role="alert">{error}</p>}
      {document
        ? <article className="sq-paper customer-copy" aria-label="Customer invoice" dangerouslySetInnerHTML={{ __html: salesCopyBody(document) }}/>
        : <ServiceSaleEditor record={editing} busy={busy} onReview={reviewEntries} onChange={change}
          customerLocked={Boolean(customer)}
          customerChoice={!customer && <ContactPickerField kind="customers" company={company} label="Choose an existing customer"
            allowCreate={false} emptyOption="Use the name entered above" selectedId={selectedCustomer?.id}
            onClear={() => setSelectedCustomer(undefined)} onSelect={contact => {
              change({ ...draft, customer: contact.name });
              setSelectedCustomer(contact);
            }}/>}
          submitLabel={invoice ? "Review invoice" : revising ? "Save revision" : "Save estimate"}
          actions={onQuantityQuote && <button type="button" className="btn-link" disabled={busy}
            onClick={onQuantityQuote}>Quote quantity options</button>} />}
    </div>
  </DrawerModal>;
}
