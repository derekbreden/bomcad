import { useState } from "react";
import { createPortal } from "react-dom";
import { ChevronRight, Copy, Printer, Share } from "lucide-react";
import { DrawerModal } from "../../components/DrawerModal";
import { countOf, formatShortDate } from "../../lib/format";
import { useAppState } from "../../state/AppStateContext";
import type { LiveServiceCustomer } from "../books/components/ServiceCrmPanel";
import { agreementLabel } from "./agreements";
import { visitTime } from "./visitDates";
import { jobStatus, serviceLocation, useServiceCustomers, type Job, type useWork } from "./work";

const dateLabel = new Intl.DateTimeFormat("en-US", { dateStyle: "full", timeZone: "UTC" });
const preparedAt = new Intl.DateTimeFormat("en-US", {
  month: "short", day: "numeric", hour: "numeric", minute: "2-digit", timeZoneName: "short",
});

const options = {
  instructions: "Crew instructions",
  code: "Gate codes",
  phone: "Phone numbers",
};
type Includes = Partial<Record<keyof typeof options, boolean>>;

export function routeStop(job: Job, customer?: LiveServiceCustomer) {
  const { visit } = job;
  const site = customer?.properties.find(p => p.property_id === visit.property_id);
  const current = site && serviceLocation(site, job.customer);
  const returning = !!visit.appointment?.return_visit;
  const changed = returning && !!customer && (!site || current !== job.location);
  const held = jobStatus(job) === "On hold" || changed;
  return {
    day: dateLabel.format(new Date(visit.visit_date + "T00:00:00Z")),
    agreement: agreementLabel(visit),
    time: visitTime(visit) || "Time open",
    customer: job.customer,
    job: job.name,
    location: (returning ? job.location : current ?? job.location) || "Location not set",
    held,
    warning: changed ? "Confirm the original address with dispatch" : site?.dog_warning ? "Dog on the property" : "",
    instructions: held ? "" : [site?.notes, visit.appointment?.crew_instructions].filter(Boolean).join("\n"),
    code: !held && site?.gate_code ? "Gate code " + site.gate_code : "",
    phone: !held && site ? customer?.phone ?? "" : "",
  };
}

type Stop = ReturnType<typeof routeStop>;

function StopDetails({ stop }: { stop: Stop }) {
  const number = stop.phone.replace(/[ ().-]/g, "");
  return <div className="crew-stop">
    <div>
      <strong>{stop.time}</strong>
      {stop.held && <b className="work-hold">On hold</b>}
    </div>
    <div>
      <strong>{stop.customer}</strong>
      <span>{stop.job}</span>
      {stop.agreement && <span>{stop.agreement}</span>}
      <span>{stop.location}</span>
      {stop.warning && <b className="work-hold">{stop.warning}</b>}
      {stop.instructions && <span className="crew-directions">{stop.instructions}</span>}
      {stop.code && <span>{stop.code}</span>}
      {stop.phone && (/^\+?\d+$/.test(number)
        ? <a href={"tel:" + number}>{stop.phone}</a>
        : <span>{stop.phone}</span>)}
    </div>
  </div>;
}

function routeText(heading: string, summary: string, stops: Stop[]) {
  return [heading + "\n" + summary, ...stops.map(stop => [
    stop.day, [stop.time, stop.held && "On hold", stop.customer].filter(Boolean).join(" · "),
    stop.job, stop.agreement, stop.location, stop.warning, stop.instructions, stop.code, stop.phone,
  ].filter(Boolean).join("\n"))].join("\n\n");
}

export function useCrewRoutes(work: ReturnType<typeof useWork>, crew: string, visits: Job[]) {
  const customers = useServiceCustomers(work.tenant, work.canSchedule && !!crew);
  const accounts = new Map(customers.data?.map(c => [c.customer_id, c]));
  const routes = new Map<string, Stop[]>();
  const locations = new Map<string, string>();
  for (const job of visits) {
    const { crew_id, visit_id, status, billed_invoice_id } = job.visit;
    const stop = routeStop(job, accounts.get(job.visit.customer_id));
    locations.set(visit_id, stop.location);
    if (!crew_id || status !== "scheduled" || billed_invoice_id) continue;
    const stops = routes.get(crew_id) ?? [];
    stops.push(stop);
    routes.set(crew_id, stops);
  }
  return {
    routes, locations,
    refresh() {
      void work.jobs.refetch();
      void customers.refetch();
    },
    loading: work.jobs.isFetching || customers.isFetching,
    offline: work.jobs.isPaused || customers.isPaused,
    failed: !customers.data || customers.isError,
    asOf: work.jobs.dataUpdatedAt,
  };
}

