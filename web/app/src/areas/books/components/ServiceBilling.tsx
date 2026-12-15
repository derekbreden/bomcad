import { useState } from "react";
import { useQueryClient } from "@tanstack/react-query";
import { CheckCheck } from "lucide-react";
import { bomcadApi, formatApiError } from "../../../api/client";
import { DrawerModal } from "../../../components/DrawerModal";
import type { DemoRecurringRoute } from "../../../data/demoWorkspace";
import { countOf, formatMoney, formatShortDate, parseDecimal, todayIsoDate } from "../../../lib/format";
import { useAppState, useCapabilities } from "../../../state/AppStateContext";
import { visitWhen, type Job } from "../../issues/work";
import "../../issues/work.css";

interface InvoiceGroup {
  invoice_id: string;
  customer_name: string;
  visit_ids: string[];
  due_date: string;
  grand_total: string;
}

interface Batch {
  batch_id: string;
  invoice_date: string;
  invoices: InvoiceGroup[];
  total_subtotal: string;
  total_tax: string;
  total_grand_total: string;
}

interface Stop {
  id: string;
  customer: string;
  service: string;
  address: string;
  date: string;
  crew: string;
  amount: number;
}

interface Props {
  jobs: Job[];
  routes: DemoRecurringRoute[];
  openDraft: (id: string) => void;
  onPreviewInvoice: (ids: string[], total: number) => void;
  onPosted: (date: string) => void;
}

