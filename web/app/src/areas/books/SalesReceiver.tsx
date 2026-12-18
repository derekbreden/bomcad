import { useMemo, useRef, useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { bomcadApi, formatApiError } from "../../api/client";
import { formatShortDate } from "../../lib/format";
import { emitNavHints } from "../../lib/navHints";
import { ReceiveFrame, type ReceiverProps } from "../../receive/frame";
import { useAppState, useCapabilities } from "../../state/AppStateContext";
import { WorkspaceServiceSale } from "../operations/WorkspaceServiceSale";
import { useCatalog } from "../operations/useMaterialRecords";
import { formatSalesAmount, guestSaleTotals, type GuestSalesFields, type GuestSalesRecord } from "../operations/guest/guestSalesRecord";
import { mailable } from "../../lib/postalAddress";
import { ContactPickerField, useMasterContacts } from "./components/ContactsBookPanel";
import { contactKey, personKey } from "./customerMatch";
import {
  catalogMatch, needsSalesReview, readCustomerDocument, saveWorkspaceSale, workspaceSalesCopy,
  type CatalogItem, type WorkspaceSalesCustomer,
} from "./workspaceSalesCopy";

interface InvoiceRow {
  invoice_id: string;
  estimate_id?: string;
  customer_id: string;
  customer_name: string;
  customer_document?: unknown;
}

/** The customer an earlier copy of this work was saved under, and the quote an invoice bills. */
async function checkAssignedCustomer(tenant: string, company: string, record: GuestSalesRecord) {
  const estimateId = record.kind === "estimate" ? record.id : record.from;
  const [{ quotes }, { invoices }] = await Promise.all([
    bomcadApi.listSalesQuotes(tenant, { company }),
    bomcadApi.booksOp<{ invoices: InvoiceRow[] }>(tenant, "books.invoices.list", { company, as_of: "9999-12-31" }),
  ]);
  const quote = estimateId ? quotes.find(row => row.id === estimateId) : undefined;
  const kept = (document: unknown) => Boolean(readCustomerDocument(document)?.editable_copy);
  const related = [
    ...invoices.filter(invoice => kept(invoice.customer_document) &&
      (invoice.invoice_id === record.id || (estimateId && invoice.estimate_id === estimateId)))
      .map(invoice => ({ id: invoice.invoice_id, customer: invoice.customer_id, name: invoice.customer_name, from: "invoice" })),
    ...(quote && kept(quote.customer_document) ? [{
      id: String(quote.id), customer: String(quote.customer_id), name: String(quote.offer_buyer ?? quote.customer_id), from: "estimate",
    }] : []),
  ];
  const first = related.find(row => row.id === record.id) ?? related[0];
  return {
    assigned: first && { id: first.customer, name: first.name, from: first.from },
    conflict: first && related.some(row => row.customer !== first.customer),
    quote: record.kind === "invoice" && quote ? String(quote.id) : undefined,
  };
}

/**
 * Brings an estimate or invoice into the workspace: an estimate becomes a quote with its customer
 * copy, an invoice is posted through the quote it bills or else to open balances, each under the
 * customer the person confirms. A draft opens in the workspace editor to finish first, so nothing
 * is saved from a copy nobody reviewed.
 */
export function SalesReceiver({ work, tenant, company, finish }: ReceiverProps<GuestSalesFields>) {
  const caps = useCapabilities();
  const { navigate } = useAppState();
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
  const catalog = useCatalog<CatalogItem>(tenant, "items", Boolean(record) && available && !invoice);
  const items = catalog.data ?? [];
  const copy = record?.draft;
  const addressed = copy && mailable(copy.address) ? books.data?.filter(contact =>
    contactKey(contact) === personKey(copy.customer, copy.address)) : undefined;
  const known = addressed?.length === 1 ? { id: addressed[0].id, name: addressed[0].name, from: "address" } : undefined;
  const assigned = customerLookup.data?.assigned ?? known;
  const choosingCustomer = customerLookup.isSuccess && !customerLookup.isFetching && !books.isPending && !catalog.isLoading;
  const quote = customerLookup.data?.quote;
  const needsCustomerConfirmation = assigned && (selectedCustomer
    ? selectedCustomer.id !== assigned.id
    : assigned.name !== copy?.customer.trim());
  const issue = checked.problem || (record && (
    company.currency !== "USD" ? "Choose a workspace that uses USD." :
    !available ? `Ask someone who can ${invoice ? "post invoices" : "save estimates"} in this workspace.` :
    customerLookup.isError ? "Couldn’t check the customer in this workspace." :
    customerLookup.data?.conflict ? "The saved estimate and invoice use different customer accounts." : ""
  ));
  const canSubmit = choosingCustomer && !issue && !needsCustomerConfirmation;

  const done = (saved: GuestSalesRecord) => {
    emitNavHints(saved.kind === "invoice"
      ? { "bomcad.books.focusInvoiceId": saved.id, "bomcad.books.invoiceDate": saved.draft.date }
      : { "bomcad.books.focusEstimateId": saved.id });
    navigate("books.money-in");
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
      await saveWorkspaceSale(queryClient, tenant, company.code, record, { customer, items, quote });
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
    customer={editing.customer} quote={quote} importing onClose={() => setEditing(undefined)} onSaved={done} />;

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
      {customerLookup.isFetching && !customerLookup.data && <p role="status">Checking the customer…</p>}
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
        <ContactPickerField kind="customers" company={company.code} label="Customer"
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
              <td data-label="Work">{line.description}
                {!invoice && catalogMatch(line, items) && <div className="cell-muted">{catalogMatch(line, items)?.sku || catalogMatch(line, items)?.id}</div>}</td>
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
      {invoice && !needsReview && <p>{quote ? `Posting bills estimate ${quote} and adds the invoice to open balances in ${company.name}.`
        : `Posting adds the invoice to open balances in ${company.name}.`}</p>}
    </section>}
    {(issue || error) && <p role="alert">{issue || error}</p>}
    {customerLookup.isError && <button type="button" className="btn" onClick={() => void customerLookup.refetch()}>Try again</button>}
  </ReceiveFrame>;
}
