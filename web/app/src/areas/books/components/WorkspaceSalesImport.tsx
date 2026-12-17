import { useEffect, useRef, useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { bomcadApi, formatApiError } from "../../../api/client";
import { DrawerModal } from "../../../components/DrawerModal";
import { formatShortDate } from "../../../lib/format";
import { finishSalesWorkspaceCopy, requestSalesWorkspaceCopy } from "../../../lib/salesWorkspaceTransfer";
import { readWorkInput, workFileTypes } from "../../../kept/open";
import { WorkspaceServiceSale } from "../../operations/WorkspaceServiceSale";
import { formatSalesAmount, guestSaleTotals, salesKinds, type GuestSalesRecord } from "../../operations/guest/guestSalesRecord";
import { needsSalesReview, readCustomerDocument, saveWorkspaceSale, workspaceSalesCopy, type WorkspaceSalesCustomer } from "../workspaceSalesCopy";
import { ContactPickerField } from "./ContactsBookPanel";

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

interface WorkspaceSalesImportProps {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  onSaved: (record: GuestSalesRecord) => void;
  tenant: string;
  company: string;
  companyName: string;
  currency: string;
  canSaveEstimate: boolean;
  canPostInvoice: boolean;
}

export function WorkspaceSalesImport({
  open, onOpenChange, onSaved, tenant, company, companyName, currency, canSaveEstimate, canPostInvoice,
}: WorkspaceSalesImportProps) {
  const [record, setRecord] = useState<GuestSalesRecord>();
  const [selectedCustomer, setSelectedCustomer] = useState<WorkspaceSalesCustomer>();
  const [editing, setEditing] = useState<{ record: GuestSalesRecord; customer?: WorkspaceSalesCustomer }>();
  const [error, setError] = useState("");
  const [busy, setBusy] = useState(false);
  const saving = useRef(false);
  const fileRead = useRef(0);
  const picker = useRef<HTMLInputElement>(null);
  const queryClient = useQueryClient();

  function load(value: unknown) {
    fileRead.current++;
    setRecord(undefined);
    setEditing(undefined);
    setSelectedCustomer(undefined);
    setError("");
    try {
      setRecord(workspaceSalesCopy(value, { allowDraft: true }));
    } catch (err) {
      setError(formatApiError(err).message);
    }
  }

  useEffect(() => requestSalesWorkspaceCopy(tenant, file => {
    try {
      load(JSON.parse(file));
    } catch {
      load(undefined);
    }
    onOpenChange(true);
  }, message => {
    setError(message);
    onOpenChange(true);
  }), [onOpenChange, tenant]);

  const close = () => {
    if (saving.current) return;
    finishSalesWorkspaceCopy();
    fileRead.current++;
    setRecord(undefined);
    setEditing(undefined);
    setSelectedCustomer(undefined);
    setError("");
    onOpenChange(false);
  };

  const invoice = record?.kind === "invoice";
  const needsReview = record && needsSalesReview(record);
  const available = invoice ? canPostInvoice : canSaveEstimate;
  const copy = record?.draft;
  const customerLookup = useQuery({
    queryKey: ["workspace-sales-customer", tenant, company, record?.id, record?.from],
    queryFn: () => checkAssignedCustomer(tenant, company, record!),
    enabled: open && Boolean(record) && available && currency === "USD",
    retry: false,
  });
  const assigned = customerLookup.data?.assigned;
  const choosingCustomer = customerLookup.isSuccess && !customerLookup.isFetching;
  const needsCustomerConfirmation = assigned && (selectedCustomer
    ? selectedCustomer.id !== assigned.id
    : assigned.name !== copy?.customer.trim());
  const issue = record && (
    currency !== "USD" ? "Choose a workspace that uses USD." :
    !available ? `Ask someone who can ${invoice ? "post invoices" : "save estimates"} in this workspace.` :
    customerLookup.isError ? "Couldn’t check the customer in Books." :
    customerLookup.data?.conflict ? "The saved estimate and invoice use different customer accounts in Books." : ""
  );
  const canSubmit = choosingCustomer && !issue && !needsCustomerConfirmation;
  const finish = (saved: GuestSalesRecord) => {
    finishSalesWorkspaceCopy();
    setRecord(undefined);
    setEditing(undefined);
    onOpenChange(false);
    onSaved(saved);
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
      await saveWorkspaceSale(queryClient, tenant, company, record, customer);
      finish(record);
    } catch (err) {
      setError(formatApiError(err).message);
      void customerLookup.refetch();
    } finally {
      saving.current = false;
      setBusy(false);
    }
  };

  if (editing) return <WorkspaceServiceSale open={open} tenant={tenant} company={company} record={editing.record}
    customer={editing.customer} importing onClose={() => setEditing(undefined)} onSaved={finish} />;

  const totals = copy && guestSaleTotals(copy);
  return <DrawerModal
    open={open}
    onClose={close}
    title={record ? (invoice ? "Bring in an invoice" : "Bring in an estimate") : "Bring in an estimate or invoice"}
    subtitle={companyName}
    testId="workspace-sales-import"
    footer={record && <>
      <button type="button" className="btn" disabled={busy} onClick={close}>Cancel</button>
      <button type="button" className="btn btn-primary" disabled={busy || !canSubmit} onClick={() => void submit()}>
        {busy ? "Saving…" : needsReview ? "Continue editing" : invoice ? "Post invoice" : "Save estimate"}
      </button>
    </>}
  >
    {!copy && <p>Choose the PDF of an estimate or invoice made with Bomcad.</p>}
    {copy && totals && <section aria-label={invoice ? "Invoice details" : "Estimate details"}>
      <h3>{copy.job || copy.customer}</h3>
      <p className="cell-muted">
        {copy.job ? copy.customer + " · " : ""}{formatShortDate(copy.date, true)}
        {record && record.revisions.length > 1 ? ` · Revision ${record.revisions.length}` : ""}
      </p>
      {customerLookup.isFetching && !customerLookup.data && <p role="status">Checking the customer in Books…</p>}
      {choosingCustomer && !issue && (assigned ? <div className="field">
        <span>Customer from the saved {assigned.from}</span>
        <strong>{assigned.name}</strong>
        {needsCustomerConfirmation && <div>
          <button type="button" className="btn" disabled={busy} onClick={() => {
            setSelectedCustomer(assigned);
            setError("");
          }}>Use {assigned.name}</button>
        </div>}
      </div> : <fieldset disabled={busy}>
        <ContactPickerField kind="customers" company={company} label="Customer in Books"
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
      {invoice && !needsReview && <p>Posting adds the invoice to open balances in {companyName}.</p>}
    </section>}
    {(issue || error) && <p role="alert">{issue || error}</p>}
    {customerLookup.isError && <button type="button" className="btn" onClick={() => void customerLookup.refetch()}>Try again</button>}
    <input ref={picker} type="file" hidden accept={workFileTypes} aria-label="Estimate or invoice PDF"
      onChange={e => {
        const file = e.currentTarget.files?.[0];
        e.currentTarget.value = "";
        if (!file) return;
        const reading = ++fileRead.current;
        setRecord(undefined);
        setError("");
        void readWorkInput(file, salesKinds).then(work => {
          if (fileRead.current === reading) load(work);
        }, () => {
          if (fileRead.current === reading) setError("The browser couldn’t read that file.");
        });
      }} />
    <button type="button" className="btn" disabled={busy} onClick={() => picker.current?.click()}>
      {copy ? "Choose another PDF" : "Choose PDF"}
    </button>
  </DrawerModal>;
}
