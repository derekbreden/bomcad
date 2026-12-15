import { createPortal } from "react-dom";
import { useId, useState, type FormEvent } from "react";
import { useQuery } from "@tanstack/react-query";
import { bomcadApi, formatApiError } from "../../api/client";
import { DrawerModal } from "../../components/DrawerModal";
import { todayIsoDate } from "../../lib/format";
import type { LiveServiceCustomer } from "../books/components/ServiceCrmPanel";
import { CreateProjectModal } from "./IssueModals";
import { sampleWork, type Job, type Visit, type useWork } from "./work";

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

export type ScheduleInput = {
  source: "job" | "route";
  route_id?: string;
  name?: string;
  price?: string;
  customer_id?: string;
  property_id?: string;
  customer?: string;
  location?: string;
  visit_date: string;
  start_time?: string;
  project_key?: string;
  crew_id?: string;
  notes?: string;
}

export function ScheduleVisit({ work, previous, onClose, onSaved }: {
  work: Work; previous?: Job; onClose: () => void; onSaved: (id: string) => void;
}) {
  const { tenant, refresh } = work;
  const [customerId, setCustomerId] = useState("");
  const [project, setProject] = useState(previous?.visit.appointment?.project_key ?? "");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const formId = useId();
  const crews = new Set(work.jobs.data?.flatMap((job) => job.visit.crew_id ? [job.visit.crew_id] : []));
  const customers = useQuery({
    queryKey: ["books-service-customers", tenant],
    queryFn: async () => sampleWork ? (await sampleWork).customers() : bomcadApi.booksOp<LiveServiceCustomer[]>(tenant, "books.service.customers.list", {}),
    enabled: !previous, retry: false,
  });
  const choices = Array.isArray(customers.data) ? customers.data.filter((customer) => customer.properties.length) : [];
  const customer = choices.find((c) => c.customer_id === customerId);
  const submit = async (e: FormEvent<HTMLFormElement>) => {
    if (e.target !== e.currentTarget) return;
    e.preventDefault();
    const form = new FormData(e.currentTarget);
    const text = (name: string) => String(form.get(name) ?? "").trim();
    const time = text("time");
    const args: ScheduleInput = {
      ...(previous ? { source: "route", route_id: previous.visit.route_id } : {
        source: "job", name: text("job"), price: text("price"),
        ...(customer ? { customer_id: customerId, property_id: text("property") } :
          { customer: text("customer"), location: text("location") }),
      }),
      visit_date: text("date"), start_time: time ? time + ":00" : undefined,
      project_key: project || undefined, crew_id: text("crew") || undefined, notes: text("notes") || undefined,
    };
    setBusy(true); setError("");
    try {
      const visit = sampleWork ? (await sampleWork).schedule(args) : await bomcadApi.booksOp<Visit>(tenant, "books.service.visits.schedule", args);
      await refresh();
      onSaved(visit.visit_id);
    } catch (err) {
      setError(formatApiError(err).message);
      setBusy(false);
    }
  };
  return (
    <DrawerModal open onClose={() => !busy && onClose()} title={previous ? "Schedule another visit" : "New job"}
      subtitle={previous && `${previous.name} · ${previous.customer}`} variant="drawer" width="md" testId="schedule-visit"
      footer={<>
        <button className="btn btn-ghost" disabled={busy} onClick={onClose}>Cancel</button>
        <button className="btn btn-primary" form={formId} disabled={busy || customers.isLoading}>{busy ? "Scheduling…" : "Schedule visit"}</button>
      </>}>
      <form id={formId} className="work-form" onSubmit={(e) => void submit(e)}>
        {!previous && <>
          <label className="field">Job name<input className="input" name="job" autoFocus required maxLength={160} pattern=".*\S.*" /></label>
          {choices.length > 0 && <label className="field">Customer<select className="select" value={customerId} onChange={(e) => setCustomerId(e.target.value)}>
            <option value="">New customer</option>
            {choices.map((entry) => <option key={entry.customer_id} value={entry.customer_id}>{entry.name}</option>)}
          </select></label>}
          {customer ? <label className="field">Service location<select className="select" name="property" key={customerId} required>
            {customer.properties.length > 1 && <option value="">Choose a location</option>}
            {customer.properties.map((p) => <option key={p.property_id} value={p.property_id}>{p.label}</option>)}
          </select></label> : <>
            <label className="field">Customer name<input className="input" name="customer" required pattern=".*\S.*" /></label>
            <label className="field">Service location (optional)<input className="input" name="location" /></label>
          </>}
          <label className="field">Agreed price per visit<input type="number" min="0.01" step="0.01" className="input num" inputMode="decimal" name="price" required /></label>
        </>}
        <div className="form-grid">
          <label className="field">Visit date<input className="input" name="date" type="date" defaultValue={todayIsoDate()} required /></label>
          <label className="field">Start time (optional)<input className="input" name="time" type="time" defaultValue={previous?.visit.appointment?.start_time?.slice(0,5)} /></label>
        </div>
        <label className="field">Assigned to<input className="input" name="crew" list={formId+"-crews"} placeholder="Person or crew"
          defaultValue={previous?.visit.crew_id} /></label>
        <datalist id={formId+"-crews"}>{[...crews].map((crew) => <option value={crew} key={crew} />)}</datalist>
        <ProjectField work={work} value={project} onChange={setProject} />
        <label className="field">Visit notes<textarea className="textarea" name="notes" rows={2} /></label>
        {error && <p role="alert">{error}</p>}
      </form>
    </DrawerModal>
  );
}
