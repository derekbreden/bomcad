import { visitDates, visitTerms, visitsThrough, type VisitSeries } from "./visitDates";
import { createPortal } from "react-dom";
import { useId, useState, type FormEvent } from "react";
import { bomcadApi, formatApiError } from "../../api/client";
import { DrawerModal } from "../../components/DrawerModal";
import { formatMoney, formatShortDate, todayIsoDate } from "../../lib/format";
import { SearchSelect } from "../books/components/SearchSelect";
import type { LiveServiceCustomer } from "../books/components/ServiceCrmPanel";
import { CreateProjectModal } from "./IssueModals";
import { sampleWork, trialWork, serviceLocation, type SalesVisitLine, useServiceCustomers, type Job, type Visit, type useWork } from "./work";

type Work = ReturnType<typeof useWork>;

export function ProjectField({ work, value, onChange, required = false }: {
  work: Work; value: string; onChange: (key: string) => void; required?: boolean;
}) {
  const [create, setCreate] = useState(false);
  const choices = work.projects.data ?? [];
  const id = useId();
  return (
    <div className="field">
      <div className="work-row">
        <label htmlFor={id}>Project{!required && " (optional)"}</label>
        {work.canEditIssues && <button type="button" className="btn-link" onClick={() => setCreate(true)}>New project</button>}
      </div>
      {work.projects.isError ? <p role="alert">Couldn’t load projects.</p> : (
        <select className="select" id={id} name="project" required={required} value={value} onChange={(e) => onChange(e.target.value)}>
          <option value="">{required ? "Choose a project" : "No project"}</option>
          {choices.map((p) => <option key={p.key} value={p.key}>{p.name}</option>)}
        </select>
      )}
      {create && createPortal(<CreateProjectModal open tenant={work.tenant} company={work.company} members={[]}
        onClose={() => setCreate(false)} onCreated={(project) => { onChange(project.key); void work.refresh(); }} />, document.body)}
    </div>
  );
}

export interface VisitOrder {
  line: SalesVisitLine;
  customer: string;
  customerId: string;
  terms: number;
  currency: string;
  description: string;
  quantity: string;
  rate: string;
  location?: string;
}

export type ScheduleInput = {
  sales_line?: SalesVisitLine;
  source: "job" | "route" | "return_visit";
  ticket_key?: string;
  ticket_version?: number;
  original?: string;
  route_id?: string;
  name?: string;
  price?: string;
  taxable?: boolean;
  customer_id?: string;
  property_id?: string;
  payment_terms_days?: number;
  customer?: string;
  phone?: string;
  location?: string;
  visit_date: string;
  repeat?: VisitSeries;
  start_time?: string;
  project_key?: string;
  crew_id?: string;
  crew_instructions?: string;
  notes?: string;
}

function customerLabel(customer: LiveServiceCustomer) {
  return customer.email || customer.phone || customer.billing_address?.street || customer.properties[0]?.label;
}

