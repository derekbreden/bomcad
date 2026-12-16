import { useQuery } from "@tanstack/react-query";
import { ArrowRight } from "lucide-react";
import { useOpenRecord } from "../../components/RecordLink";
import { inBrowserSample } from "../../lib/browserSample";
import { formatMoney, formatShortDate } from "../../lib/format";
import { useAppState, useCapabilities } from "../../state/AppStateContext";
import { InvoiceBalance, useOpenInvoice } from "../operations/InvoiceBalance";
import { postedMargin } from "../operations/marginFacts";
import type { Job, SalesVisitLine } from "./work";

export function VisitBilling({ line, job }: { line: SalesVisitLine; job: Job }) {
  const { activeTenant, activeCompany, liveAuthenticated } = useAppState();
  const caps = useCapabilities();
  const open = useOpenRecord();
  const openInvoice = useOpenInvoice();
  const done = job.visit.status === "completed";
  const check = done && liveAuthenticated && !inBrowserSample && caps.can_read_all;
  const { options } = postedMargin(activeTenant, { id: line.order_id, company: activeCompany });
  const query = useQuery({ ...options, enabled: check });
  const view = check && !query.isError ? query.data : undefined;
  const matched = view?.lines?.find(item => item.line_no === line.line_no);
  const billing = matched?.billing;
  const invoices = view?.entries?.filter(entry =>
    entry.kind === "invoice" && billing?.invoice_ids.includes(entry.reference)) ?? [];

  function stage() {
    if (job.visit.status === "cancelled") return "Order cancelled";
    if (!done) return "Bill with the order";
    if (!check) return "Delivery and billing";
    if (query.isLoading) return "Checking the order…";
    if (!billing || !matched) return "Check billing on the order";
    if (Number(billing.delivered) === 0) return "Work complete · Record delivery";
    if (Number(matched.unbilled) > 0) return Number(matched.unbilled) + " " + line.unit + " delivered without a linked invoice";
    return invoices.length ? "Invoiced with the order" : "Delivery and billing";
  }

  return <>
    <div className="work-line work-row">
      <div><small>{stage()}</small><h3>{line.order_id} · Line {line.line_no}</h3></div>
      <button className={done && !invoices.length ? "btn btn-primary" : "btn-link"} onClick={() => open("sales_order", line.order_id)}>
        Open order <ArrowRight size={14} />
      </button>
    </div>
    {check && query.isError && <p role="alert">Couldn’t check billing. <button type="button" className="btn-link" onClick={() => void query.refetch()}>Try again</button></p>}
    {invoices.map(entry => <div key={entry.reference} className="work-line work-invoice">
      <div className="work-row">
        <div><small>{formatShortDate(entry.date, true)}</small><h3>{entry.reference}</h3></div>
        <button type="button" className="btn btn-primary" onClick={() => openInvoice(entry)}>
          Open invoice <ArrowRight size={14}/>
        </button>
      </div>
      {entry.receivable ? <InvoiceBalance account={entry.receivable} currency={job.currency}/> : <small>Check balance in Books</small>}
      {view?.entries.filter(e => e.kind === "receipt" && e.detail === entry.reference).map((payment, index) =>
        <small key={index}>Payment {formatMoney(payment.amount, job.currency)} · {formatShortDate(payment.date, true)}</small>)}
    </div>)}
  </>;
}
