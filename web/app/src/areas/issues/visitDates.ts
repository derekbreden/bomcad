import { countOf } from "../../lib/format";
import type { Visit } from "./work";

export function visitTime(visit: Visit) {
  const time = visit.appointment?.start_time;
  if (!time) return "";
  const [hour, minute] = time.split(":").map(Number);
  return `${hour % 12 || 12}:${String(minute).padStart(2, "0")} ${hour < 12 ? "AM" : "PM"}`;
}

export function visitTerms(days: number) {
  return days === 0 ? "Due on receipt" : `Due in ${countOf(days, "day")}`;
}

export type VisitSeries = { cadence: "weekly" | "biweekly" | "monthly"; count: number };

export function dayAfter(start: string, days: number) {
  const date = new Date(start + "T00:00:00Z");
  date.setUTCDate(date.getUTCDate() + days);
  return date.toISOString().slice(0, 10);
}

export function visitDates(start: string, repeat?: VisitSeries) {
  if (!repeat) return [start];
  if (!Number.isInteger(repeat.count) || repeat.count < 2 || repeat.count > 52) {
    throw new Error("Choose between 2 and 52 visits.");
  }
  return Array.from({ length: repeat.count }, (_, index) => occurrence(start, repeat.cadence, index));
}

export function occurrence(start: string, cadence: VisitSeries["cadence"], index: number) {
  if (cadence !== "monthly") return dayAfter(start, index * (cadence === "weekly" ? 7 : 14));
  const date = new Date(start + "T00:00:00Z");
  const day = date.getUTCDate();
  date.setUTCMonth(date.getUTCMonth() + index + 1, 0);
  date.setUTCDate(Math.min(day, date.getUTCDate()));
  return date.toISOString().slice(0, 10);
}

export function visitsThrough(start: string, cadence: VisitSeries["cadence"], end: string) {
  if (!start || !end) return 0;
  let count = 0;
  while (count <= 52 && occurrence(start, cadence, count) <= end) count++;
  return count;
}
