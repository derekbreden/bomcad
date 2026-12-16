import { formatShortDate } from "../../lib/format";
import { dayAfter, visitTime, type VisitSeries } from "./visitDates";
import type { Job, Visit } from "./work";

export interface Agreement extends VisitSeries {
  id: string;
  position: number;
  original_date: string;
  changes: {
    action: "skip" | "restore" | "assign";
    at: string;
    by: string;
    reason: string;
    crew_id?: string;
    start_time?: string;
  }[];
}

export type SelectedVisit = { visit_id: string; revision: number };
export function selectedVisit(job:Job): SelectedVisit {
  return { visit_id:job.visit.visit_id, revision:job.revision };
}

export interface Revision {
  agreement_id: string;
  visits: SelectedVisit[];
  action: Agreement["changes"][number]["action"];
  reason: string;
  crew_id?: string;
  start_time?: string;
}

export const cadenceName = { weekly: "Weekly", biweekly: "Every two weeks", monthly: "Monthly" };
export const weekOf = (date: string) => dayAfter(date, -((new Date(date + "T00:00:00Z").getUTCDay() + 6) % 7));

export function agreementLabel(visit: Visit) {
  const deal = visit.appointment?.agreement;
  return deal && [`Visit ${deal.position} of ${deal.count}`,
    deal.original_date !== visit.visit_date && "Moved from " + formatShortDate(deal.original_date, true)].filter(Boolean).join(" · ");
}

export const visitOrder = (a: Job, b: Job) => a.visit.visit_date.localeCompare(b.visit.visit_date) ||
  (a.visit.appointment?.start_time ?? "24:00").localeCompare(b.visit.appointment?.start_time ?? "24:00");

export function agreements(jobs: Job[]) {
  const grouped = new Map<string, Job[]>();
  for (const job of jobs) {
    const deal = job.visit.appointment?.agreement;
    if (!deal) continue;
    const stops = grouped.get(deal.id) ?? [];
    stops.push(job);
    grouped.set(deal.id, stops);
  }
  return [...grouped.entries()].map(([id, stops]) => {
    stops.sort(visitOrder);
    const booked = stops.filter(j => j.visit.status === "scheduled");
    const completed = stops.filter(j => j.visit.status === "completed");
    const skipped = stops.filter(j => j.visit.status === "skipped");
    return { id, stops, booked, completed, skipped, next: booked[0] as Job | undefined };
  }).sort((a, b) => a.next && b.next ? visitOrder(a.next,b.next) : Number(!a.next) - Number(!b.next));
}

export function atSite(visit: Visit, jobs: Job[]) {
  return jobs.filter(j => j.visit.customer_id === visit.customer_id && j.visit.property_id === visit.property_id).sort(visitOrder);
}

export function unworked(v: Visit) {
  return !(v.billed_invoice_id || v.duration_minutes || v.photos?.length || v.add_on_lines?.length ||
    v.chemical_applications?.length || Number(v.mileage));
}

export function selectable(job: Job, action: Revision["action"]) {
  const v = job.visit;
  if (!v.appointment?.agreement || v.appointment.sales_line || !unworked(v)) return false;
  return action === "restore" ? v.status === "skipped" && v.appointment.agreement.changes.at(-1)?.action === "skip" : v.status === "scheduled";
}

export function customerSchedule(stops: Job[]) {
  return stops.map(({visit, issues}) => {
    const skipped = visit.status === "skipped";
    const held = visit.status === "scheduled" && issues.some(i => i.open);
    const original = visit.appointment?.agreement?.original_date;
    return {
      date: visit.visit_date,
      original: original !== visit.visit_date ? original : undefined,
      time: skipped || held ? "" : visitTime(visit),
      status: skipped ? "Skipped" : held ? "Awaiting confirmation" : visit.status === "completed" ? "Completed" :
        visit.status === "scheduled" ? "Scheduled" : "Off schedule",
    };
  });
}
