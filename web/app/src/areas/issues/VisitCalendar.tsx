import { useId, useState, useRef } from "react";
import { ChevronLeft, ChevronRight, Route } from "lucide-react";
import { DrawerModal } from "../../components/DrawerModal";
import { bomcadApi, formatApiError } from "../../api/client";
import { countOf, formatShortDate, todayIsoDate } from "../../lib/format";
import { agreementLabel, selectedVisit, visitOrder, weekOf, type SelectedVisit } from "./agreements";
import { dayAfter, visitTime } from "./visitDates";
import { moveConflict } from "./visitSlots";
import { WeekQueue } from "./WeekQueue";
import { CrewRoute, useCrewRoutes } from "./CrewRoute";
import { jobStatus, sampleWork, trialWork, visitWhen, type Job, type VisitAssignment, type useWork } from "./work";

const weekday = new Intl.DateTimeFormat("en", { weekday: "short", timeZone: "UTC" });

type Work = ReturnType<typeof useWork>;

async function changeVisits(work: Work, visits: SelectedVisit[], from: string, to: string, assignment?: VisitAssignment) {
  if (sampleWork) (await trialWork(work.tenant)).move(visits, from, to, assignment);
  else await bomcadApi.booksOp(work.tenant, "books.service.visits.move", { visits, from, to, assignment });
  await work.refresh();
}

export function EditVisit({ work, job, onClose, assigning }: { work: Work; job: Job; onClose: () => void; assigning?: boolean }) {
  const [original,setOriginal] = useState(job);
  const { visit } = original;
  const latest = work.jobs.data?.find(j => j.visit.visit_id === visit.visit_id);
  const stale = latest && latest.revision !== original.revision ? latest : undefined;
  const form = useId();
  const [error, setError] = useState("");
  const [busy, setBusy] = useState(false);
  const save = async (data: FormData) => {
    if (busy || stale) return;
    const time = String(data.get("time") ?? "");
    setBusy(true); setError("");
    try {
      await changeVisits(work, [selectedVisit(original)], visit.visit_date, String(data.get("date")), {
        start_time: time ? time + ":00" : undefined,
        crew_id: String(data.get("crew") ?? "").trim() || undefined,
        crew_instructions: String(data.get("instructions") ?? "").trim(),
      });
      onClose();
    } catch (err) {
      setError(formatApiError(err).message);
      await work.refresh();
      setBusy(false);
    }
  };
  return <DrawerModal open onClose={() => !busy && onClose()} title={assigning ? "Assign crew" : "Change this visit"}
    subtitle={`${job.name} · ${job.customer}`} width="sm" testId="edit-visit"
    footer={<>
      <button className="btn btn-ghost" disabled={busy} onClick={onClose}>Cancel</button>
      {stale ? stale.visit.status === "scheduled" && <button key="load" type="button" className="btn btn-primary" disabled={busy}
        onClick={() => {setOriginal(stale);setError("");}}>Load current visit</button> :
        <button className="btn btn-primary" disabled={busy} type="submit" form={form}>{busy ? "Saving…" : "Save visit"}</button>}
    </>}>
    <form className="work-form" id={form} key={original.revision} onChange={() => setError("")}
      onSubmit={e => { e.preventDefault(); void save(new FormData(e.currentTarget)); }}>
      <label className="field">Visit date<input className="input" type="date" name="date" defaultValue={visit.visit_date} required /></label>
      <label className="field">Start time (optional)<input className="input" type="time" name="time" defaultValue={visit.appointment?.start_time?.slice(0,5)} /></label>
      <label className="field">Assigned to<input className="input" name="crew" required={assigning} pattern={assigning ? ".*\\S.*" : undefined} defaultValue={visit.crew_id} list={form+"-crews"} placeholder="Unassigned" /></label>
      <datalist id={form+"-crews"}>{work.crews.map(crew => <option value={crew} key={crew} />)}</datalist>
      <label className="field">Crew instructions<textarea className="textarea" name="instructions" rows={3} defaultValue={visit.appointment?.crew_instructions} /></label>
      {stale ? <div className="work-note" role="alert">
        <strong className="work-hold">This visit changed. Your edits are unsaved.</strong>
        <p>{visitWhen(stale.visit)} · {stale.visit.crew_id || "Unassigned"} · {jobStatus(stale)}</p>
        {stale.visit.appointment?.crew_instructions && <p>{stale.visit.appointment.crew_instructions}</p>}
      </div> : error && <p role="alert">{error}</p>}
    </form>
  </DrawerModal>;
}

