import { localIsoDate, validDate } from "../../../lib/format";
import type { KeptCustomer, Visit } from "./customerList";

export function oneYearAgo() {
  const today = new Date();
  const month = today.getMonth();
  today.setFullYear(today.getFullYear() - 1);
  if (today.getMonth() !== month) today.setDate(0);
  return localIsoDate(today);
}

export interface ServiceCall extends Visit {
  customer: KeptCustomer;
  town: string;
  number: string;
}

const plain = (text: string) => text.trim().replace(/\s+/g, " ").toLowerCase();
const townOf = ({ address }: KeptCustomer) => address.city ? [address.city, address.state].filter(Boolean).join(", ") : "";

function phoneNumber(phone: string) {
  const match = /^(\+?\d+)(?:(?:ext|x)(\d+))?$/i.exec(phone.replace(/[\s().-]/g, ""));
  if (!match) return "";
  return match[1] + (match[2] ? ";ext=" + match[2] : "");
}

/** Choose the latest matching job before applying the cutoff, so an old visit can't put a recent customer back on the list. */
export function callList(customers: KeptCustomer[], job: string, town: string, cutoff: string) {
  const search = plain(job);
  const calls: ServiceCall[] = [];
  const check: ServiceCall[] = [];
  const towns = new Map<string, string>();
  for (const customer of customers) {
    const place = townOf(customer);
    if (place && !towns.has(plain(place))) towns.set(plain(place), place);
  }
  const selected = towns.get(plain(town)) ?? "";
  for (const customer of customers) {
    const place = townOf(customer);
    if (selected && plain(selected) !== plain(place)) continue;
    const visits = customer.visits?.length ? customer.visits : [{ job: "", lastVisit: "" }];
    const matches = visits.filter(visit => plain(visit.job).includes(search));
    if (!matches.length) continue;
    const latest = matches.reduce((date, visit) =>
      validDate(visit.lastVisit) && visit.lastVisit > date ? visit.lastVisit : date, "");
    if (cutoff && latest > cutoff) continue;
    const unclear = matches.find(visit => !validDate(visit.lastVisit));
    const lastVisit = unclear && (cutoff || !latest) ? unclear.lastVisit : latest;
    const jobs = matches.filter(visit => visit.lastVisit === lastVisit).map(visit => visit.job).filter(Boolean);
    const row = { customer, number: phoneNumber(customer.phone), town: place, job: [...new Set(jobs)].join(", "), lastVisit };
    if ((cutoff && unclear) || !row.number) check.push(row);
    else calls.push(row);
  }
  calls.sort((a, b) => plain(a.town).localeCompare(plain(b.town)) || a.lastVisit.localeCompare(b.lastVisit));
  return { calls, check, town: selected, towns: [...towns.values()].sort((a, b) => a.localeCompare(b)) };
}
