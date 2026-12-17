import { useEffect, useMemo, useState } from "react";
import { Download, Phone, Printer, Search } from "lucide-react";
import { MailingLabels } from "../../../components/MailingLabels";
import { workLink } from "../../../kept/link";
import { OpenInWorkspace } from "../../../kept/OpenInWorkspace";
import { saveFile } from "../../../kept/save";
import { ShareWork } from "../../../kept/ShareWork";
import { workFile } from "../../../kept/work";
import { postalLines } from "../../../lib/postalAddress";
import { customerLists, type CustomerList, type KeptCustomer } from "./customerList";

/** The customers kept on this device: find one to start their next estimate, print labels, or take the list along. */
export function GuestCustomers({ customers, list, onEstimate }: {
  customers: KeptCustomer[];
  list?: CustomerList;
  onEstimate: (customer: KeptCustomer) => void;
}) {
  const [search, setSearch] = useState("");
  const [labels, setLabels] = useState(false);
  const [codeOpen, setCodeOpen] = useState(false);
  const [link, setLink] = useState<string>();
  useEffect(() => {
    let live = true;
    setLink(undefined);
    if (list) void workLink(customerLists, list).then(made => { if (live) setLink(made); });
    return () => { live = false; };
  }, [list]);
  const typed = search.trim().toLowerCase();
  const matching = useMemo(() => customers.filter(customer =>
    [customer.name, ...postalLines(customer.address), customer.phone, customer.email]
      .some(value => value.toLowerCase().includes(typed))), [customers, typed]);
  const addresses = useMemo(() => matching.map(customer => ({ name: customer.name, ...customer.address })), [matching]);
  return <section className="gs-saved gs-customers" aria-labelledby="gs-customers-heading">
    <h2 id="gs-customers-heading">Customers ({customers.length})</h2>
    <div className="gs-output-actions">
      <a href="../service-calls/" className="btn"><Phone size={15} /> Service call list</a>
      <button type="button" className="btn" disabled={!matching.length} onClick={() => setLabels(true)}>
        <Printer size={15} /> Print labels
      </button>
      <ShareWork link={link} title="Customers" noun="customer list" codeOpen={codeOpen} onCodeOpen={setCodeOpen} />
      {list && <button type="button" className="btn" onClick={() => void saveFile(
        new Blob([workFile(list)], { type: "application/json" }), "Customers.bomcad.json")}>
        <Download size={15} /> Save list
      </button>}
    </div>
    <label className="sq-field">Find by name, address or phone
      <span className="gs-search">
        <Search size={15} aria-hidden="true" />
        <input className="input" type="search" value={search} onChange={event => setSearch(event.target.value)} />
      </span>
    </label>
    {matching.length === 0 && <p>No customers match that search.</p>}
    <ul className="gs-saved-list">
      {matching.map(customer => <li key={customer.id}>
        <button type="button" className="gs-saved-row" onClick={() => onEstimate(customer)}>
          <strong>{customer.name}</strong>
          <span>{postalLines(customer.address).join(", ") || customer.phone || customer.email}</span>
          <span className="gs-saved-state">New estimate</span>
        </button>
      </li>)}
    </ul>
    {list && <OpenInWorkspace kind={customerLists} work={list} />}
    {labels && <MailingLabels addresses={addresses} onClose={() => setLabels(false)} />}
  </section>;
}