export function ScheduleVisit({ work, previous, callback, sale, onClose, onSaved, date, crew, initialCadence, initialCustomerId, initialPropertyId }: {
  date?: string; crew?: string; callback?: { key:string; version:number };
  initialCadence?: VisitSeries["cadence"]; initialCustomerId?: string; initialPropertyId?: string;
  work: Work; previous?: Job; sale?: VisitOrder; onClose: () => void; onSaved: (id: string, visit: Visit) => void;
}) {
  const { tenant, refresh } = work;
  const [ticket] = useState(callback);
  const [first, setFirst] = useState(() => date ?? (previous ? "" : todayIsoDate()));
  const [cadence, setCadence] = useState<VisitSeries["cadence"] | "">(initialCadence ?? "");
  const [total, setTotal] = useState(String(initialCadence && previous?.visit.appointment?.agreement?.count || 4));
  const [end, setEnd] = useState<string>();
  const count = cadence && end !== undefined ? visitsThrough(first, cadence, end) : Number(total);
  const repeat = cadence ? { cadence, count } : undefined;
  const ready = !repeat || (Number.isInteger(repeat.count) && repeat.count >= 2 && repeat.count <= 52);
  const last = ready && first && repeat && first.length === 10 ? visitDates(first, repeat).at(-1) : undefined;
  const [customerId, setCustomerId] = useState(initialCustomerId ?? "");
  const [creating, setCreating] = useState(false);
  const [newName, setNewName] = useState("");
  const [terms, setTerms] = useState("15");
  const renewing = !!initialCadence && !!previous;
  const setRate = renewing && previous.lines.length === 1 && Number(previous.lines[0].quantity) === 1;
  const [price, setPrice] = useState(setRate ? previous.subtotal : "");
  const noCharge = price !== "" && Number(price) === 0;
  const [addSite, setAddSite] = useState(false);
  const [project, setProject] = useState(previous?.visit.appointment?.project_key ?? "");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const formId = useId();
  const customers = useServiceCustomers(tenant, !previous && !sale);
  const choices = (customers.data ?? []).filter(c => c.active !== false).sort((a,b) => a.name.localeCompare(b.name));
  const newAccount = creating || choices.length === 0;
  const customer = newAccount ? undefined : choices.find(c => c.customer_id === customerId);
  const normalized = (name: string) => name.trim().replace(/\s+/g, " ").toLowerCase();
  const matches = newAccount && newName.trim() ? choices.filter(c => normalized(c.name) === normalized(newName)) : [];
  const choose = (id: string) => { setCustomerId(id); setCreating(false); setAddSite(false); setError(""); };
  const address = customer?.billing_address;
  const billing = address && [address.street, address.street2, address.city, address.state, address.postal_code].filter(Boolean).join(", ");
  const sites = customer?.properties ?? [];
  const sold = sale && (Number(sale.quantity) * Number(sale.rate)).toFixed(2);
  const customerReady = !!sale || !!previous || (!customers.isError && !customers.isLoading && !matches.length && (!!customer || newAccount));
  const submit = async (e: FormEvent<HTMLFormElement>) => {
    if (e.target !== e.currentTarget) return;
    e.preventDefault();
    if (!customerReady || !first || !ready || busy) return;
    const form = new FormData(e.currentTarget);
    const text = (name: string) => String(form.get(name) ?? "").trim();
    const time = text("time");
    const args: ScheduleInput = {
      ...(ticket && previous ? {
        source:"return_visit", original:previous.visit.visit_id, ticket_key:ticket.key, ticket_version:ticket.version,
      } : sale ? {
        source: "job", customer_id: sale.customerId, name: sale.description, price: sold,
        location: text("location"), sales_line: sale.line,
      } : setRate ? {
        source: "job", name: previous.name, price, taxable: !noCharge && !!text("taxable"),
        customer_id: previous.visit.customer_id, property_id: previous.visit.property_id,
      } : previous ? { source: "route", route_id: previous.visit.route_id } : {
        source: "job", name: text("job"), price, taxable: !noCharge && !!text("taxable"),
        location: text("location") || undefined,
        ...(customer ? { customer_id: customerId, property_id: text("property") || undefined } :
          { customer: newName.trim(), phone: text("phone") || undefined, payment_terms_days: Number(terms) }),
      }),
      visit_date: first, repeat, start_time: time ? time + ":00" : undefined,
      project_key: ticket ? undefined : project || undefined, crew_id: text("crew") || undefined, notes: text("notes") || undefined,
      crew_instructions: text("instructions") || undefined,
    };
    setBusy(true); setError("");
    try {
      const visit = sampleWork ? (await trialWork(tenant)).schedule(args, sale) : await bomcadApi.booksOp<Visit>(tenant, "books.service.visits.schedule", args);
      await refresh();
      onSaved(visit.visit_id, visit);
    } catch (err) {
      setError(formatApiError(err).message);
      if (ticket) await refresh();
      setBusy(false);
    }
  };
  return (
    <DrawerModal open onClose={() => !busy && onClose()} title={ticket ? "Schedule return" : sale ? "Schedule work" : renewing ? "Renew agreement" : previous ? "Schedule another visit" : initialCadence ? "Schedule visits" : "New job"}
      subtitle={sale ? sale.customer + " · " + sale.line.order_id : previous && `${previous.name} · ${previous.customer}`} variant="drawer" width="md" testId="schedule-visit"
      footer={<>
        <button className="btn btn-ghost" disabled={busy} onClick={onClose}>Cancel</button>
        <button className="btn btn-primary" form={formId} disabled={busy || !customerReady || !ready || !first}>{busy ? "Scheduling…" : repeat && ready ? `Schedule ${count} visits` : "Schedule visit"}</button>
      </>}>
      <form id={formId} className="work-form" onChange={() => setError("")} onSubmit={(e) => void submit(e)}>
        {ticket && previous && <div className="work-note">
          <strong>No charge · {ticket.key}</strong>
          <p>{previous.location || previous.customer} · Job {previous.visit.visit_id}</p>
          <small>The ticket stays open for customer confirmation.</small>
        </div>}
        {sale && <div className="work-form">
          <div className="work-note">
            <strong>{sale.description}</strong>
            <p>{sale.quantity} {sale.line.unit} × {formatMoney(sale.rate, sale.currency)} · {formatMoney(sold!, sale.currency)} on this order</p>
          </div>
          <label className="field">Service location
            <input className="input" name="location" defaultValue={sale.location} required pattern=".*\S.*" />
          </label>
        </div>}
        {!previous && !sale && <>
          <label className="field">Job name<input className="input" name="job" autoFocus required maxLength={160} pattern=".*\S.*" /></label>
          {customers.isError ? <p role="alert">Couldn’t load customers. <button type="button" className="btn-link" onClick={() => void customers.refetch()}>Try again</button></p>
            : customers.isLoading ? <span className="cell-muted">Loading customers…</span> : <>
              <div className="field">
                <div className="work-row">
                  <label htmlFor={formId + "-customer"}>{newAccount ? "Customer name" : "Customer"}</label>
                  {choices.length > 0 && <button type="button" className="btn-link" onClick={() => {
                    choose(""); setCreating(!newAccount);
                  }}>{newAccount ? "Find customer" : "New customer"}</button>}
                </div>
                {newAccount ? <input className="input" id={formId + "-customer"} name="customer" value={newName} required pattern=".*\S.*"
                  onChange={event => setNewName(event.target.value)} />
                  : <SearchSelect id={formId + "-customer"} ariaLabel="Customer" placeholder="Search by name, email or phone"
                      value={customerId} required onChange={choose} emptyText="No matching customers"
                      options={choices.map(c => ({
                        value: c.customer_id, label: c.name, detail: customerLabel(c) || visitTerms(c.payment_terms_days ?? 15),
                        aside: c.email && c.phone ? c.phone : undefined,
                      }))} />}
                {matches.map(c => <button type="button" key={c.customer_id} className="btn-link" onClick={() => choose(c.customer_id)}>
                  Use {c.name} · {customerLabel(c) || visitTerms(c.payment_terms_days ?? 15)}
                </button>)}
                {customer && <span className="cell-muted">{visitTerms(customer.payment_terms_days ?? 15)}</span>}
              </div>
              {newAccount && !matches.length && <div className="form-grid">
                <label className="field">Customer phone (optional)
                  <input type="tel" name="phone" className="input" autoComplete="off" />
                </label>
                <label className="field">Payment terms (days)
                  <input type="number" className="input num" name="terms" inputMode="numeric" min="0" max="365" required value={terms}
                    onChange={event => setTerms(event.target.value)} />
                  {terms !== "" && Number.isInteger(+terms) && +terms >= 0 && +terms <= 365 && <span className="cell-muted">{visitTerms(+terms)}</span>}
                </label>
              </div>}
              {(customer || newAccount) && <div className="field" key={customer?.customer_id ?? ""}>
                <div className="work-row">
                  <label htmlFor={formId + "-site"}>Service location{!sites.length && " (optional)"}</label>
                  {!!sites.length && <button type="button" className="btn-link" onClick={() => setAddSite(!addSite)}>
                    {addSite ? "Saved locations" : "New location"}
                  </button>}
                </div>
                {sites.length && !addSite ? <select className="select" id={formId + "-site"} name="property" required
                  defaultValue={customerId === initialCustomerId ? initialPropertyId : undefined}>
                  {sites.length > 1 && <option value="">Choose a location</option>}
                  {sites.map(p => <option key={p.property_id} value={p.property_id}>{serviceLocation(p, customer?.name) || p.label}</option>)}
                </select> : <input className="input" id={formId + "-site"} name="location" autoComplete="off"
                  list={billing ? formId + "-addresses" : undefined} required={addSite} pattern=".*\S.*" />}
                {billing && <datalist id={formId + "-addresses"}><option value={billing}>Billing address</option></datalist>}
              </div>}
            </>}
        </>}
        {renewing && <div className="work-note">
          <strong>{previous.location}</strong>
          <p>Previous agreement · {formatMoney(previous.subtotal,previous.currency)} per visit</p>
        </div>}
        {(!sale && (!previous || setRate)) && <>
          <div className="form-grid">
            <label className="field">Agreed price per visit
              <input type="number" min="0" step="0.01" className="input num" inputMode="decimal"
                name="price" value={price} onChange={event => setPrice(event.target.value)} required />
            </label>
            <label className="work-row" style={{ justifyContent: "flex-start" }}>
              <input type="checkbox" checked={noCharge} onChange={event => setPrice(event.target.checked ? "0" : "")} />
              No charge
            </label>
          </div>
          {!sampleWork && !noCharge && <label className="work-row" style={{ justifyContent: "flex-start" }}>
            <input type="checkbox" name="taxable" defaultChecked={renewing ? previous.visit.appointment?.lines?.some(l => l.taxable) : !!initialCadence} /> Taxable service
          </label>}
        </>}
        <div className="form-grid">
          <label className="field">Visit date<input className="input" name="date" type="date" min={ticket ? previous?.visit.visit_date : undefined} value={first} onChange={event => setFirst(event.target.value)} required /></label>
          <label className="field">Start time (optional)<input className="input" name="time" type="time" defaultValue={ticket ? "" : previous?.visit.appointment?.start_time?.slice(0,5)} /></label>
        </div>
        {!sale && !ticket && <div className="form-grid">
          <label className="field">Repeat<select className="select" value={cadence}
            onChange={event => setCadence(event.target.value as typeof cadence)}>
            <option value="">Just once</option>
            <option value="weekly">Weekly</option>
            <option value="biweekly">Every two weeks</option>
            <option value="monthly">Monthly</option>
          </select></label>
          {cadence && (end === undefined ? <label className="field">Total visits<input type="number" min={2} max={52} step={1}
            className="input" value={total} onChange={event => setTotal(event.target.value)} required /></label>
            : <label className="field">Through date<input type="date" className="input" value={end} min={first}
              onChange={event => setEnd(event.target.value)} required /></label>)}
        </div>}
        {cadence && <div className="work-row">
          {last ? <span className="cell-muted">{count} visits · Last visit · {formatShortDate(last, true)}</span>
            : end && <span role="alert">Choose a date covering 2 to 52 visits.</span>}
          <button className="btn-link" type="button" onClick={() => setEnd(end === undefined ? last ?? "" : undefined)}>
            {end === undefined ? "Set an end date" : "Set a visit count"}</button>
        </div>}
        <label className="field">Assigned to<input className="input" name="crew" list={formId+"-crews"} placeholder="Person or crew"
          defaultValue={previous?.visit.crew_id ?? crew} /></label>
        <datalist id={formId+"-crews"}>{work.crews.map((crew) => <option value={crew} key={crew} />)}</datalist>
        <label className="field">Crew instructions<textarea className="textarea" name="instructions" rows={2} defaultValue={initialCadence ? previous?.visit.appointment?.crew_instructions : undefined} /></label>
        <details>
          <summary>Private visit notes</summary>
          <textarea className="textarea" aria-label="Private visit notes" name="notes" rows={2} />
        </details>
        {!ticket && <ProjectField work={work} value={project} onChange={setProject} />}
        {error && <p role="alert">{error}</p>}
      </form>
    </DrawerModal>
  );
}
