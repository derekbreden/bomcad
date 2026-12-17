import { useMemo, useState } from "react";
import { useQueryClient } from "@tanstack/react-query";
import { bomcadApi, formatApiError } from "../../api/client";
import { countOf } from "../../lib/format";
import { emitNavHints } from "../../lib/navHints";
import { postalLines, zipCode } from "../../lib/postalAddress";
import { contactKey, personKey } from "./customerMatch";
import { ReceiveFrame, type ReceiverProps } from "../../receive/frame";
import { useAppState } from "../../state/AppStateContext";
import type { CustomerListFields } from "../operations/guest/customerList";
import { newContactId, useMasterContacts } from "./components/ContactsBookPanel";

/**
 * Brings a customer list into Books: each person already there, the same name at the same
 * address, is matched, and everyone else becomes a customer of their own, so two people with the
 * same name are two customers.
 */
export function CustomerListReceiver({ work, tenant, company, finish }: ReceiverProps<CustomerListFields>) {
  const { navigate } = useAppState();
  const client = useQueryClient();
  const books = useMasterContacts("customers", true, company.code);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const rows = useMemo(() => {
    const known = new Map((books.data ?? []).map(contact => [contactKey(contact), contact]));
    return work.draft.customers.map(customer => ({ customer, match: known.get(personKey(customer.name, customer.address)) }));
  }, [books.data, work.draft.customers]);
  const arriving = rows.filter(row => !row.match);

  async function bringIn() {
    if (busy || !books.data) return;
    setBusy(true);
    setError("");
    try {
      const taken = books.data.map(contact => contact.id);
      for (const { customer } of arriving) {
        const id = newContactId("customers", customer.name, taken);
        taken.push(id);
        const [street = "", ...more] = customer.address.street.split("\n");
        const addressed = [customer.address.street, customer.address.city, customer.address.state, customer.address.postalCode]
          .some(part => part.trim());
        await bomcadApi.createMaster(tenant, "customers", {
          id, company: company.code, code: id, name: customer.name.trim(),
          ...(customer.email.trim() && { email: customer.email.trim() }),
          ...(customer.phone.trim() && { phone: customer.phone.trim() }),
          ...(addressed && { billing_address: {
            street: street.trim(), ...(more.length && { street2: more.join(", ").trim() }), city: customer.address.city.trim(),
            state: customer.address.state.trim().toUpperCase(), postal_code: zipCode(customer.address.postalCode), country_iso2: "US",
          } }),
        });
      }
      await client.invalidateQueries({ queryKey: ["master-contacts", tenant] });
      emitNavHints({ "bomcad.books.moneyInTab": "customers" });
      navigate("books.money-in");
      finish();
    } catch (err) {
      setError(formatApiError(err).message);
      setBusy(false);
      void books.refetch();
    }
  }

  return <ReceiveFrame busy={busy} actions={books.data &&
    <button type="button" className="btn btn-primary" disabled={busy} onClick={() => void bringIn()}>
      {busy ? "Saving…" : arriving.length ? "Add " + countOf(arriving.length, "customer") : "Open customers"}
    </button>}>
    <section className="receive-summary" aria-label="Customer list">
      <h3>{countOf(rows.length, "customer")}</h3>
      {books.data && <p className="cell-muted">{rows.length - arriving.length} already in {company.name} · {arriving.length} new</p>}
    </section>
    {books.isPending ? <p role="status">Checking the customers in Books…</p>
      : books.isError ? <p role="alert">Couldn’t check the customers in Books.</p>
      : <div className="table-wrap">
        <table className="data-table stack-on-phone">
          <thead><tr><th>Customer</th><th>Address</th><th>In Books</th></tr></thead>
          <tbody>{rows.map(({ customer, match }) => <tr key={customer.id}>
            <td data-label="Customer">{customer.name}</td>
            <td data-label="Address">{postalLines(customer.address).join(", ") || "—"}</td>
            <td data-label="In Books">{match ? "Already there" : "New"}</td>
          </tr>)}</tbody>
        </table>
      </div>}
    {error && <p role="alert">{error}</p>}
  </ReceiveFrame>;
}
