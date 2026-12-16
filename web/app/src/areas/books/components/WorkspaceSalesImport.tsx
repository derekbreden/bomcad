import { useEffect, useRef, useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { bomcadApi, formatApiError } from "../../../api/client";
import { DrawerModal } from "../../../components/DrawerModal";
import { formatShortDate } from "../../../lib/format";
import { finishSalesWorkspaceCopy, requestSalesWorkspaceCopy } from "../../../lib/salesWorkspaceTransfer";
import { formatSalesAmount, guestSaleTotals, type GuestSalesRecord } from "../../operations/guest/guestSalesRecord";
import { readCustomerDocument, workspaceSalesCopy, workspaceSalesRequest, type WorkspaceSalesCustomer } from "../workspaceSalesCopy";
import { ContactPickerField } from "./ContactsBookPanel";

interface WorkspaceSaleRow {
  estimate_id?: string;
  invoice_id?: string;
  customer_id: string;
  customer_name: string;
  customer_document?: unknown;
}

async function checkAssignedCustomer(tenant: string, company: string, record: GuestSalesRecord) {
  const estimateId = record.kind === "estimate" ? record.id : record.sourceEstimate;
  const [estimates, { invoices }] = await Promise.all([
    estimateId ? bomcadApi.booksOp<WorkspaceSaleRow[]>(tenant, "books.estimates.list", { company }) : [],
    bomcadApi.booksOp<{ invoices: WorkspaceSaleRow[] }>(tenant, "books.invoices.list", { company, as_of: "9999-12-31" }),
  ]);
  const related = [
    ...estimates.filter(estimate => estimate.estimate_id === estimateId),
    ...invoices.filter(invoice => invoice.invoice_id === record.id || (estimateId && invoice.estimate_id === estimateId)),
  ].filter(row => readCustomerDocument(row.customer_document)?.editable_copy?.format === "bomcad-sales");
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
  const [error, setError] = useState("");
  const [busy, setBusy] = useState(false);
  const saving = useRef(false);
  const fileRead = useRef(0);
  const picker = useRef<HTMLInputElement>(null);
  const queryClient = useQueryClient();

  function load(source: string) {
    fileRead.current++;
    setRecord(undefined);
    setSelectedCustomer(undefined);
    setError("");
    try {
      setRecord(workspaceSalesCopy(source));
    } catch (err) {
      setError(formatApiError(err).message);
    }
  }

  useEffect(() => requestSalesWorkspaceCopy(tenant, file => {
    load(file);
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
    setSelectedCustomer(undefined);
    setError("");
    onOpenChange(false);
  };

  const invoice = record?.kind === "invoice";
  const available = invoice ? canPostInvoice : canSaveEstimate;
  const copy = record?.draft;
  const customerLookup = useQuery({
    queryKey: ["workspace-sales-customer", tenant, company, record?.id, record?.sourceEstimate],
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
  const submit = async () => {
    if (!record || !canSubmit || saving.current) return;
    saving.current = true;
    setBusy(true);
    setError("");
    try {
      const { operation, payload } = workspaceSalesRequest(record, company, assigned ?? selectedCustomer);
      await bomcadApi.booksOp(tenant, operation, payload);
      finishSalesWorkspaceCopy();
      const keys = invoice
        ? ["books-invoices", "books-estimates", "statements", "overview"]
        : ["books-estimates", "sales-quotes", "master-quotes"];
      await Promise.all(keys.map(key => queryClient.invalidateQueries({ queryKey: [key, tenant] })));
      setRecord(undefined);
      onOpenChange(false);
      onSaved(record);
    } catch (err) {
      setError(formatApiError(err).message);
      void customerLookup.refetch();
    } finally {
      saving.current = false;
      setBusy(false);
    }
  };

  const totals = copy && guestSaleTotals(copy);
  return <DrawerModal
    open={open}
    onClose={close}
    title={record ? (invoice ? "Bring in an invoice" : "Bring in an estimate") : "Open an editable copy"}
    subtitle={companyName}
    testId="workspace-sales-import"
    footer={record && <>
      <button type="button" className="btn" disabled={busy} onClick={close}>Cancel</button>
      <button type="button" className="btn btn-primary" disabled={busy || !canSubmit} onClick={() => void submit()}>
        {busy ? "Saving…" : invoice ? "Post invoice" : "Save estimate"}
      </button>
    </>}
  >
    {!copy && <p>Choose a Bomcad estimate or invoice saved as an editable copy.</p>}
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
          emptyOption={`Use ${copy.customer} from the copy`} allowCreate={false}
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
              <td data-label="Amount" className="align-right money">{formatSalesAmount(totals.amounts[index] ?? 0n)}</td>
            </tr>)}
            {Boolean(totals.tax) && <tr><td colSpan={2}>Tax</td>
              <td className="align-right money">{formatSalesAmount(totals.tax ?? 0n)}</td></tr>}
            <tr><th colSpan={2}>Total</th><td className="align-right money">{formatSalesAmount(totals.total)}</td></tr>
          </tbody>
        </table>
      </div>
      {invoice && <p>Posting adds the invoice to open balances in {companyName}.</p>}
    </section>}
    {(issue || error) && <p role="alert">{issue || error}</p>}
    {customerLookup.isError && <button type="button" className="btn" onClick={() => void customerLookup.refetch()}>Try again</button>}
    <input ref={picker} type="file" hidden accept=".bomcad.json,.json,application/json" aria-label="Bomcad editable copy"
      onChange={e => {
        const file = e.currentTarget.files?.[0];
        e.currentTarget.value = "";
        if (!file) return;
        const reading = ++fileRead.current;
        setRecord(undefined);
        setError("");
        void file.text().then(source => {
          if (fileRead.current === reading) load(source);
        }, () => {
          if (fileRead.current === reading) setError("The browser couldn’t read that file.");
        });
      }} />
    <button type="button" className="btn" disabled={busy} onClick={() => picker.current?.click()}>
      {copy ? "Choose another file" : "Choose editable file"}
    </button>
  </DrawerModal>;
}