export function ServiceBilling({ jobs, routes, openDraft, onPreviewInvoice, onPosted }: Props) {
  const { activeTenant, liveAuthenticated, isLiveServerConnected, pushToast, navigate } = useAppState();
  const caps = useCapabilities();
  const canPost = !caps.is_agent && (caps.can_post_invoice || caps.can_post_journal);
  const client = useQueryClient();
  const [excluded, setExcluded] = useState(new Set<string>());
  const [filter, setFilter] = useState("");
  const [review, setReview] = useState<{ bills?: Batch; stops: Stop[] }>();
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const today = todayIsoDate();
  const currency = jobs[0]?.currency ?? "USD";
  const money = (amount: string | number) => formatMoney(amount, currency);
  const ready: Stop[] = liveAuthenticated ? jobs
    .filter(({ visit, total }) => visit.status === "completed" && visit.visit_date <= today && !visit.billed_invoice_id && parseDecimal(total) > 0)
    .map(job => ({
      id: job.visit.visit_id, customer: job.customer, address: job.location,
      service: job.name, date: visitWhen(job.visit), crew: job.visit.crew_id ?? "",
      amount: parseDecimal(job.subtotal),
    })) : routes.filter(route => route.unbilledVisits > 0).map(route => ({
      id: route.routeId, customer: route.customer, address: route.propertyAddress,
      service: route.frequency, date: formatShortDate(route.lastVisitDate, true), crew: route.crewId,
      amount: parseDecimal(route.rate) * route.unbilledVisits,
    }));
  const shown = ready.filter(stop => [stop.customer, stop.service, stop.address, stop.date, stop.crew]
    .join(" ").toLowerCase().includes(filter.trim().toLowerCase()));
  const selected = shown.filter(stop => !excluded.has(stop.id));
  const total = (items: Stop[]) => items.reduce((sum, stop) => sum + stop.amount, 0);
  const submit = async () => {
    if (busy || !canPost) return;
    const stops = review?.stops ?? selected;
    if (!stops.length) return;
    if (!liveAuthenticated) {
      if (isLiveServerConnected || review?.bills) return;
      if (!review) return setReview({ stops });
      onPreviewInvoice(stops.map(stop => stop.id), total(stops));
      setReview(undefined);
      return;
    }
    setBusy(true);
    setError("");
    try {
      const bills = review?.bills;
      const date = bills?.invoice_date ?? today;
      const batchId = bills?.batch_id ?? `BATCH-${date.replaceAll("-", "")}-${Date.now().toString(36).toUpperCase()}`;
      const result = await bomcadApi.booksOp<Batch>(activeTenant, "books.service.batch_invoice", {
        mode: "completed_visits", batch_id: batchId, invoice_date: date, through_date: date,
        filter_ids: stops.map(stop => stop.id), preview: !bills, reviewed_invoices: bills?.invoices,
      });
      if (!bills) {
        setReview({ bills: result, stops });
        return;
      }
      await Promise.all(["books-invoices", "books-routes", "books-visits", "service-jobs", "books-service-profitability", "statements", "overview"]
        .map(name => client.invalidateQueries({ queryKey: [name, activeTenant] })));
      setReview(undefined);
      setExcluded(new Set());
      setFilter("");
      onPosted(result.invoice_date);
      pushToast({ tone: "ok", title: `Posted ${countOf(result.invoices.length, "invoice")} · ${money(result.total_grand_total)}` });
    } catch (err) {
      setError(formatApiError(err).message);
      void client.invalidateQueries({ queryKey: ["service-jobs", activeTenant] });
    } finally {
      setBusy(false);
    }
  };

  const bills = review?.bills;
  const invoiceCount = bills?.invoices.length ?? review?.stops.length ?? 0;
  return (
    <section className="card">
      <header className="card-header work-row">
        <h2 className="card-title">Visits ready to bill</h2>
        <div className="card-header-side" style={{ flex: "0 1 auto", flexWrap: "wrap" }}>
          <span className="cell-muted num">{countOf(selected.length, "visit")} · {money(total(selected))}{liveAuthenticated && " before tax"}</span>
          {canPost && <button type="button" className="btn btn-primary" disabled={!selected.length || busy}
            onClick={() => void submit()} data-testid="friday-batch-invoice-btn">
            <CheckCheck size={14} />{busy && !review ? "Checking invoices…" : `Bill ${selected.length ? countOf(selected.length, "visit") : "visits"}`}
          </button>}
        </div>
      </header>
      {error && !review && <p role="alert">{error}</p>}
      {ready.length ? <>
        <div className="work-search">
          <input type="search" aria-label="Find visits" placeholder="Search by customer, address, service, date or crew" value={filter}
            onChange={event => setFilter(event.target.value)} />
        </div>
        <div className="table-wrap">
          <table className="data-table stack-on-phone">
            <thead><tr>
              <th>{canPost && <input type="checkbox" aria-label="Include all shown visits" checked={!!shown.length && selected.length === shown.length}
                onChange={event => {
                  const next = new Set(excluded);
                  for (const stop of shown) event.target.checked ? next.delete(stop.id) : next.add(stop.id);
                  setExcluded(next);
                }} />}</th>
              <th>Customer and location</th><th>Visit</th><th>Service</th><th>Crew</th><th className="align-right">Before tax</th>
            </tr></thead>
            <tbody>{shown.map(stop => <tr key={stop.id}>
              <td data-label="Include">{canPost && <input type="checkbox" aria-label={`Include ${stop.customer} · ${stop.date} · ${stop.service}`}
                checked={!excluded.has(stop.id)} onChange={event => {
                  const next = new Set(excluded);
                  if (event.target.checked) next.delete(stop.id); else next.add(stop.id);
                  setExcluded(next);
                }} />}</td>
              <td data-label="Customer">{liveAuthenticated
                ? <button type="button" className="btn-link" onClick={() => openDraft(stop.id)}>{stop.customer}</button>
                : <strong>{stop.customer}</strong>}
                {stop.address && <div className="cell-muted">{stop.address}</div>}</td>
              <td data-label="Visit">{stop.date}</td><td data-label="Service">{stop.service}</td>
              <td data-label="Crew">{stop.crew || "—"}</td>
              <td data-label="Before tax" className="align-right money">{money(stop.amount)}</td>
            </tr>)}</tbody>
          </table>
          {!shown.length && <p className="cell-muted">No visits match your search.</p>}
        </div>
      </> : <div className="work-row work-note">
        <span>No completed visits waiting to be billed through {formatShortDate(today, true)}.</span>
        {liveAuthenticated && <button type="button" className="btn" onClick={() => navigate("work.jobs")}>Open jobs</button>}
      </div>}
      {review && <DrawerModal open onClose={() => { if (!busy) { setReview(undefined); setError(""); } }}
        title={bills ? `Review ${countOf(invoiceCount, "invoice")}` : "Confirm Friday Batch Invoicing"}
        subtitle={bills ? `${countOf(review.stops.length, "visit")} · Invoice date ${formatShortDate(bills.invoice_date, true)}` : undefined}
        footer={<>
          <button type="button" className="btn" disabled={busy} onClick={() => { setReview(undefined); setError(""); }}>Cancel</button>
          <button type="button" className="btn btn-primary" disabled={busy || !!error || !invoiceCount} data-testid="confirm-friday-batch-btn"
            onClick={() => void submit()}>{busy ? "Posting…" : bills ? `Post ${countOf(invoiceCount, "invoice")}` : `Post All ${countOf(invoiceCount, "Invoice")}`}</button>
        </>}>
        <div className="work-detail">
          {bills ? <>
            {bills.invoices.map(invoice => {
              const stops = review.stops.filter(stop => invoice.visit_ids.includes(stop.id));
              return <section key={invoice.invoice_id} className="work-form">
                <div className="work-row"><h3>{invoice.customer_name}</h3>
                  <strong className="num">{money(invoice.grand_total)}</strong></div>
                <small>{[stops[0]?.address, invoice.due_date === bills.invoice_date ? "Due on receipt" : `Due ${formatShortDate(invoice.due_date, true)}`].filter(Boolean).join(" · ")}</small>
                {stops.map(stop => <div className="work-row" key={stop.id}>
                  <div>{stop.service}<br /><small>{stop.date}</small></div><span className="num">{money(stop.amount)}</span>
                </div>)}
              </section>;
            })}
            <div className="work-form work-line">
              <div className="work-row">Subtotal<strong className="num">{money(bills.total_subtotal)}</strong></div>
              <div className="work-row">Sales tax<strong className="num">{money(bills.total_tax)}</strong></div>
              <div className="work-row"><h3>Total</h3><h2 className="num">{money(bills.total_grand_total)}</h2></div>
            </div>
          </> : <>
            <p>{countOf(invoiceCount, "route")} · {countOf(invoiceCount, "completed recurring property", "completed recurring properties")}</p>
            <h2>{money(total(review.stops))}</h2>
          </>}
          {error && <p role="alert">{error}</p>}
        </div>
      </DrawerModal>}
    </section>
  );
}
