import { useQuery } from "@tanstack/react-query";
import { bomcadApi } from "../../api/client";
import { formatShortDate, todayIsoDate } from "../../lib/format";
import type { UnifiedQuoteRow } from "./SalesQuoteModel";

export function leadDays(quote: UnifiedQuoteRow, quantity: string) {
  const tier = quote.qtyOptions.find(option => option.qty === quantity)?.leadDays;
  if (tier != null && Number.isInteger(tier)) return Math.max(1, tier);
  const lead = quote.lines.filter(line => line.is_configured_mto || line.configured_sku)
    .map(line => line.configuration_json?.lead_days)
    .filter((days): days is number => typeof days === "number" && Number.isInteger(days) && days >= 0 && days <= 36500);
  return lead.length ? Math.max(...lead) : 14;
}

export function OrderDates({ ship, start, locked, onShip, onStart }: {
  ship: string;
  start?: string;
  locked: boolean;
  onShip: (date: string) => void;
  onStart: (date: string) => void;
}) {
  const today = todayIsoDate();
  return <>
    <div className="field">
      <label htmlFor="award-ship">Requested ship date</label>
      <input id="award-ship" type="date" className="input" required min={today} readOnly={locked}
        value={ship} onChange={event => onShip(event.target.value)} />
      {locked && <small>Accepted with this revision</small>}
    </div>
    {start !== undefined && <div className="field">
      <label htmlFor="award-start">Production start</label>
      <input id="award-start" type="date" className="input" required min={today} max={ship}
        value={start} onChange={event => onStart(event.target.value)} />
      {ship && <small>Work order due {formatShortDate(ship, true)}</small>}
    </div>}
  </>;
}

export function ProductionDates({ tenant, company, order, previous, due, canSchedule }: {
  tenant: string;
  company: string;
  order: string;
  previous?: string | null;
  due: string;
  canSchedule: boolean;
}) {
  const jobs = useQuery({
    queryKey: ["ops-work-orders", tenant, company, "reschedule", order],
    queryFn: async () => (await bomcadApi.listWorkOrders(tenant, { company })).work_orders
      .filter(job => job.sales_order_id === order && !["closed", "cancelled", "completed"].includes(String(job.status))),
    staleTime: 0, retry: false,
  });
  if (jobs.isLoading) return <small role="status">Checking production…</small>;
  if (jobs.isError) return <small role="alert">Couldn’t check the production schedule.</small>;
  if (!jobs.data?.length || !due) return null;
  const changed = jobs.data.filter(job => job.due_date !== due && (job.due_date === previous || String(job.due_date) > due));
  return <section className="sq-study" aria-label="Production schedule">
    <strong>Work order due dates</strong>
    {jobs.data.map(job => <div key={String(job.id)}>
      {String(job.id)} · {formatShortDate(String(job.due_date), true)}
      {changed.includes(job) && <> → {formatShortDate(due, true)}
        {String(job.start_date) > due && <small> · start moves to {formatShortDate(due, true)}</small>}
      </>}
    </div>)}
    {!!changed.length && !canSchedule && <span role="alert">A production lead must make this change.</span>}
  </section>;
}
