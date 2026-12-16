import { useId, useState } from "react";
import { ArrowLeft, ChevronRight, Search } from "lucide-react";
import { DrawerModal } from "../../components/DrawerModal";
import { bomcadApi, formatApiError } from "../../api/client";
import { countOf, formatMoney, formatShortDate, todayIsoDate } from "../../lib/format";
import { agreementLabel, agreements, atSite, cadenceName, selectable, weekOf, type Revision } from "./agreements";
import { dayAfter, occurrence, visitTime } from "./visitDates";
import { jobStatus, sampleWork, trialWork, visitWhen, type Job, type useWork } from "./work";
import { CustomerSchedule } from "./CustomerSchedule";
import "./season.css";

type Work = ReturnType<typeof useWork>;
type Open = (job: Job) => void;
type Season = ReturnType<typeof agreements>[number];
const actions = { assign: "Change crew or time", skip: "Skip visits", restore: "Restore visits" };
const verbs = { assign: "Reassigned", skip: "Skipped", restore: "Restored" };
const weekday = new Intl.DateTimeFormat("en", { weekday: "short", timeZone: "UTC" });
const when = (date: string) => weekday.format(new Date(date)) + ", " + formatShortDate(date, true);

export function RecurringVisits({ work, selected, select, openJob, calendar, renew }: {
  work: Work; selected: string; select: (id: string) => void; openJob: Open;
  calendar: (day: string) => void; renew: (job: Job, date: string) => void;
}) {
  const [search, setSearch] = useState("");
  const [all, setAll] = useState(false);
  const seasons = agreements(work.jobs.data ?? []);
  const matches = seasons.filter(({ stops: [first], booked }) => (all || booked.length) &&
    [first.customer, first.name, first.location, ...booked.map(job => job.visit.crew_id)]
      .join(" ").toLowerCase().includes(search.trim().toLowerCase()));
  const active = selected ? seasons.find(s => s.id === selected) : matches[0];
  const monday = dayAfter(weekOf(todayIsoDate()), 7);
  const sunday = dayAfter(monday, 6);
  const nextWeek = seasons.flatMap(s => s.booked).filter(j => j.visit.visit_date >= monday && j.visit.visit_date <= sunday);
  const firstDay = nextWeek.map(j => j.visit.visit_date).sort()[0] ?? monday;
  return <div className={`work-split${selected && active ? " has-selection" : ""}`}>
    <div className="work-queue">
      <button className="work-related season-week" onClick={() => calendar(firstDay)}>
        <span>Next week · {countOf(nextWeek.length, "visit")}
          <small>{formatShortDate(monday)} – {formatShortDate(sunday)}</small></span><ChevronRight size={16} />
      </button>
      <label className="work-search"><Search size={15} /><input type="search" aria-label="Find agreement" placeholder="Customer, site or crew"
        value={search} onChange={e => { select(""); setSearch(e.target.value); }} /></label>
      {matches.map(s => {
        const job = s.next ?? s.stops[0];
        return <button className="work-entry work-row" key={s.id} aria-current={active === s ? "true" : undefined} onClick={() => select(s.id)}>
          <span><small>{s.next ? "Next · " + visitWhen(job.visit) : "No visits due"}</small>
            <strong>{job.customer}</strong><small>{job.name}</small>
            {job.location && <small>{job.location}</small>}</span><ChevronRight size={15} />
        </button>;
      })}
      {!matches.length && <p className="work-note">{search ? "No matching agreements." : "No recurring visits due."}</p>}
      {seasons.some(s => !s.next) && <label className="season-pick"><input type="checkbox" checked={all}
        onChange={e => { setAll(e.target.checked); select(""); }} />Show agreements with no visits due</label>}
      {selected && !active && <p role="alert">That agreement is unavailable in this company.</p>}
    </div>
    {active && <div className="work-selection">
      <button className="btn-link work-back" onClick={() => select("")}><ArrowLeft size={14} />Recurring visits</button>
      <SeasonDetail key={active.id} season={active} {...{work,openJob,renew}} />
    </div>}
  </div>;
}

