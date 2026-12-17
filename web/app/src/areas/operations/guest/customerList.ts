import { keepWork, keptWorkOf } from "../../../kept/store";
import { declareKind, newWork, type KeptWork } from "../../../kept/work";
import { blankAddress, zipCode, type PostalAddress } from "../../../lib/postalAddress";

/**
 * The customers kept on this device: everyone an estimate was written to, and everyone brought in
 * from a spreadsheet. The list is kept work like an estimate, so it comes back with the page and
 * travels in a file and a link.
 */

export interface KeptCustomer {
  /** Fixed for the life of the customer, so two people with the same name stay two customers. */
  id: string;
  name: string;
  address: PostalAddress;
  phone: string;
  email: string;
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
  const { id, name, phone, email } = customer;
  const { street, city, state, postalCode } = address;
  if (!text(id) || !/^[0-9A-F]{8}$/.test(id) || !text(name) || !name.trim() || !text(phone) || !text(email)
    || !text(street) || !text(city) || !text(state) || !text(postalCode)) return;
  return { id, name, address: { street, city, state, postalCode }, phone, email };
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

/** The same person: the same name at the same address, whatever the case or spacing. */
function samePerson(a: Omit<KeptCustomer, "id">, b: Omit<KeptCustomer, "id">) {
  const key = ({ name, address }: Omit<KeptCustomer, "id">) => [name, address.street, address.city, address.state, zipCode(address.postalCode)]
    .map(part => part.trim().replace(/\s+/g, " ").toLowerCase()).join("|");
  return key(a) === key(b);
}

const byName = (a: KeptCustomer, b: KeptCustomer) =>
  a.name.localeCompare(b.name, undefined, { sensitivity: "base" }) || a.address.street.localeCompare(b.address.street);

/** Every customer the device keeps, each once, by name. */
export async function keptCustomers() {
  const seen = new Set<string>();
  return (await keptWorkOf(customerLists)).flatMap(list => list.draft.customers)
    .filter(customer => !seen.has(customer.id) && seen.add(customer.id)).sort(byName);
}

/**
 * Keeps these people as customers: each one the device already keeps gets any phone or email it
 * lacked, and everyone else is added. Every list the device holds is gathered into its latest one.
 */
export async function keepCustomers(people: Omit<KeptCustomer, "id">[]) {
  const lists = await keptWorkOf(customerLists);
  const customers = await keptCustomers();
  for (const person of people) {
    if (!person.name.trim()) continue;
    const known = customers.find(customer => samePerson(customer, person));
    if (!known) customers.push({ ...person, id: newId(), address: { ...blankAddress(), ...person.address } });
    else {
      known.phone ||= person.phone;
      known.email ||= person.email;
    }
  }
  customers.sort(byName);
  const latest = lists[0];
  if (latest && sameCustomers(latest.draft.customers, customers)) return latest;
  const next: CustomerList = latest
    ? { ...latest, draft: { customers }, updatedAt: new Date().toISOString() }
    : newWork(customerLists, { customers });
  return await keepWork(next, latest) ? next : latest;
}

const sameCustomers = (a: KeptCustomer[], b: KeptCustomer[]) => JSON.stringify(a) === JSON.stringify(b);
