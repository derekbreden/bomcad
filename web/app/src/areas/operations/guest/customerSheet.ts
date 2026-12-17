import { headerRow, headings, type Table } from "../../../lib/table/table";
import { blankAddress, zipCode, type PostalAddress } from "../../../lib/postalAddress";
import { isoDate } from "../../../lib/format";
import type { Visit } from "./customerList";
import { guestLineAmount, type GuestSalesFields } from "./guestSalesRecord";

/** What a column of a customer spreadsheet can hold, in the words its heading is chosen by. */
export const sheetFields = {
  name: "Customer", first: "First name", last: "Last name", street: "Street", street2: "Street line 2",
  city: "City", state: "State", zip: "ZIP", job: "Job", requested: "Work requested", performed: "Last service performed",
  price: "Price", phone: "Phone", email: "Email", lastVisit: "Last visit",
} as const;

export type SheetField = keyof typeof sheetFields;
export type SheetMapping = Partial<Record<SheetField, number>>;

const synonyms: Record<SheetField, string[]> = {
  name: ["customer", "customername", "name", "fullname", "client", "clientname", "contact", "contactname", "displayname",
    "company", "companyname", "customerfullname", "billto", "billtoname"],
  first: ["firstname", "first", "givenname"],
  last: ["lastname", "last", "surname", "familyname"],
  street: ["street", "streetaddress", "address", "address1", "addressline1", "mailingaddress", "billingaddress",
    "billingstreet", "mailingstreet", "serviceaddress"],
  street2: ["address2", "addressline2", "street2", "apt", "suite", "unit", "aptsuite"],
  city: ["city", "town", "billingcity", "mailingcity"],
  state: ["state", "st", "province", "region", "billingstate", "stateprovince"],
  zip: ["zip", "zipcode", "postalcode", "postcode", "zippostalcode", "billingzip", "billingpostalcode"],
  job: ["job", "jobname", "jobdescription", "work", "service", "services", "project", "task", "scope", "description",
    "servicetype", "jobtype"],
  requested: ["request", "workrequested", "requestedwork", "jobrequested", "requestedjob", "servicerequested",
    "requestedservice", "servicerequest", "newjob", "nextjob", "jobtoquote"],
  performed: ["lastserviceperformed", "serviceperformed", "workperformed", "lastworkperformed", "lastjob", "lastjobdescription",
    "completedjob", "jobperformed", "jobcompleted", "lastservicetype", "lastvisitjob", "workcompleted", "servicecompleted"],
  lastVisit: ["lastvisit", "lastvisitdate", "visitdate", "lastservice", "lastserviced", "lastservicedate", "servicedate",
    "lastjobdate", "dateofservice", "datelastserviced", "lastmaintenance", "completeddate"],
  price: ["price", "amount", "quote", "quoteamount", "estimate", "estimateamount", "total", "fee", "bid"],
  phone: ["phone", "phonenumber", "telephone", "tel", "mobile", "cell", "cellphone", "mobilephone"],
  email: ["email", "emailaddress"],
};

const fields = Object.keys(sheetFields) as SheetField[];
const key = (heading: string) => heading.toLowerCase().replace(/[^a-z0-9]/g, "");
const fieldOf = (heading: string) => fields.find(field => synonyms[field].includes(key(heading)));

export interface CustomerSheet {
  headings: string[];
  rows: string[][];
  /** Each row's number in the person's sheet. */
  numbers: number[];
  mapping: SheetMapping;
}

/** The customers' rows under the headings that name the most columns, each column given to the field its heading names. */
export function customerSheet(table: Table): CustomerSheet {
  const at = Math.max(0, headerRow(table, heading => fieldOf(heading) !== undefined));
  const names = headings(table, at);
  const mapping: SheetMapping = {};
  names.forEach((heading, column) => {
    const field = fieldOf(heading);
    if (field && mapping[field] === undefined) mapping[field] = column;
  });
  return { headings: names, rows: table.rows.slice(at + 1), numbers: table.numbers.slice(at + 1), mapping };
}

export interface SheetCustomer {
  number: number;
  name: string;
  address: PostalAddress;
  phone: string;
  email: string;
  job: string;
  visit: Visit;
  /** The price in the row, as a unit price an estimate line holds. */
  price: string;
  /** What keeps the row from becoming an estimate, or "". */
  problem: string;
}

/** "210 Elm St, Rye, NY 10580" in one cell, when the sheet has no city column. */
function oneCellAddress(text: string): PostalAddress {
  const flat = text.split("\n").map(line => line.trim()).filter(Boolean).join(", ");
  const parts = /^(.*?),\s*([^,]+?),?\s+([A-Za-z]{2})\.?\s+(\d{3,5}(?:-\d{4})?)$/.exec(flat);
  return parts ? { street: parts[1], city: parts[2], state: parts[3].toUpperCase(), postalCode: parts[4] }
    : { ...blankAddress(), street: text };
}

/** "$1,250.00" as 1250.00; undefined when the cell holds something other than a price. */
function unitPrice(cell: string) {
  const plain = cell.replace(/^\$\s*/, "").replace(/^(\d{1,3}(?:,\d{3})+)(\.\d+)?$/, (_, whole: string, cents = "") => whole.replaceAll(",", "") + cents);
  return guestLineAmount({ description: "Price", quantity: "1", unit: "ea", unitPrice: plain }) === null ? undefined : plain;
}

/** One row as a customer and their job, with what keeps it from becoming an estimate. */
export function sheetCustomer({ rows, numbers, mapping }: CustomerSheet, index: number, job?: string, enteredPrice?: string): SheetCustomer {
  const row = rows[index];
  const cell = (field: SheetField) => mapping[field] === undefined ? "" : (row[mapping[field]!] ?? "").trim();
  const name = cell("name") || [cell("first"), cell("last")].filter(Boolean).join(" ");
  const street = [cell("street"), cell("street2")].filter(Boolean).join("\n");
  const address = mapping.city === undefined && street ? oneCellAddress(street)
    : { street, city: cell("city"), state: cell("state"), postalCode: cell("zip") };
  const raw = enteredPrice?.trim() ?? cell("price");
  const price = raw ? unitPrice(raw) : "";
  const work = (job ?? cell(mapping.requested === undefined ? "job" : "requested")).trim();
  const date = cell("lastVisit");
  const visit = {
    job: cell(mapping.performed === undefined ? "job" : "performed"),
    lastVisit: isoDate(date.replace(/[ T]\d\d:\d\d(?::\d\d)?$/, "")) || date,
  };
  return {
    number: numbers[index], name, phone: cell("phone").replace(/^'(?=\+)/, ""), email: cell("email"), job: work, visit, price: price ?? raw,
    address: { ...address, postalCode: zipCode(address.postalCode) },
    problem: !name ? "Add the customer’s name" : !work ? "Add a job" : price === undefined ? "Check the price" : "",
  };
}

/** The estimate a row becomes: the part written once for everyone, this customer and job, and the row's price as a line. */
export function sheetEstimate(shared: GuestSalesFields, customer: SheetCustomer): GuestSalesFields {
  const lines = shared.lines.filter(line => line.description.trim() || line.unitPrice.trim());
  if (customer.price) lines.push({ description: customer.job, quantity: "1", unit: "ea", unitPrice: customer.price });
  return { ...shared, customer: customer.name, address: { ...customer.address }, job: customer.job, lines };
}
