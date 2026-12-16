import { useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { bomcadApi, formatApiError } from "../../api/client";
import { DrawerModal } from "../../components/DrawerModal";
import { formatShortDate, todayIsoDate } from "../../lib/format";
import type { CrmActivity } from "../../types/domain";
import { estimateRequestKind, estimateRequestsKey, type QuoteSeed, type SalesCustomer } from "./SalesQuoteModel";
import { NewCustomer } from "./SalesQuoteRecords";

export interface EstimateRequestScope {
  tenant: string;
  company: string;
  live: boolean;
  customers: SalesCustomer[];
  onQuote: (request: QuoteSeed) => void;
}

export function EstimateRequests({
  scope, canWrite, creating, onClose, search,
}: {
  scope: EstimateRequestScope;
  canWrite: boolean;
  creating: boolean;
  onClose: () => void;
  search: string;
}) {
  const { tenant, company, live, customers, onQuote } = scope;
  const client = useQueryClient();
  const key = estimateRequestsKey(tenant, company);
  const [selected, setSelected] = useState<CrmActivity>();
  const requests = useQuery({
    queryKey: key,
    queryFn: async () => {
      if (!live) return [];
      const result = await bomcadApi.listCrmFollowUps(tenant, company);
      return (result.follow_ups ?? []).filter((row) => row.kind === estimateRequestKind);
    },
    staleTime: live ? undefined : Infinity,
    gcTime: live ? undefined : Infinity,
    retry: false,
  });
  const rows = (requests.data ?? [])
    .filter((row) => [row.subject, row.customer_name, row.summary].some(
      (value) => value?.toLowerCase().includes(search),
    ))
    .sort((a, b) => Number(!a.follow_up_due_date) - Number(!b.follow_up_due_date)
      || (a.follow_up_due_date ?? "").localeCompare(b.follow_up_due_date ?? ""));

  const close = () => {
    setSelected(undefined);
    onClose();
  };

  function saveInList(row: CrmActivity, completed: boolean) {
    client.setQueryData<CrmActivity[]>(key, (current) => [
      ...(!completed ? [row] : []),
      ...(current ?? []).filter(({ id }) => id !== row.id),
    ]);
    if (live) {
      void client.invalidateQueries({ queryKey: ["crm-follow-ups", tenant] });
      void client.invalidateQueries({ queryKey: ["crm-activities", tenant, row.customer_id] });
    }
    close();
  }

  return <>
    {requests.isError && <p role="alert">Couldn’t load estimates to price. <button type="button" className="btn-link"
      onClick={() => void requests.refetch()}>Try again</button></p>}
    {search && !!requests.data?.length && rows.length === 0 && <p role="status">No matching estimate requests.</p>}
    {rows.length > 0 && <section className="card sq-estimate-requests">
      <div className="card-header"><h2 className="card-title">Estimates to price</h2></div>
      <div className="table-wrap">
        <table className="data-table stack-on-phone">
          <thead><tr><th>Request</th><th>Promised by</th>{canWrite && <th className="align-right">Next step</th>}</tr></thead>
          <tbody>{rows.map((row) => (
            <tr key={row.id}>
              <td data-label="Request">
                {canWrite ? <button type="button" className="btn-link" onClick={() => setSelected(row)}>{row.subject}</button> : row.subject}
                <div className="cell-muted">{row.customer_name}</div>
              </td>
              <td data-label="Promised by">
                {row.follow_up_due_date ? <time dateTime={row.follow_up_due_date}
                  className={row.follow_up_due_date < todayIsoDate() ? "badge badge-red" : undefined}>
                  {formatShortDate(row.follow_up_due_date)}
                </time> : "—"}
              </td>
              {canWrite && <td data-label="Next step" className="align-right">
                {customers.some(({ id }) => id === row.customer_id) && <button type="button" className="btn-link"
                  onClick={() => onQuote({ customerId: row.customer_id, title: row.subject })}>Start quote</button>}
              </td>}
            </tr>
          ))}</tbody>
        </table>
      </div>
    </section>}
    {(creating || selected) && canWrite && <RequestEditor key={selected?.id ?? "new"} scope={scope} initial={selected}
      onClose={close} onSaved={saveInList} />}
  </>;
}

function RequestEditor({ scope, initial, onClose, onSaved }: {
  scope: EstimateRequestScope;
  initial?: CrmActivity;
  onClose: () => void;
  onSaved: (row: CrmActivity, completed: boolean) => void;
}) {
  const { tenant, company, live, customers } = scope;
  const [created, setCreated] = useState<SalesCustomer>();
  const available = created && !customers.some(({ id }) => id === created.id) ? [...customers, created] : customers;
  const [customerId, setCustomerId] = useState(initial?.customer_id ?? "");
  const [subject, setSubject] = useState(initial?.subject ?? "");
  const [summary, setSummary] = useState(initial?.summary ?? "");
  const [due, setDue] = useState(initial?.follow_up_due_date ?? "");
  const [newCustomer, setNewCustomer] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const customer = available.find(({ id }) => id === customerId);

  async function save(completed = false) {
    if (busy || !subject.trim() || !customerId || (!customer && !initial)) return;
    setError("");
    setBusy(true);
    try {
      const fields = { subject: subject.trim(), summary: summary.trim(), follow_up_due_date: due || null };
      const row = live
        ? initial
          ? await bomcadApi.patchCrmActivity(tenant, initial.id, {
              company, ...(completed ? { follow_up_completed: true } : fields),
            })
          : await bomcadApi.createCustomerActivity(tenant, customerId, { company, kind: estimateRequestKind, ...fields })
        : { ...fields, id: initial?.id ?? crypto.randomUUID(), kind: estimateRequestKind, customer_id: customerId,
            customer_name: customer?.name ?? initial?.customer_name ?? "" };
      onSaved(row, completed);
    } catch (err) {
      setError(formatApiError(err).message);
      setBusy(false);
    }
  }

  if (newCustomer) {
    return <NewCustomer live={live} tenant={tenant} company={company} customers={available}
      onClose={() => setNewCustomer(false)} onCreated={(contact) => {
        setCreated(contact);
        setCustomerId(contact.id);
        setNewCustomer(false);
      }} />;
  }

  return <DrawerModal open onClose={() => { if (!busy) onClose(); }} title={initial ? "Estimate request" : "Save an estimate request"} width="sm">
    <form className="sq-section" onSubmit={(event) => { event.preventDefault(); void save(); }}>
      <fieldset className="sq-fields" disabled={busy}>
        {!initial ? <div className="sq-field">
          <div className="sq-line-heading" style={{ margin: 0 }}>
            <label htmlFor="estimate-request-customer">Customer</label>
            <button type="button" className="btn-link" onClick={() => setNewCustomer(true)}>Add a customer</button>
          </div>
          <select id="estimate-request-customer" className="input" value={customerId} required onChange={(event) => setCustomerId(event.target.value)}>
            <option value="">Choose a customer</option>
            {available.map(({ id, name }) => <option key={id} value={id}>{name}</option>)}
          </select>
        </div> : <p>{initial.customer_name}</p>}
        <label className="sq-field">What are you estimating?
          <input className="input" autoFocus required value={subject} onChange={(event) => setSubject(event.target.value)} />
        </label>
        <label className="sq-field">Promised by
          <input className="input" type="date" value={due} onChange={(event) => setDue(event.target.value)} />
        </label>
        <label className="sq-field">Private notes
          <textarea className="input" rows={3} value={summary} onChange={(event) => setSummary(event.target.value)} />
        </label>
      </fieldset>
      {error && <p role="alert">{error}</p>}
      <div className="sq-actions">
        {initial && <button type="button" className="btn-link" disabled={busy} onClick={() => void save(true)}>Mark done</button>}
        <button type="button" className="btn" disabled={busy} onClick={onClose}>Cancel</button>
        <button type="submit" className="btn btn-primary" disabled={busy || !subject.trim() || !customerId}>
          {busy ? "Saving…" : initial ? "Save changes" : "Save request"}
        </button>
      </div>
    </form>
  </DrawerModal>;
}
