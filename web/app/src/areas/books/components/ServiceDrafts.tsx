import { createPortal } from "react-dom";
import { useState } from "react";
import { ArrowRight, Check, Printer } from "lucide-react";
import { useQueryClient } from "@tanstack/react-query";
import { bomcadApi, formatApiError } from "../../../api/client";
import { DrawerModal } from "../../../components/DrawerModal";
import { useOpenRecord } from "../../../components/RecordLink";
import { inBrowserSample } from "../../../lib/browserSample";
import { countOf, formatMoney, formatShortDate, parseDecimal, todayIsoDate } from "../../../lib/format";
import { useAppState, useCapabilities } from "../../../state/AppStateContext";
import { useJobs, visitWhen, type Job } from "../../issues/work";
import "../../issues/work.css";

function dueDate(issued: string, days: number) {
  const date = new Date(issued + "T00:00:00Z");
  if (!Number.isFinite(date.getTime())) return "";
  date.setUTCDate(date.getUTCDate() + days);
  return date.toISOString().slice(0, 10);
}

export function ServiceInvoice({ job, onClose }: { job: Job; onClose: () => void }) {
  const { activeTenant, activeTenantObj, pushToast } = useAppState();
  const caps = useCapabilities();
  const canPost = !inBrowserSample && !caps.is_agent && (caps.can_post_invoice || caps.can_post_journal);
  const [date, setDate] = useState(() => [todayIsoDate(), job.visit.visit_date].sort()[1]);
  const [posting, setPosting] = useState(false);
  const [error, setError] = useState("");
  const client = useQueryClient();
  const openRecord = useOpenRecord();
  const visit = job.visit;
  const amount = (value: string) => formatMoney(value, job.currency);
  const due = dueDate(date, job.terms_days);
  const post = async () => {
    if (!canPost || posting || visit.billed_invoice_id || visit.status !== "completed" || !due) return;
    setPosting(true); setError("");
    try {
      const result = await bomcadApi.booksOp<{ invoices: { invoice_id: string }[] }>(activeTenant, "books.service.batch_invoice", {
        mode: "completed_visits", batch_id: `VISIT-${visit.visit_id}`, invoice_prefix: `INV-${visit.visit_id}`,
        filter_ids: [visit.visit_id], invoice_date: date, through_date: date,
      });
      const posted = result.invoices[0];
      if (!posted) throw new Error("This visit has no invoiceable charges.");
      await Promise.all(["books-invoices", "books-visits", "books-routes", "statements", "overview", "service-jobs"].map((name) =>
        client.invalidateQueries({ queryKey: [name, activeTenant] })));
      pushToast({ tone: "ok", title: `Posted ${posted.invoice_id} · ${amount(job.total)}` });
      onClose();
    } catch (err) {
      setError(formatApiError(err).message);
      setPosting(false);
    }
  };

  return (
    <DrawerModal open onClose={() => !posting && onClose()} title="Draft invoice" subtitle={`Books · Job ${visit.visit_id}`} width="md"
      testId="job-invoice" footer={<>
        <button className="btn btn-ghost" disabled={posting} onClick={onClose}>Close</button>
        <button className="btn" type="button" onClick={() => window.print()} disabled={posting || !due || date < visit.visit_date}>
          <Printer size={15} />Print draft
        </button>
        {canPost && <button className="btn btn-primary" onClick={() => void post()} disabled={posting || !due || date < visit.visit_date}>
            <Check size={15} />{posting ? "Posting…" : `Post invoice · ${amount(job.total)}`}
          </button>}
      </>}>
      {due && date >= visit.visit_date && createPortal(
        <article className="service-print">
          <header>
            <div><b>{activeTenantObj?.legal_name}</b><h1>{inBrowserSample ? "Sample invoice" : "Draft invoice"}</h1></div>
            <strong>Draft · Not for payment</strong>
          </header>
          <section>
            <div>
              <small>Prepared for</small><h2>{job.customer}</h2>
              {job.location && job.location !== job.customer && <p>{job.location}</p>}
              <p>Job {visit.visit_id} · Visit on {formatShortDate(visit.visit_date, true)}</p>
            </div>
            <div><small>Invoice date</small><p>{formatShortDate(date, true)}</p><small>Due date</small><p>{formatShortDate(due, true)}</p></div>
          </section>
          <table>
            <thead><tr><th>Service</th><th>Quantity</th><th>Rate</th><th>Amount</th></tr></thead>
            <tbody>{job.lines.map((line, index) => (
              <tr key={index}><td>{line.description}</td><td>{parseDecimal(line.quantity)}</td><td>{amount(line.unit_price)}</td><td>{amount(line.amount)}</td></tr>
            ))}</tbody>
          </table>
          <footer>
            <p><span>Subtotal</span>{amount(job.subtotal)}</p>
            <p><span>Sales tax</span>{amount(job.tax_amount)}</p>
            <p><span>Total · {job.currency}</span>{amount(job.total)}</p>
          </footer>
        </article>, document.body)}
      <article className="work-detail">
        <div><h2>{job.customer}</h2>{job.location && <p>{job.location}</p>}</div>
        <div className="work-row">
          <label className="field">Invoice date<input className="input" type="date" value={date} min={visit.visit_date} required
            disabled={posting || (!canPost && !inBrowserSample)} onChange={(e) => setDate(e.target.value)} /></label>
          <div><small>Due in {countOf(job.terms_days, "day")}</small><h3>{formatShortDate(due, true)}</h3></div>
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
        </div>
        <button className="work-related" onClick={() => { onClose(); if (!inBrowserSample) openRecord("service_visit", visit.visit_id); }}>
          <span><small>Work · Job {visit.visit_id} · {visitWhen(visit)}</small>{job.name}</span><ArrowRight size={16} />
        </button>
        {error && <p role="alert">{error}</p>}
      </article>
    </DrawerModal>
  );
}

export function ServiceDrafts({ selected, onSelect }: { selected: string; onSelect: (id: string) => void }) {
  const jobs = useJobs();
  const drafts = jobs.data?.filter(({ visit }) => visit.status === "completed" && !visit.billed_invoice_id) ?? [];
  const job = drafts.find(({ visit }) => visit.visit_id === selected);
  if (jobs.isError) return <p role="alert">Couldn’t load draft invoices. <button className="btn-link" onClick={() => void jobs.refetch()}>Try again</button></p>;
  if (!drafts.length) return null;
  return (
    <section className="card">
      <div className="card-header"><h2 className="card-title">Drafts from completed visits</h2><span className="cell-muted">{drafts.length}</span></div>
      {drafts.map((entry) => (
        <button key={entry.visit.visit_id} className="work-related" onClick={() => onSelect(entry.visit.visit_id)}>
          <span><small>{visitWhen(entry.visit)} · {entry.name}</small>{entry.customer}</span>
          <strong className="num">{formatMoney(entry.total, entry.currency)}</strong>
        </button>
      ))}
      {job && <ServiceInvoice job={job} onClose={() => onSelect("")} />}
    </section>
  );
}