function SeasonDetail({work, season, openJob, renew}: {
  work: Work; season: Season; openJob: Open; renew: (job: Job, date: string) => void;
}) {
  const [edit, setEdit] = useState(false);
  const [notice, setNotice] = useState("");
  const { stops, booked, completed, skipped } = season;
  const first = stops.find(j => j.visit.appointment?.agreement?.position === 1) ?? stops[0];
  const plan = first.visit.appointment!.agreement!;
  const last = stops.find(j => j.visit.appointment?.agreement?.position === plan.count) ?? stops[stops.length - 1];
  const end = last.visit.appointment!.agreement!.original_date;
  const upcoming = booked[0];
  return <article className="work-detail season-detail">
    <div><small>{cadenceName[plan.cadence]} · {formatShortDate(plan.original_date, true)} – {formatShortDate(end, true)}</small>
      <h2>{first.customer}</h2><p>{first.name}{first.location && " · " + first.location}</p></div>
    <dl className="work-facts">
      <div><dt>Per visit</dt><dd>{formatMoney(first.subtotal, first.currency)}</dd></div>
      <div><dt>Scheduled</dt><dd>{booked.length}</dd></div>
      <div><dt>Completed</dt><dd>{completed.length}</dd></div>
      <div><dt>Skipped</dt><dd>{skipped.length}</dd></div>
    </dl>
    <div className="work-row">
      {work.canSchedule && (booked.length > 0 || skipped.length > 0) &&
        <button className="btn" onClick={() => { setEdit(true); setNotice(""); }}>Change visits</button>}
      <SiteHistory job={first} work={work} openJob={openJob} />
      {work.canSchedule && <CustomerSchedule work={work} stops={stops} />}
      {work.canSchedule && <button className="btn-link" onClick={() => renew(last, occurrence(plan.original_date, plan.cadence, plan.count))}>Renew agreement</button>}
    </div>
    {notice && <p role="status" className="work-state">{notice}</p>}
    <div>
      {stops.map(job => {
        const {visit} = job;
        const state = jobStatus(job);
        const latest = visit.appointment!.agreement!.changes.at(-1);
        return <button key={visit.visit_id} className="work-entry season-stop" onClick={() => openJob(job)}>
          <span><strong>{when(visit.visit_date)}</strong>
            <small>{agreementLabel(visit)}</small></span>
          <span><strong>{[visitTime(visit),visit.crew_id ?? "Unassigned"].filter(Boolean).join(" · ")}</strong>
            {latest && <small>{verbs[latest.action]} · {latest.reason}</small>}</span>
          <b className={state === "On hold" ? "work-hold" : job === upcoming ? "work-state" : ""}>
            {state === "Ready" && visit.visit_date < todayIsoDate() ? "Past due" : job === upcoming && state === "Scheduled" ? "Next visit" : state}</b>
          <ChevronRight size={15} />
        </button>;
      })}
    </div>
    {edit && <ChangeVisits season={season} work={work} close={message => {setEdit(false); setNotice(message);}} />}
  </article>;
}

