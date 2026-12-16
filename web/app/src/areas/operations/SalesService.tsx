import { useState } from "react";
import { createPortal } from "react-dom";
import { ArrowRight, CalendarDays } from "lucide-react";
import { serviceVisitId } from "./SalesQuoteModel";
import { useOpenRecord } from "../../components/RecordLink";
import { formatMoney, todayIsoDate } from "../../lib/format";
import type { SalesOrderRecord } from "../../types/domain";
import { ScheduleVisit, type VisitOrder } from "../issues/ScheduleVisit";
import { VisitProof } from "../issues/VisitProof";
import { jobStatus, useWork, visitWhen } from "../issues/work";
import "../issues/work.css";
import "./salesService.css";

export function SalesService({ order, customer, location, kinds }: {
  order: SalesOrderRecord; customer: string; location?: string; kinds: ReadonlyMap<string, string>;
}) {
  const work = useWork();
  const open = useOpenRecord();
  const [booking, setBooking] = useState<VisitOrder>();
  const lines = order.lines.filter(line => kinds.get(line.item_id) === "service" || serviceVisitId(line));
  const bookable = ["confirmed", "partially_shipped", "in_production"].includes(order.status ?? "");
  return <section className="sales-service" aria-label="Service work">
    {work.jobs.isError && <p role="alert">Couldn’t check the schedule. <button className="btn-link" onClick={() => void work.jobs.refetch()}>Try again</button></p>}
    {lines.map(line => {
      const booked = work.jobs.data?.find(({ visit }) => {
        const sold = visit.appointment?.sales_line;
        return sold?.order_id === order.id && sold.line_no === line.line_no;
      });
      const remaining = Number(line.qty_ordered) - Number(line.qty_shipped ?? 0);
      const quantity = String(Number((remaining > 0 ? remaining : Number(line.qty_ordered)).toFixed(6)));
      const sale = {
        line: { order_id: order.id, line_no: line.line_no, unit: line.unit },
        customer, customerId: order.customer_id, currency: order.currency,
        description: line.description, rate: line.unit_price, quantity, terms: order.payment_terms_days ?? 0, location,
      };
      const visit = booked?.visit;
      const visitId = visit?.visit_id ?? serviceVisitId(line);
      const sold = booked?.lines[0];
      const approved = sold ? String(Number(sold.quantity)) : quantity;
      const rate = sold?.unit_price ?? line.unit_price;
      const status = visit && booked ? [jobStatus(booked), visitWhen(visit), visit.crew_id || "Unassigned"].join(" · ")
        : visitId ? "Job " + visitId : remaining <= 0 ? "Delivered" : work.jobs.isLoading ? "Checking schedule…" : work.jobs.isSuccess && bookable ? "No visit booked" : "";
      return <div className="sales-service-line" key={line.line_no}>
        <div>
          <strong>{line.description}</strong>
          <span>{approved} {line.unit} × {formatMoney(rate, order.currency)} · {formatMoney(Number(approved) * Number(rate), order.currency)}</span>
          {status && <span>{status}</span>}
          {booked?.location && <small>{booked.location}</small>}
          {visit?.duration_minutes ? <small>{visit.duration_minutes} minutes recorded on site</small> : null}
        </div>
        <div>
          {visitId ? <>
            <button type="button" className="btn-link" onClick={() => open("service_visit", visitId)}>Job {visitId} <ArrowRight size={14}/></button>
            {booked && <VisitProof job={booked} />}
          </> : work.jobs.isSuccess && work.canSchedule && bookable && remaining > 0 &&
            <button type="button" className="btn" onClick={() => setBooking(sale)}>
              <CalendarDays size={14} /> Schedule visit
            </button>}
        </div>
      </div>;
    })}
    {booking && createPortal(<ScheduleVisit work={work} sale={booking}
      date={order.requested_date && order.requested_date >= todayIsoDate() ? order.requested_date : undefined}
      onClose={() => setBooking(undefined)}
      onSaved={id => { setBooking(undefined); open("service_visit", id); }} />, document.body)}
  </section>;
}
