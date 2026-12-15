import { useId, useState } from "react";
import { ChevronLeft, ChevronRight } from "lucide-react";
import { DrawerModal } from "../../components/DrawerModal";
import { bomcadApi, formatApiError } from "../../api/client";
import { countOf, formatShortDate, todayIsoDate } from "../../lib/format";
import { dayAfter } from "./visitDates";
import { jobStatus, sampleWork, visitTime, type Job, type VisitAssignment, type useWork } from "./work";

const weekday = new Intl.DateTimeFormat("en", { weekday: "short", timeZone: "UTC" });
const weekOf = (date: string) => dayAfter(date, -((new Date(date + "T00:00:00Z").getUTCDay() + 6) % 7));

type Work = ReturnType<typeof useWork>;

async function changeVisits(work: Work, ids: string[], from: string, to: string, assignment?: VisitAssignment) {
  if (sampleWork) (await sampleWork).move(ids, from, to, assignment);
  else await bomcadApi.booksOp(work.tenant, "books.service.visits.move", { visit_ids: ids, from, to, assignment });
  await work.refresh();
}

export function EditVisit({ work, job, onClose }: { work: Work; job: Job; onClose: () => void }) {
  const { visit } = job;
  const form = useId();
  const [error, setError] = useState("");
  const [busy, setBusy] = useState(false);
  const save = async (data: FormData) => {
    if (busy) return;
    const time = String(data.get("time") ?? "");
    setBusy(true); setError("");
    try {
      await changeVisits(work, [visit.visit_id], visit.visit_date, String(data.get("date")), {
        start_time: time ? time + ":00" : undefined,
        crew_id: String(data.get("crew") ?? "").trim() || undefined,
      });
      onClose();
    } catch (err) {
      setError(formatApiError(err).message);
      setBusy(false);
    }
  };
  return <DrawerModal open onClose={() => !busy && onClose()} title="Change this visit"
    subtitle={`${job.name} · ${job.customer}`} width="sm" testId="edit-visit"
    footer={<>
      <button className="btn btn-ghost" disabled={busy} onClick={onClose}>Cancel</button>
      <button className="btn btn-primary" disabled={busy} type="submit" form={form}>{busy ? "Saving…" : "Save visit"}</button>
    </>}>
    <form className="work-form" id={form} onSubmit={e => { e.preventDefault(); void save(new FormData(e.currentTarget)); }}>
      <label className="field">Visit date<input className="input" type="date" name="date" defaultValue={visit.visit_date} required /></label>
      <label className="field">Start time (optional)<input className="input" type="time" name="time" defaultValue={visit.appointment?.start_time?.slice(0,5)} /></label>
      <label className="field">Assigned to<input className="input" name="crew" defaultValue={visit.crew_id} list={form+"-crews"} placeholder="Unassigned" /></label>
      <datalist id={form+"-crews"}>{work.crews.map(crew => <option value={crew} key={crew} />)}</datalist>
      {error && <p role="alert">{error}</p>}
    </form>
  </DrawerModal>;
}

export function VisitCalendar({ work, openJob, day, crew, onChange }: {
  work: Work; openJob: (job: Job) => void;
  day: string; crew: string; onChange: (value: { day: string; crew: string }) => void;
}) {
  const [selected, setSelected] = useState<string[]>([]);
  const [target, setTarget] = useState(dayAfter(day, 1));
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const [notice, setNotice] = useState("");
  const today = todayIsoDate();
  const monday = weekOf(day);
  const jobs = work.jobs.data ?? [];
  const { crews } = work;
  const shown = jobs.filter(({ visit }) => !crew || visit.crew_id === crew);
  const onDay = shown.filter(({ visit }) => visit.visit_date === day);
  const scheduled = onDay.filter(({visit}) => visit.status === "scheduled");
  const pick = (date: string, nextCrew = crew) => {
    if (!date || busy) return;
    setSelected([]); onChange({ day: date, crew: nextCrew }); setTarget(dayAfter(date, 1)); setError(""); setNotice("");
  };
  const move = async () => {
    if (!selected.length || !target || day === target || busy) return;
    setError(""); setNotice(""); setBusy(true);
    try {
      await changeVisits(work, selected, day, target);
      pick(target);
      setNotice(`Moved ${countOf(selected.length, "visit")} to ${formatShortDate(target, true)}`);
    } catch (err) {
      setError(formatApiError(err).message);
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
        <select className="select" aria-label="Filter by crew" disabled={busy} value={crew} onChange={event => pick(day, event.target.value)}>
          <option value="">All crews</option>
          {crews.map(name => <option key={name}>{name}</option>)}
        </select>
      </div>
      <div className="visit-days">
        {Array.from({ length: 7 }, (_, n) => {
          const date = dayAfter(monday, n);
          const active = shown.filter(({visit}) => visit.visit_date === date);
          return <button type="button" className="visit-day" key={date} aria-pressed={day === date}
              aria-label={`${formatShortDate(date, true)}, ${countOf(active.length, "visit")}`} onClick={() => pick(date)}>
            <small>{weekday.format(new Date(date))}</small><b>{Number(date.slice(-2))}</b>
            <span className="visit-dots">{active.slice(0,5).map(job => <i key={job.visit.visit_id} className={jobStatus(job) === "On hold" ? "blocked" : ""} />)}</span>
            <span className="visit-times">{active.slice(0,4).map(({visit,customer}) =>
              <span key={visit.visit_id}><b>{visitTime(visit)}</b> {customer}</span>)}
              {active.length > 4 && <span>+ {active.length - 4} more</span>}
            </span>
          </button>;
        })}
      </div>
      <div className="work-row">
        <h3>{formatShortDate(day, true)} · {countOf(onDay.length, "visit")}</h3>
        {work.canSchedule && scheduled.length > 0 && <button className="btn-link" disabled={busy} onClick={() =>
          setSelected(selected.length === scheduled.length ? [] : scheduled.map(({visit}) => visit.visit_id))}>
          {selected.length === scheduled.length ? "Clear selection" : "Select scheduled visits"}
        </button>}
      </div>
      {notice && <p role="status">{notice}</p>}
      {onDay.map(job => {
        const {visit} = job;
        return <div className="visit-shift" key={visit.visit_id}>
          {work.canSchedule && visit.status === "scheduled" && <input type="checkbox" disabled={busy} aria-label={`Move ${job.customer}`}
            checked={selected.includes(visit.visit_id)} onChange={e => setSelected(e.target.checked ? [...selected, visit.visit_id] : selected.filter(id => id !== visit.visit_id))} />}
          <button className="work-row work-entry" disabled={busy} onClick={() => openJob(job)}>
            <span><strong>{job.name}</strong><small>{job.customer} · {visit.crew_id || "Unassigned"}</small></span>
            <span><strong>{visitTime(visit) || "Time open"}</strong><small>{jobStatus(job)}</small></span>
            <ChevronRight size={14} />
          </button>
        </div>;
      })}
      {selected.length > 0 && <div className="work-note work-row">
        <label className="visit-controls">Move to <input className="input" type="date" value={target} disabled={busy} onChange={e => setTarget(e.target.value)} /></label>
        <button className="btn btn-primary" disabled={busy || !target || target === day} onClick={() => void move()}>
          {busy ? "Moving…" : `Move ${countOf(selected.length, "visit")}`}
        </button>
        {error && <p role="alert">{error}</p>}
      </div>}
    </div>
  );
}