export function CrewRoute({ open, schedule, crew, day, through, onClose }: {
  through?: string;
  open: boolean; schedule: ReturnType<typeof useCrewRoutes>; crew: string; day: string; onClose: () => void;
}) {
  const [choice, setChoice] = useState(crew);
  const date = through ? formatShortDate(day, day.slice(0,4) !== through.slice(0,4)) + " – " + formatShortDate(through, true)
    : dateLabel.format(new Date(day + "T00:00:00Z"));
  const { routes, loading, offline, failed, refresh, asOf } = schedule;
  const title = choice ? choice + (through ? " · Weekly route" : " · Crew route") : "Choose a crew";
  const stops = routes.get(choice)?.map((stop,i,all) => ({ ...stop, day: through && all[i-1]?.day !== stop.day ? stop.day : "" }));
  if (!choice || loading || offline || failed || !stops) {
    if (!open) return null;
    return <DrawerModal open title={title} subtitle={date} onClose={onClose}>
      {offline ? <p role="alert">Reconnect to check the schedule.</p>
        : loading ? <p role="status">Checking the schedule…</p>
        : !routes.size || (choice && !stops) ? <p>No scheduled visits left.</p>
        : !choice ? [...routes].map(([name, visits]) => <button key={name} className="work-related" onClick={() => setChoice(name)}>
          <span>{name}<small>{countOf(visits.length, "visit")}</small></span>
          <ChevronRight size={16} />
        </button>)
        : <p role="alert">Couldn’t load service locations. <button className="btn-link" onClick={refresh}>Try again</button></p>}
    </DrawerModal>;
  }
  return <RoutePreview open={open} title={title} date={date} stops={stops} onClose={onClose} asOf={asOf}
    onChange={!crew && routes.size > 1 ? () => setChoice("") : undefined} />;
}

function RoutePreview({ open, title, date, stops, onClose, onChange, asOf }: {
  open: boolean; title: string; date: string; stops: Stop[]; onClose: () => void; onChange?: () => void; asOf: number;
}) {
  const { activeTenantObj } = useAppState();
  const [include, setInclude] = useState<Includes>({});
  const [result, setResult] = useState<"copied" | "manual" | "failed">();
  const available = (Object.keys(options) as (keyof typeof options)[]).filter(key => stops.some(s => s[key]));
  const shown = stops.map(stop => ({
    ...stop,
    instructions: include.instructions ? stop.instructions : "",
    code: include.code ? stop.code : "",
    phone: include.phone ? stop.phone : "",
  }));
  const holds = shown.filter(s => s.held).length;
  const summary = [countOf(shown.length - holds, "stop"), holds && holds + " on hold", "As of " + preparedAt.format(asOf)].filter(Boolean).join(" · ");
  const company = activeTenantObj?.legal_name;
  const paper = createPortal(<article className="service-print crew-paper">
    <table>
      <thead><tr><th>
        <small>{company}</small>
        <header><h1>{title}</h1><b>{date}</b></header>
        <small>{summary}</small>
      </th></tr></thead>
      <tbody>{shown.map((stop, index) => <tr key={index}><td>{stop.day && <h3>{stop.day}</h3>}<StopDetails stop={stop} /></td></tr>)}</tbody>
    </table>
  </article>, document.body);
  if (!open) return paper;
  const text = routeText([company, title, date].filter(Boolean).join("\n"), summary, shown);
  const canShare = typeof navigator.share === "function";
  const copy = async () => {
    try { await navigator.clipboard.writeText(text); setResult("copied"); }
    catch { setResult("manual"); }
  };
  const share = async () => {
    setResult(undefined);
    try { await navigator.share({ title, text }); }
    catch (err) { if (!(err instanceof DOMException && err.name === "AbortError")) setResult("failed"); }
  };
  return <DrawerModal open title={title} subtitle={date} onClose={onClose} footer={<>
    {result === "failed" && <span role="alert">Couldn’t share. Copy the route instead.</span>}
    {result === "manual" && <label className="field">Select and copy the route
      <textarea autoFocus readOnly className="textarea" rows={4} value={text} onFocus={event => event.target.select()} />
    </label>}
    <button className="btn" onClick={() => window.print()}><Printer size={15} />Print</button>
    <button className={canShare ? "btn" : "btn btn-primary"} onClick={() => void copy()}>
      <Copy size={15} /><span aria-live="polite">{result === "copied" ? "Copied" : "Copy route"}</span>
    </button>
    {canShare && <button className="btn btn-primary" onClick={() => void share()}><Share size={15} />Share</button>}
  </>}>
    <div className="work-row">
      <small>{summary}</small>
      {onChange && <button className="btn-link" onClick={onChange}>Change crew</button>}
    </div>
    {available.length > 0 && <fieldset className="crew-include">
      <legend>Include on route</legend>
      {available.map(key => <label key={key}>
        <input type="checkbox" checked={!!include[key]} onChange={event => {
          setInclude({ ...include, [key]: event.target.checked }); setResult(undefined);
        }} />{options[key]}
      </label>)}
    </fieldset>}
    <div className="crew-stops">{shown.map((stop, index) => <div key={index}>
      {stop.day && <h3>{stop.day}</h3>}<StopDetails stop={stop} />
    </div>)}</div>
    {paper}
  </DrawerModal>;
}
