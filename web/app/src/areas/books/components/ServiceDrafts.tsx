import { createPortal } from "react-dom";
import { useState } from "react";
import { ArrowRight, Check, Printer } from "lucide-react";
import { useQueryClient } from "@tanstack/react-query";
import { bomcadApi, formatApiError } from "../../../api/client";
import { DrawerModal } from "../../../components/DrawerModal";
import { useOpenRecord } from "../../../components/RecordLink";
import { inBrowserSample } from "../../../lib/browserSample";
import { formatMoney, formatShortDate, parseDecimal, todayIsoDate } from "../../../lib/format";
import { useAppState, useCapabilities } from "../../../state/AppStateContext";
import { visitTerms } from "../../issues/visitDates";
import { VisitProof } from "../../issues/VisitProof";
import { readyToInvoice, sampleWork, useJobs, visitWhen, type Job } from "../../issues/work";
import "../../issues/work.css";

function dueDate(issued: string, days: number) {
  const date = new Date(issued + "T00:00:00Z");
  if (!Number.isFinite(date.getTime())) return "";
  date.setUTCDate(date.getUTCDate() + days);
  return date.toISOString().slice(0, 10);
}

interface PostedInvoice {
  id: string;
  issueDate: string;
  balanceDue: string;
  payments?: { date: string; amount: string }[];
}

function ServiceInvoice({ job, issued, onClose, onPosted }: {
  job: Job; issued?: PostedInvoice; onClose: () => void; onPosted: (date: string, id: string) => void;
}) {
  const { activeTenant, activeTenantObj } = useAppState();
  const caps = useCapabilities();
  const canPost = !issued && (inBrowserSample || (!caps.is_agent && (caps.can_post_invoice || caps.can_post_journal)));
  const [date, setDate] = useState(() => issued?.issueDate ?? [todayIsoDate(), job.visit.visit_date].sort()[1]);
  const [posting, setPosting] = useState(false);
  const [preview, setPreview] = useState(false);
  const [error, setError] = useState("");
  const client = useQueryClient();
  const openRecord = useOpenRecord();
  const visit = job.visit;
  const amount = (value: string) => formatMoney(value, job.currency);
  const due = dueDate(date, job.terms_days);
  const canPreview = !!due && date >= visit.visit_date;
  const post = async () => {
    if (!canPost || posting || !readyToInvoice(job) || !due) return;
    setPosting(true); setError("");
    try {
      const result = sampleWork ? (await sampleWork).invoice(visit.visit_id, date) : await bomcadApi.booksOp<{ invoices: { invoice_id: string }[] }>(activeTenant, "books.service.batch_invoice", {
        mode: "completed_visits", batch_id: `VISIT-${visit.visit_id}`, invoice_prefix: `INV-${visit.visit_id}`,
        filter_ids: [visit.visit_id], invoice_date: date, through_date: date, reviewed_total: job.total,
      });
      const posted = result.invoices[0];
      if (!posted) throw new Error("This visit has no invoiceable charges.");
      await Promise.all(["books-invoices", "books-visits", "books-routes", "statements", "overview", "service-jobs", "books-service-profitability"].map((name) =>
        client.invalidateQueries({ queryKey: [name, activeTenant] })));
      onPosted(date, posted.invoice_id);
      onClose();
    } catch (err) {
      setError(formatApiError(err).message);
      void client.invalidateQueries({ queryKey: ["service-jobs", activeTenant] });
      setPosting(false);
    }
  };

  const documentCopy = <>
    <header>
      <div><b>{activeTenantObj?.legal_name}</b><h1>{inBrowserSample ? "Sample invoice" : "Draft invoice"}</h1></div>
      <strong>{issued?.id ?? "Draft"} · Not for payment</strong>
    </header>
    <section>
      <div>
        <small>Prepared for</small><h2>{job.customer}</h2>
        {job.location && job.location !== job.customer && <p>{job.location}</p>}
        <p>Job {visit.visit_id} · Visit on {formatShortDate(visit.visit_date, true)}</p>
      </div>
      <div><small>Invoice date</small><p>{formatShortDate(date, true)}</p><small>{visitTerms(job.terms_days)}</small><p>{formatShortDate(due, true)}</p></div>
    </section>
    <div className="service-invoice-lines">
      <table>
        <thead><tr><th>Service</th><th>Quantity</th><th>Rate</th><th>Amount</th></tr></thead>
        <tbody>{job.lines.map((line, index) => (
          <tr key={index}><td>{line.description}</td><td>{parseDecimal(line.quantity)}</td><td>{amount(line.unit_price)}</td><td>{amount(line.amount)}</td></tr>
        ))}</tbody>
      </table>
    </div>
    <footer>
      <p><span>Subtotal</span>{amount(job.subtotal)}</p>
      <p><span>Sales tax</span>{amount(job.tax_amount)}</p>
      <p><span>Total · {job.currency}</span>{amount(job.total)}</p>
      {issued?.payments?.map((paid, i) => (
        <p key={i}><span>Paid {formatShortDate(paid.date, true)}</span>{amount(paid.amount)}</p>
      ))}
      {issued && <p><span>Balance due</span>{amount(issued.balanceDue)}</p>}
    </footer>
  </>;
  const close = () => {
    if (posting) return;
    if (preview) setPreview(false);
    else onClose();
  };

  return (
    <DrawerModal open onClose={close} title={preview ? "Customer copy" : issued ? `Invoice ${issued.id}` : "Draft invoice"}
      subtitle={`Books · Job ${visit.visit_id}`} width="md" testId="job-invoice" footer={preview ? <>
        <button className="btn btn-ghost" type="button" onClick={close}>Back to draft</button>
        <button className="btn btn-primary" type="button" disabled={!canPreview} onClick={() => window.print()}>
          <Printer size={15} />Print draft
        </button>
      </> : <>
        <button className="btn btn-ghost" disabled={posting} onClick={onClose}>Close</button>
        {issued ? <button className="btn" type="button" onClick={() => window.print()} disabled={!canPreview}>
          <Printer size={15} />Print invoice
        </button> : <button className="btn" type="button" disabled={posting || !canPreview} onClick={() => setPreview(true)}>
          Preview customer copy
        </button>}
        {canPost && <button className="btn btn-primary" onClick={() => void post()} disabled={posting || !canPreview}>
            <Check size={15} />{posting ? "Posting…" : `Post invoice · ${amount(job.total)}`}
          </button>}
      </>}>
      {canPreview && createPortal(<article className="service-print">{documentCopy}</article>, document.body)}
      {preview ? <article className="service-invoice-copy">{documentCopy}</article> :
      <article className="work-detail">
        <div><h2>{job.customer}</h2>{job.location && <p>{job.location}</p>}<p>Visit · {visitWhen(visit)}</p></div>
        <div className="work-row">
          <label className="field">Invoice date<input className="input" type="date" value={date} min={visit.visit_date} required
            disabled={posting || !canPost} onChange={(e) => setDate(e.target.value)} /></label>
          <div><small>{visitTerms(job.terms_days)}</small><h3>{formatShortDate(due, true)}</h3></div>
        </div>
        {date && date < visit.visit_date && <p role="alert">Choose the visit date or later.</p>}
        {job.lines.map((line, index) => (
          <div className="work-row work-line" key={index}>
            <div><h3>{line.description}</h3>
              <small>{parseDecimal(line.quantity)} × {amount(line.unit_price)}</small>
            </div>
            <strong className="num">{amount(line.amount)}</strong>
          </div>
        ))}
        <div className="work-form work-line">
          <div className="work-row"><span>Subtotal</span><span className="num">{amount(job.subtotal)}</span></div>
          <div className="work-row"><span>Sales tax</span><span className="num">{amount(job.tax_amount)}</span></div>
          <div className="work-row"><h3>Invoice total</h3><h2 className="num">{amount(job.total)}</h2></div>
          {issued?.payments?.map((paid, i) => (
            <div className="work-row" key={i}><span>Paid {formatShortDate(paid.date, true)}</span><span>{amount(paid.amount)}</span></div>
          ))}
          {issued && <div className="work-row"><h3>Balance due</h3><strong>{amount(issued.balanceDue)}</strong></div>}
        </div>
        <VisitProof job={job} />
        <button className="work-related" onClick={() => { onClose(); openRecord("service_visit", visit.visit_id); }}>
          <span><small>Open job {visit.visit_id} · {visitWhen(visit)}</small>{job.name}</span><ArrowRight size={16} />
        </button>
        {error && <p role="alert">{error}</p>}
      </article>}
    </DrawerModal>
  );
}

