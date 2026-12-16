import { dayAfter, visitTime } from "./visitDates";
import type { Job } from "./work";

export const serviceKey = (text: string) => text.trim().replace(/\s+/g, " ").toLowerCase();

export function occupiedSlot(job: Job, date: string, existing: Job[]) {
  const {crew_id, appointment, route_id} = job.visit;
  for (const other of existing) {
    const {visit, name} = other;
    if (visit.visit_id === job.visit.visit_id || visit.visit_date !== date ||
        (visit.status !== "scheduled" && visit.status !== "completed")) continue;
    const sameJob = visit.route_id === route_id || (visit.customer_id === job.visit.customer_id &&
      visit.property_id === job.visit.property_id && serviceKey(name) === serviceKey(job.name));
    const sameTime = visit.appointment?.start_time === appointment?.start_time;
    if (sameJob && (!appointment?.start_time || sameTime)) {
      return {other, duplicate:true, message:`Job ${visit.visit_id} already has this visit on ${date}. Choose a different date or start time.`};
    }
    if (sameTime && appointment?.start_time && crew_id && crew_id.toLowerCase() === visit.crew_id?.toLowerCase()) {
      return {other, duplicate:false,
        message:`${crew_id} is already booked at ${visitTime(visit)} on ${date} for ${name} (job ${visit.visit_id}). Choose another time or crew for ${job.name} (job ${job.visit.visit_id}).`};
    }
  }
}

export function moveConflict(selected: Job[], target: string, jobs: Job[]) {
  if (!selected.length || !target || target === selected[0].visit.visit_date) return;
  const on = (date:string) => {
    const booked = jobs.filter(j => j.visit.visit_date === date);
    for (const job of selected) {
      const conflict = occupiedSlot(job, date, booked);
      if (conflict) return conflict;
    }
  };
  const conflict = on(target);
  if (!conflict) return;
  const alternatives: string[] = [];
  for (let offset = 1; offset <= 14 && alternatives.length < 3; offset++) {
    const date = dayAfter(target,offset);
    if (date !== selected[0].visit.visit_date && !on(date)) alternatives.push(date);
  }
  return {...conflict, alternatives};
}
