import { useMemo, useRef, useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { bomcadApi, formatApiError } from "../../api/client";
import { useOpenRecord } from "../../components/RecordLink";
import { formatShortDate } from "../../lib/format";
import { emitNavHints } from "../../lib/navHints";
import { ReceiveFrame, type ReceiverProps } from "../../receive/frame";
import { useAppState, useCapabilities } from "../../state/AppStateContext";
import { WorkspaceServiceSale } from "../operations/WorkspaceServiceSale";
import { formatSalesAmount, guestSaleTotals, type GuestSalesFields, type GuestSalesRecord } from "../operations/guest/guestSalesRecord";
import { mailable } from "../../lib/postalAddress";
import { ContactPickerField, useMasterContacts } from "./components/ContactsBookPanel";
import { contactKey, personKey } from "./customerMatch";
import { needsSalesReview, readCustomerDocument, saveWorkspaceSale, workspaceSalesCopy, type WorkspaceSalesCustomer } from "./workspaceSalesCopy";

interface WorkspaceSaleRow {
  estimate_id?: string;
  invoice_id?: string;
  customer_id: string;
  customer_name: string;
  customer_document?: unknown;
}

async function checkAssignedCustomer(tenant: string, company: string, record: GuestSalesRecord) {
  const estimateId = record.kind === "estimate" ? record.id : record.from;
  const [estimates, { invoices }] = await Promise.all([
    estimateId ? bomcadApi.booksOp<WorkspaceSaleRow[]>(tenant, "books.estimates.list", { company }) : [],
    bomcadApi.booksOp<{ invoices: WorkspaceSaleRow[] }>(tenant, "books.invoices.list", { company, as_of: "9999-12-31" }),
  ]);
  const related = [
    ...estimates.filter(estimate => estimate.estimate_id === estimateId),
    ...invoices.filter(invoice => invoice.invoice_id === record.id || (estimateId && invoice.estimate_id === estimateId)),
  ].filter(row => readCustomerDocument(row.customer_document)?.editable_copy);
  const first = related.find(row => (row.invoice_id ?? row.estimate_id) === record.id) ?? related[0];
  return {
    assigned: first && {
      id: first.customer_id,
      name: first.customer_name,
      from: first.invoice_id ? "invoice" : "estimate",
    },
    conflict: first && related.some(row => row.customer_id !== first.customer_id),
  };
}

/**
 * Brings an estimate or invoice into Books: an estimate is saved, an invoice is posted to open
 * balances, each under the customer the person confirms. A draft opens in the workspace editor
 * to finish first, so Books never takes a copy nobody reviewed.
 */
export function SalesReceiver({ work, tenant, company, finish }: ReceiverProps<GuestSalesFields>) {
  const caps = useCapabilities();
  const { navigate } = useAppState();
  const openRecord = useOpenRecord();
  const queryClient = useQueryClient();
  const [selectedCustomer, setSelectedCustomer] = useState<WorkspaceSalesCustomer>();
  const [editing, setEditing] = useState<{ record: GuestSalesRecord; customer?: WorkspaceSalesCustomer }>();
  const [error, setError] = useState("");
  const [busy, setBusy] = useState(false);
  const saving = useRef(false);
  const checked = useMemo(() => {
    try {
      return { record: workspaceSalesCopy(work, { allowDraft: true }) };
    } catch (err) {
      return { problem: formatApiError(err).message };
    }
  }, [work]);
  const record = checked.record;

  const canPostAr = caps.can_post_invoice || caps.can_post_journal;
  const invoice = record?.kind === "invoice";
  const needsReview = record && needsSalesReview(record);
  const available = invoice ? canPostAr : caps.can_write_sales || canPostAr;
  const customerLookup = useQuery({
    queryKey: ["workspace-sales-customer", tenant, company.code, record?.id, record?.from],
    queryFn: () => checkAssignedCustomer(tenant, company.code, record!),
    enabled: Boolean(record) && available && company.currency === "USD",
    retry: false,
  });
  const books = useMasterContacts("customers", Boolean(record) && available, company.code);
  const copy = record?.draft;
  const addressed = copy && mailable(copy.address) ? books.data?.filter(contact =>
    contactKey(contact) === personKey(copy.customer, copy.address)) : undefined;
  const known = addressed?.length === 1 ? { id: addressed[0].id, name: addressed[0].name, from: "address" } : undefined;
  const assigned = customerLookup.data?.assigned ?? known;
  const choosingCustomer = customerLookup.isSuccess && !customerLookup.isFetching && !books.isPending;
  const needsCustomerConfirmation = assigned && (selectedCustomer
    ? selectedCustomer.id !== assigned.id
    : assigned.name !== copy?.customer.trim());
  const issue = checked.problem || (record && (
    company.currency !== "USD" ? "Choose a workspace that uses USD." :
    !available ? `Ask someone who can ${invoice ? "post invoices" : "save estimates"} in this workspace.` :
    customerLookup.isError ? "Couldn’t check the customer in Books." :
    customerLookup.data?.conflict ? "The saved estimate and invoice use different customer accounts in Books." : ""
  ));
  const canSubmit = choosingCustomer && !issue && !needsCustomerConfirmation;

  const done = (saved: GuestSalesRecord) => {
    if (saved.kind === "invoice") {
      emitNavHints({ "bomcad.books.focusInvoiceId": saved.id, "bomcad.books.invoiceDate": saved.draft.date });
      navigate("books.money-in");
    } else {
      openRecord("quote", saved.id);
    }
    finish();
  };
  const submit = async () => {
    if (!record || !canSubmit || saving.current) return;
    const customer = assigned ?? selectedCustomer;
    if (needsReview) {
      setEditing({ record, customer });
      return;
    }
    saving.current = true;
    setBusy(true);
    setError("");
    try {
      await saveWorkspaceSale(queryClient, tenant, company.code, record, customer);
      done(record);
    } catch (err) {
      setError(formatApiError(err).message);
      void customerLookup.refetch();
    } finally {
      saving.current = false;
      setBusy(false);
    }
  };

  if (editing) return <WorkspaceServiceSale open tenant={tenant} company={company.code} record={editing.record}
    customer={editing.customer} importing onClose={() => setEditing(undefined)} onSaved={done} />;

  const totals = copy && guestSaleTotals(copy);
  return <ReceiveFrame busy={busy} actions={record &&
    <button type="button" className="btn btn-primary" disabled={busy || !canSubmit} onClick={() => void submit()}>
      {busy ? "Saving…" : needsReview ? "Continue editing" : invoice ? "Post invoice" : "Save estimate"}
    </button>}>
    {copy && totals && <section aria-label={invoice ? "Invoice details" : "Estimate details"}>
      <h3>{copy.job || copy.customer}</h3>
      <p className="cell-muted">
        {copy.job ? copy.customer + " · " : ""}{formatShortDate(copy.date, true)}
        {record.revisions.length > 1 ? ` · Revision ${record.revisions.length}` : ""}
      </p>
      {customerLookup.isFetching && !customerLookup.data && <p role="status">Checking the customer in Books…</p>}
      {choosingCustomer && !issue && (assigned ? <div className="field">
        <span>{assigned.from === "address" ? "Customer at this address" : "Customer from the saved " + assigned.from}</span>
        <strong>{assigned.name}</strong>
        {needsCustomerConfirmation && <div>
          <button type="button" className="btn" disabled={busy} onClick={() => {
            setSelectedCustomer(assigned);
            setError("");
          }}>Use {assigned.name}</button>
        </div>}
      </div> : <fieldset className="receive-fields" disabled={busy}>
        <ContactPickerField kind="customers" company={company.code} label="Customer in Books"
          testId="workspace-sales-customer" selectedId={selectedCustomer?.id}
          emptyOption={copy.customer.trim() ? `Use ${copy.customer} from the copy` : "Enter the customer in the editor"} allowCreate={false}
          onSelect={customer => { setSelectedCustomer(customer); setError(""); }}
          onClear={() => { setSelectedCustomer(undefined); setError(""); }} />
      </fieldset>)}
      <div className="table-wrap">
        <table className="data-table stack-on-phone">
          <thead><tr><th>Work</th><th>Quantity</th><th className="align-right">Amount</th></tr></thead>
          <tbody>
            {copy.lines.map((line, index) => <tr key={index}>
              <td data-label="Work">{line.description}</td>
              <td data-label="Quantity">{line.quantity} {line.unit}</td>
              <td data-label="Amount" className="align-right money">{totals.amounts[index] === null
                ? "—" : formatSalesAmount(totals.amounts[index] ?? 0n)}</td>
            </tr>)}
            {Boolean(totals.tax) && <tr><td colSpan={2}>Tax</td>
              <td className="align-right money">{formatSalesAmount(totals.tax ?? 0n)}</td></tr>}
            <tr><th colSpan={2}>{totals.complete ? "Total" : "Subtotal"}</th><td className="align-right money">
              {totals.amounts.some(amount => amount !== null)
                ? formatSalesAmount(totals.complete ? totals.total : totals.subtotal) : "—"}</td></tr>
          </tbody>
        </table>
      </div>
      {invoice && !needsReview && <p>Posting adds the invoice to open balances in {company.name}.</p>}
    </section>}
    {(issue || error) && <p role="alert">{issue || error}</p>}
    {customerLookup.isError && <button type="button" className="btn" onClick={() => void customerLookup.refetch()}>Try again</button>}
  </ReceiveFrame>;
}