export function VisitCalendar({ work, openJob, day, crew, onChange }: {
  work: Work; openJob: (job: Job) => void;
  day: string; crew: string; onChange: (value: { day: string; crew: string }) => void;
}) {
  const dateInput = useRef<HTMLInputElement>(null);
  const [selected, setSelected] = useState<SelectedVisit[]>([]);
  const [route, setRoute] = useState<"day" | "week">();
  const [target, setTarget] = useState(dayAfter(day, 1));
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const [notice, setNotice] = useState("");
  const today = todayIsoDate();
  const monday = weekOf(day);
  const sunday = dayAfter(monday, 6);
  const jobs = work.jobs.data ?? [];
  const { crews } = work;
  const shown = jobs.filter(({ visit }) => visit.visit_date >= monday && visit.visit_date <= sunday && (!crew || visit.crew_id === crew))
    .sort(visitOrder);
  const onDay = shown.filter(({ visit }) => visit.visit_date === day);
  const scheduled = onDay.filter(({visit}) => visit.status === "scheduled" && !visit.billed_invoice_id);
  const schedule = useCrewRoutes(work, crew, route === "week" ? shown : onDay);
  const assigned = scheduled.some(job => job.visit.crew_id);
  const thisWeek = shown.some(({visit}) => visit.crew_id && visit.status === "scheduled" && !visit.billed_invoice_id);
  const marked = (id: string) => selected.some(v => v.visit_id === id);
  const moving = scheduled.filter(({visit}) => marked(visit.visit_id));
  const conflict = moveConflict(moving, target, jobs);
  const choose = (ids: SelectedVisit[]) => {
    setSelected(ids); setError(""); setNotice("");
  };
  const pick = (date: string, nextCrew = crew) => {
    if (!date || busy) return;
    choose([]); onChange({ day: date, crew: nextCrew }); setTarget(dayAfter(date, 1));
  };
  const move = async () => {
    if (!selected.length || !target || day === target || busy || conflict) return;
    setError(""); setNotice(""); setBusy(true);
    try {
      await changeVisits(work, selected, day, target);
      pick(target);
      setNotice(`Moved ${countOf(selected.length, "visit")} to ${formatShortDate(target, true)}`);
    } catch (err) {
      setError(formatApiError(err).message);
      const refreshed = await work.jobs.refetch();
      if (selected.some(v => refreshed.data?.find(j => j.visit.visit_id === v.visit_id)?.revision !== v.revision)) setSelected([]);
    } finally {
      setBusy(false);
    }
  };
  return (
    <div className="visit-week">
      <div className="work-row">
        <div className="visit-controls">
          <button className="icon-btn" aria-label="Previous week" disabled={busy} onClick={() => pick(dayAfter(day,-7))}><ChevronLeft size={16} /></button>
          <input className="input" type="date" aria-label="Selected day" disabled={busy} value={day} onChange={event => pick(event.target.value)} />
          <button className="icon-btn" aria-label="Next week" disabled={busy} onClick={() => pick(dayAfter(day,7))}><ChevronRight size={16} /></button>
          <button className="btn" disabled={busy} onClick={() => pick(today)}>Today</button>
        </div>
        <div className="visit-controls">
          <select className="select" aria-label="Filter by crew" disabled={busy} value={crew} onChange={event => pick(day, event.target.value)}>
            <option value="">All crews</option>
            {crews.map(name => <option key={name}>{name}</option>)}
          </select>
          {work.canSchedule && assigned && <button className="btn" disabled={busy} onClick={() => {
            schedule.refresh();
            setRoute("day");
          }}><Route size={15} />Crew route</button>}
          {work.canSchedule && thisWeek && <button className="btn" disabled={busy} onClick={() => {
            schedule.refresh(); setRoute("week");
          }}>Weekly route</button>}
        </div>
      </div>
      <div className="visit-days">
        {Array.from({ length: 7 }, (_, n) => {
          const date = dayAfter(monday, n);
          const active = shown.filter(({visit}) => visit.visit_date === date);
          return <button type="button" className="visit-day" key={date} aria-pressed={day === date}
              aria-label={`${formatShortDate(date, true)}, ${countOf(active.length, "visit")}`} onClick={() => pick(date)}>
            <small>{weekday.format(new Date(date))}</small><b>{Number(date.slice(-2))}</b>
            <span className="visit-dots">{active.slice(0,5).map(job => <i key={job.visit.visit_id} className={jobStatus(job) === "On hold" ? "blocked" : ""} />)}</span>
            <span className="visit-times">{active.slice(0,4).map(job => {
              const status = jobStatus(job);
              return <span key={job.visit.visit_id}><b>{visitTime(job.visit) || "Time open"}</b> {job.customer}
                {status !== "Scheduled" && status !== "Ready" && <small> · {status}</small>}</span>;
            })}
              {active.length > 4 && <span>+ {active.length - 4} more</span>}
            </span>
          </button>;
        })}
      </div>
      <WeekQueue {...{jobs,monday,sunday,crew,openJob}} disabled={busy}
        move={work.canSchedule ? job => {
          const {visit} = job;
          pick(visit.visit_date);
          choose([selectedVisit(job)]);
          setTarget(visit.visit_date < today ? today : dayAfter(visit.visit_date,1));
          requestAnimationFrame(() => dateInput.current?.focus());
        } : undefined}
        edit={work.canSchedule ? (job,close) => <EditVisit work={work} job={job} assigning={!job.visit.crew_id} onClose={close} /> : undefined}
      />
      <div className="work-row">
        <h3>{formatShortDate(day, true)} · {countOf(onDay.length, "visit")}</h3>
        {work.canSchedule && scheduled.length > 0 && <button className="btn-link" disabled={busy} onClick={() =>
          choose(selected.length === scheduled.length ? [] : scheduled.map(selectedVisit))}>
          {selected.length === scheduled.length ? "Clear selection" : "Select scheduled visits"}
        </button>}
      </div>
      {notice && <p role="status">{notice}</p>}
      {work.canSchedule && (route || (crew && assigned)) &&
        <CrewRoute key={JSON.stringify([work.tenant, day, crew, route])} open={!!route} schedule={schedule}
          day={route === "week" ? monday : day} through={route === "week" ? sunday : undefined} crew={crew} onClose={() => setRoute(undefined)} />}
      {onDay.map(job => {
        const {visit} = job;
        const location = crew && schedule.locations.get(visit.visit_id);
        return <div className="visit-shift" key={visit.visit_id}>
          {work.canSchedule && visit.status === "scheduled" && <input type="checkbox" disabled={busy} aria-label={`Move ${job.customer}`}
            checked={marked(visit.visit_id)} onChange={e => choose(e.target.checked ? [...selected, selectedVisit(job)] : selected.filter(v => v.visit_id !== visit.visit_id))} />}
          <button className="work-row work-entry" disabled={busy} onClick={() => openJob(job)}>
            <span><strong>{job.name}</strong><small>{job.customer}{!crew && " · " + (visit.crew_id || "Unassigned")}{marked(visit.visit_id) && " · Job " + visit.visit_id}</small>
              {location && <small>{location}</small>}
              {visit.appointment?.agreement && <small>{agreementLabel(visit)}</small>}</span>
            <span><strong>{visitTime(visit) || "Time open"}</strong><small>{jobStatus(job)}</small></span>
            <ChevronRight size={14} />
          </button>
        </div>;
      })}
      {selected.length > 0 && <div className="work-note work-row">
        <label className="visit-controls">Move to <input ref={dateInput} className="input" type="date" value={target} disabled={busy} onChange={e => { setTarget(e.target.value); setError(""); }} /></label>
        <button className="btn btn-primary" disabled={busy || !target || target === day || !!conflict} onClick={() => void move()}>
          {busy ? "Moving…" : `Move ${countOf(selected.length, "visit")}`}
        </button>
        {conflict ? <div className="work-form visit-conflict" role="status">
          <strong className="work-hold">{conflict.duplicate ? "Already scheduled" : "Crew already booked"}</strong>
          <button className="btn-link" onClick={() => openJob(conflict.other)}>
            {[conflict.other.customer, visitTime(conflict.other.visit), conflict.other.visit.crew_id].filter(Boolean).join(" · ")}
          </button>
          {conflict.alternatives.length > 0 && <div className="visit-controls">
            <span>Other dates at the same time</span>
            {conflict.alternatives.map(date => <button className="btn" key={date} onClick={() => { setTarget(date); setError(""); }}>
              {weekday.format(new Date(date))}, {formatShortDate(date)}</button>)}
          </div>}
        </div> : moving.some(({visit}) => visit.appointment?.agreement) && <p>Only selected stops move. Later visits keep their dates.</p>}
      </div>}
      {error && <p role="alert" className="work-hold">{error}</p>}
    </div>
  );
}
