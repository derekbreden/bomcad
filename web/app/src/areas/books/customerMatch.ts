import { zipCode, type PostalAddress } from "../../lib/postalAddress";
import type { MasterContactItem } from "./components/ContactsBookPanel";

const plain = (text: string) => text.trim().replace(/\s+/g, " ").toLowerCase();

function key(name: string, street: string, street2: string, city: string, state: string, postalCode: string) {
  return [name, street, street2, city, state, zipCode(postalCode)].map(plain).join("|");
}

/** Who someone is to Books: a name at an address, whatever the case or spacing. */
export function personKey(name: string, address: PostalAddress) {
  const [street = "", ...more] = address.street.split("\n");
  return key(name, street, more.join(", "), address.city, address.state, address.postalCode);
}

/** The same key for a customer Books already keeps. */
export function contactKey(contact: MasterContactItem) {
  const raw = (contact.raw.billing_address ?? contact.raw.address ?? {}) as { street2?: unknown };
  return key(contact.name, contact.street ?? "", typeof raw.street2 === "string" ? raw.street2 : "",
    contact.city ?? "", contact.state ?? "", contact.postalCode ?? "");
}