function ChangeVisits({ season, work, close }: { season: Season; work: Work; close: (message: string) => void }) {
  const [action, setAction] = useState<Revision["action"]>(season.booked.length ? "assign" : "restore");
  const [visits, setVisits] = useState<Revision["visits"]>([]);
  const [reason, setReason] = useState("");
  const [crew, setCrew] = useState("");
  const [time, setTime] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const choices = season.stops.filter(j => selectable(j, action));
  const selected = (j: Job) => visits.some(v => v.visit_id === j.visit.visit_id);
  const regular = choices.filter(j => {
    const plan = j.visit.appointment!.agreement!;
    return j.visit.visit_date >= todayIsoDate() && plan.original_date === j.visit.visit_date && !plan.changes.length && j.revision === 1;
  });
  const missingAssignment = action === "assign" && !crew.trim() && !time;
  const list = useId();
  const save = async () => {
    if (busy) return;
    setBusy(true); setError("");
    try {
      const input: Revision = { agreement_id: season.id, visits, action, reason: reason.trim(),
        ...(action === "assign" && {crew_id: crew.trim() || undefined, start_time: time ? time + ":00" : undefined}) };
      if (sampleWork) (await trialWork(work.tenant)).revise(input);
      else await bomcadApi.booksOp(work.tenant, "books.service.visits.revise", {...input});
      await work.refresh();
      close(verbs[action] + " " + countOf(visits.length, "visit") + ".");
    } catch (err) {
      setError(formatApiError(err).message);
      await work.refresh();
      setVisits([]);
      setBusy(false);
    }
  };
  const ref = (j: Job) => ({visit_id: j.visit.visit_id, revision: j.revision!});
  return <DrawerModal open title="Change recurring visits" subtitle={season.stops[0].customer} onClose={() => !busy && close("")}
    footer={<>
      <button className="btn btn-ghost" disabled={busy} onClick={() => close("")}>Cancel</button>
      <button className="btn btn-primary" disabled={busy || missingAssignment || !reason.trim() || !visits.length}
        onClick={() => void save()}>{busy ? "Saving…" : `${action === "assign" ? "Update" : action === "skip" ? "Skip" : "Restore"} ${countOf(visits.length,"visit")}`}</button>
    </>}>
    <div className="work-form season-change">
      <label className="field">Change<select className="select" disabled={busy} value={action}
        onChange={e => { setAction(e.target.value as typeof action); setVisits([]); setError(""); }}>
        {Object.entries(actions).map(([key,label]) => <option key={key} value={key}>{label}</option>)}
      </select></label>
      {action === "assign" && <div className="form-grid">
        <label className="field">New crew<input className="input" value={crew} disabled={busy} list={list}
          placeholder="Keep each crew" onChange={e => setCrew(e.target.value)} /></label>
        <datalist id={list}>{work.crews.map(c => <option key={c} value={c} />)}</datalist>
        <label className="field">New start time<input className="input" type="time" disabled={busy} value={time} onChange={e => setTime(e.target.value)} /></label>
      </div>}
      <label className="field">Reason · private<input className="input" value={reason} maxLength={300} disabled={busy}
        onChange={e => setReason(e.target.value)} /></label>
      {action === "skip" && <p>Skipped visits stay in the site history. The crew won’t go and no invoice is due.</p>}
      {error && <p role="alert">{error}</p>}
      <div>
        <div className="work-row"><strong>{countOf(choices.length,"visit")}</strong>
          {visits.length ? <button className="btn-link" disabled={busy} onClick={() => setVisits([])}>Clear selection</button>
            : action === "assign" && regular.length > 1 &&
              <button className="btn-link" disabled={busy} onClick={() => setVisits(regular.map(ref))}>Select unchanged future visits ({regular.length})</button>}
        </div>
        {choices.map(j => {
          const v = j.visit;
          return <label className="season-pick" key={v.visit_id}>
            <input type="checkbox" disabled={busy} checked={selected(j)} aria-label={when(v.visit_date) + " · Job " + v.visit_id}
              onChange={e => setVisits(e.target.checked ? [...visits,ref(j)] : visits.filter(i => i.visit_id !== v.visit_id))} />
            <span><strong>{when(v.visit_date)} · {visitTime(v) || "Time open"}</strong>
              <small>{v.crew_id ?? "Unassigned"} · {agreementLabel(v)}</small>
              {v.appointment?.agreement?.changes.at(-1) && <small>{v.appointment.agreement.changes.at(-1)?.reason}</small>}</span>
          </label>;
        })}
      </div>
    </div>
  </DrawerModal>;
}

export function SiteHistory({work, job, openJob}: {work: Work; job: Job; openJob: Open}) {
  const [open,setOpen] = useState(false);
  const site = atSite(job.visit, work.jobs.data ?? []);
  const past = site.filter(j => j.visit.status !== "scheduled").reverse();
  const next = site.filter(j => j.visit.status === "scheduled");
  if (site.length < 2) return null;
  return <>
    <button className="btn-link" onClick={() => setOpen(true)}>Site history</button>
    {open && <DrawerModal open title={job.customer} subtitle={job.location || "Site history"} onClose={() => setOpen(false)}>
      <div className="work-detail season-detail">
        {[{title:"Site history",rows:past},{title:"Scheduled",rows:next}].map(({title,rows}) =>
          rows.length > 0 && <section key={title}>
            <h3>{title}</h3>
            {rows.map(stop => <button className="work-row work-entry" key={stop.visit.visit_id}
              onClick={() => { setOpen(false); openJob(stop); }}>
              <span><small>{visitWhen(stop.visit)} · {jobStatus(stop)}{stop.visit.billed_invoice_id && " · " + stop.visit.billed_invoice_id}</small>
                <strong>{stop.name}</strong>
                <small>{[stop.visit.crew_id, stop.visit.appointment?.agreement?.changes.at(-1)?.reason,
                  stop.issues.find(i => i.open)?.title].filter(Boolean).join(" · ")}</small></span>
              <ChevronRight size={14} />
            </button>)}
          </section>)}
      </div>
    </DrawerModal>}
  </>;
}

export function AgreementHistory({job}: {job: Job}) {
  const changes = job.visit.appointment?.agreement?.changes;
  return changes?.length ? <details className="season-notes">
    <summary>Agreement changes ({changes.length})</summary>
    {[...changes].reverse().map(c => <p key={c.at}><strong>{verbs[c.action]} · {c.by}</strong> · {new Date(c.at).toLocaleString()}<br/>
      {c.reason} · {c.crew_id || "Unassigned"}{c.start_time && " · " + c.start_time.slice(0,5)}</p>)}
  </details> : null;
}