export function ServiceDrafts({ selected, onSelect, issued, onPosted }: {
  onPosted: (date: string, id: string) => void;
  selected: string; onSelect: (id: string) => void; issued?: PostedInvoice;
}) {
  const { navigate } = useAppState();
  const jobs = useJobs();
  const drafts = jobs.data?.filter(readyToInvoice) ?? [];
  const job = issued ? jobs.data?.find(({ visit }) => visit.billed_invoice_id === issued.id) : drafts.find(({ visit }) => visit.visit_id === selected);
  if (jobs.isError) return <p role="alert">Couldn’t load draft invoices. <button className="btn-link" onClick={() => void jobs.refetch()}>Try again</button></p>;
  if (!drafts.length && !job) {
    if (!inBrowserSample || jobs.isLoading || jobs.data?.some(j => j.visit.billed_invoice_id)) return null;
    const pending = jobs.data?.find(j => j.visit.status === "scheduled");
    return <section className="card work-note work-row">
      <div><h2>Ready to bill a job?</h2><p>Completed visits appear here for review.</p></div>
      {pending && <button type="button" className="btn btn-primary" onClick={() => navigate("work/jobs/" + pending.visit.visit_id)}>
        {pending.name} <ArrowRight size={14} />
      </button>}
    </section>;
  }
  return <>
    {drafts.length > 0 && <section className="card">
      <div className="card-header"><h2 className="card-title">Drafts from completed visits</h2><span className="cell-muted">{drafts.length}</span></div>
      {drafts.map((entry) => (
        <button key={entry.visit.visit_id} className="work-related" onClick={() => onSelect(entry.visit.visit_id)}>
          <span><small>{visitWhen(entry.visit)} · {entry.name}</small>{entry.customer}</span>
          <strong className="num">{formatMoney(entry.total, entry.currency)}</strong>
        </button>
      ))}
    </section>}
    {job && <ServiceInvoice key={job.visit.visit_id} job={job} issued={issued} onPosted={onPosted} onClose={() => onSelect("")} />}
  </>;
}
