import { keepWork, keptWorkOf } from "../../../kept/store";
import { declareKind, newWork, sameFields, type KeptWork } from "../../../kept/work";
import { validDate } from "../../../lib/format";
import type { PostalAddress } from "../../../lib/postalAddress";
import { personKey } from "../../books/customerMatch";

/**
 * The customers kept on this device: everyone an estimate was written to, and everyone brought in
 * from a spreadsheet. The list is kept work like an estimate, so it comes back with the page and
 * travels in a file and a link.
 */

export interface Visit {
  job: string;
  /** A calendar date, or the original cell when it needs checking. */
  lastVisit: string;
}

export interface KeptCustomer {
  /** Fixed for the life of the customer, so two people with the same name stay two customers. */
  id: string;
  name: string;
  address: PostalAddress;
  phone: string;
  email: string;
  visits?: Visit[];
}

export interface CustomerListFields {
  customers: KeptCustomer[];
}

export type CustomerList = KeptWork<CustomerListFields>;

function object(value: unknown): Record<string, unknown> | undefined {
  return value !== null && typeof value === "object" && !Array.isArray(value) ? value as Record<string, unknown> : undefined;
}

const text = (value: unknown): value is string => typeof value === "string";

function readCustomer(value: unknown): KeptCustomer | undefined {
  const customer = object(value);
  const address = object(customer?.address);
  if (!customer || !address) return;
  const { id, name, phone, email, visits } = customer;
  const { street, city, state, postalCode } = address;
  if (!text(id) || !/^[0-9A-F]{8}$/.test(id) || !text(name) || !name.trim() || !text(phone) || !text(email)
    || !text(street) || !text(city) || !text(state) || !text(postalCode)) return;
  const person: KeptCustomer = { id, name, address: { street, city, state, postalCode }, phone, email };
  if (visits !== undefined) {
    if (!Array.isArray(visits)) return;
    person.visits = [];
    for (const row of visits) {
      const visit = object(row);
      if (!visit || !text(visit.job) || !text(visit.lastVisit)) return;
      person.visits.push({ job: visit.job, lastVisit: visit.lastVisit });
    }
  }
  return person;
}

function readCustomers(value: unknown): CustomerListFields | undefined {
  const list = object(value);
  if (!list || !Array.isArray(list.customers)) return;
  const customers = list.customers.map(readCustomer);
  if (customers.some(customer => !customer) || new Set(customers.map(customer => customer!.id)).size !== customers.length) return;
  return { customers: customers as KeptCustomer[] };
}

export const customerLists = declareKind<CustomerListFields>({
  name: "customer-list", noun: "customer list", prefix: "CUS", page: "quoting-software/", arena: "estimate-billing",
  title: list => list.customers.length === 1 ? list.customers[0].name : `${list.customers.length} customers`,
  fields: readCustomers,
  problem: list => list.customers.length ? "" : "Add a customer.",
  revised: list => list,
});

const newId = () => crypto.getRandomValues(new Uint32Array(1))[0].toString(16).toUpperCase().padStart(8, "0");

const byName = (a: KeptCustomer, b: KeptCustomer) =>
  a.name.localeCompare(b.name, undefined, { sensitivity: "base" }) || a.address.street.localeCompare(b.address.street);

/** Every customer the device keeps, each once, by name. */
function gathered(lists: CustomerList[]) {
  const seen = new Set<string>();
  return lists.flatMap(list => list.draft.customers)
    .filter(customer => !seen.has(customer.id) && seen.add(customer.id)).sort(byName);
}

export async function keptCustomers() {
  return gathered(await keptWorkOf(customerLists));
}

type CustomerRow = Omit<KeptCustomer, "id" | "visits"> & { visit?: Visit };

function identity({ name, address, phone, email }: CustomerRow) {
  const key = personKey(name, address);
  return address.street.trim() ? key : key + "|" + (phone.replace(/\D/g, "") || email.trim().toLowerCase());
}

/** A customer once per address, keeping each job with its own dates. A quote alone records no visit. */
export function customersFromRows(people: CustomerRow[], saved: KeptCustomer[] = []) {
  const customers = structuredClone(saved);
  const byPerson = new Map(customers.map(customer => [identity(customer), customer]));
  for (const row of people) {
    const { name, address, phone, email } = row;
    if (!name.trim()) continue;
    const key = identity(row);
    let customer = byPerson.get(key);
    if (!customer) {
      customer = { name, address, phone, email, id: newId() };
      byPerson.set(key, customer);
      customers.push(customer);
    }
    if (row.visit) {
      const { job, lastVisit } = row.visit;
      const visits = customer.visits ??= [];
      if (validDate(lastVisit) && !visits.some(visit => validDate(visit.lastVisit) && visit.lastVisit > lastVisit)) {
        if (phone) customer.phone = phone;
        if (email) customer.email = email;
      }
      if (!visits.some(visit => visit.job === job && visit.lastVisit === lastVisit)) visits.push({ job, lastVisit });
    }
    customer.phone ||= phone;
    customer.email ||= email;
  }
  return customers.sort(byName);
}

/** Brings the device's lists and the new rows into its latest customer list. */
export async function keepCustomers(people: CustomerRow[]) {
  const lists = await keptWorkOf(customerLists);
  const latest = lists[0];
  const customers = customersFromRows(people, gathered(lists));
  if (latest && sameFields(latest.draft.customers, customers)) return latest;
  const next: CustomerList = latest
    ? { ...latest, draft: { customers }, updatedAt: new Date().toISOString() }
    : newWork(customerLists, { customers });
  return await keepWork(next, latest) ? next : undefined;
}
