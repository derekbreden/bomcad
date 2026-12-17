import { RecurringVisits, AgreementHistory, SiteHistory } from "./RecurringVisits";
import { agreementLabel } from "./agreements";
import { VisitCalendar, EditVisit } from "./VisitCalendar";
import { JobFollowUp } from "./ServiceCallback";
import { VisitProof } from "./VisitProof";
import { VisitBilling } from "./VisitBilling";
import { useState } from "react";
import { ArrowLeft, ArrowRight, CalendarDays, Check, ChevronRight, Plus, Search } from "lucide-react";
import { bomcadApi, formatApiError } from "../../api/client";
import { useOpenRecord } from "../../components/RecordLink";
import { formatMoney, todayIsoDate } from "../../lib/format";
import { usePageAddress } from "../../lib/usePageAddress";
import { consumeNavHint, useNavHintListener } from "../../lib/navHints";
import { jobSearchText, jobStatus, readyToInvoice, sampleWork, trialWork, workBoard, useWork, visitWhen, type Job } from "./work";
import { visitTerms } from "./visitDates";
import { ProjectField, ScheduleVisit } from "./ScheduleVisit";
import "./work.css";

const filters = ["Upcoming", "To invoice", "All jobs"] as const;

export function JobsView() {
  const work = useWork();
  return <CompanyJobs key={work.tenant} work={work}/>;
}

function CompanyJobs({ work }: { work: ReturnType<typeof useWork> }) {
  const { jobs, tenant, canSchedule } = work;
  const [agreement, setAgreement] = useState<string | null>(null);
  const [selected, setSelected] = useState("");
  const [filter, setFilter] = useState<typeof filters[number]>("Upcoming");
  const [schedule, setSchedule] = useState<{ previous?: Job; date?: string; repeating?: boolean } | null>(null);
  const [calendar, setCalendar] = useState<{ day: string; crew: string } | null>(null);
  const [search, setSearch] = useState("");
  useNavHintListener(() => {
    const season = consumeNavHint("bomcad.work.agreement");
    const hint = consumeNavHint("bomcad.work.focusVisitId");
    const day = consumeNavHint("bomcad.work.calendarDate");
    const crew = consumeNavHint("bomcad.work.calendarCrew") ?? "";
    if (season) { setCalendar(null); setSelected(""); setAgreement(season === "all" ? "" : season); }
    else if (hint) { setAgreement(null); setCalendar(null); setSelected(hint); setSearch(""); setFilter("All jobs"); }
    else if (day) { setAgreement(null); setCalendar({ day, crew }); setSelected(""); setSearch(""); setFilter("Upcoming"); }
  });
  const openJob = (job: Job) => {
    setSelected(job.visit.visit_id); setFilter("All jobs"); setSearch(""); setCalendar(null); setAgreement(null);
  };
  const openCalendar = (day: string) => { setCalendar({ day, crew: "" }); setAgreement(null); setSelected(""); };
  const recurring = agreement !== null;
  const all = jobs.data ?? [];
  const shown = all.filter((job) => {
    const { visit } = job;
    if (filter === "Upcoming" && visit.status !== "scheduled") return false;
    if (filter === "To invoice" && !readyToInvoice(job)) return false;
    return !search.trim() || jobSearchText(job).includes(search.trim().toLowerCase());
  });
  const active = selected ? all.find((job) => job.visit.visit_id === selected) : shown[0];
  const missing = selected && jobs.isSuccess && !active;
  const day = calendar && new URLSearchParams({ day: calendar.day });
  if (calendar?.crew) day?.set("crew", calendar.crew);
  usePageAddress(tenant, !jobs.isSuccess ? undefined
    : recurring ? "#work/jobs?tab=recurring" + (agreement ? "&agreement=" + encodeURIComponent(agreement) : "")
    : day ? "#work/jobs?" + day
    : selected && active ? "#work/jobs/" + encodeURIComponent(selected) : "#work/jobs");
  const changeFilter = (next: typeof filter) => { setSelected(""); setFilter(next); };
  const openAgreement = (job: Job, id: string) => {
    const visitAddress = "#work/jobs/" + encodeURIComponent(job.visit.visit_id);
    if (window.location.hash !== visitAddress) window.history.replaceState(window.history.state, "", visitAddress);
    window.location.hash = "#work/jobs?tab=recurring&agreement=" + encodeURIComponent(id);
  };
  return (
    <div className="work-view">
      <div className="view-header jobs-heading">
        <h1 className="view-title">{recurring ? "Recurring visits" : "Jobs"}</h1>
        {(all.length > 0 || calendar || recurring) && <div className="view-actions">
          <button className="btn" onClick={() => { setCalendar(null); setSelected(""); setAgreement(recurring ? null : ""); }}>
            {recurring ? "Jobs" : "Recurring visits"}</button>
          <button className="btn" onClick={() => calendar ? setCalendar(null) : openCalendar(active?.visit.visit_date ?? todayIsoDate())}><CalendarDays size={14} />{calendar ? "List" : "Calendar"}</button>
          {canSchedule && <button className="btn btn-primary" onClick={() => setSchedule({repeating: recurring})}><Plus size={14} />{recurring ? "New agreement" : "New job"}</button>}
        </div>}
      </div>
      {missing && <p role="status" className="work-note">This visit is no longer available in this company.</p>}
      {jobs.isError ? <p role="alert">Couldn’t load jobs. <button className="btn-link" onClick={() => void jobs.refetch()}>Try again</button></p>
        : jobs.isLoading ? <p className="cell-muted">Loading jobs…</p>
        : recurring && all.some(j => j.visit.appointment?.agreement) ? (
          <RecurringVisits work={work} selected={agreement} select={setAgreement} openJob={openJob} calendar={openCalendar}
            renew={(previous,date) => setSchedule({ previous, date, repeating:true })} />
        ) : recurring || (!all.length && !calendar) ? (
          <div className="work-empty">
            <CalendarDays size={28} />
            <h2>{recurring ? "Schedule your first agreement" : "Schedule your first visit"}</h2>
            <p>{recurring ? "Choose a customer and site, the price per visit and how often the crew returns." :
              "Set a day, agree on a price and choose who will do the work."}</p>
            {canSchedule && !recurring && <div className="work-row">
              <button className="btn btn-primary" onClick={() => setSchedule({})}><Plus size={14} />New job</button>
              <button className="btn" onClick={() => setSchedule({repeating:true})}>New agreement</button>
            </div>}
          </div>
        ) : calendar ? (
          <VisitCalendar work={work} {...calendar} onChange={setCalendar}
            openJob={openJob} />
        ) : (
          <div className={`work-split${selected && active ? " has-selection" : ""}`}>
            <div className="work-queue">
              <div className="segmented" role="group" aria-label="Jobs">
                {filters.map((label) => <button key={label} className={filter === label ? "active" : undefined}
                  aria-pressed={filter === label} onClick={() => changeFilter(label)}>{label}</button>)}
              </div>
              <label className="work-search"><Search size={15} /><input value={search} type="search" placeholder="Search jobs" aria-label="Search jobs"
                onChange={(e) => { setSearch(e.target.value); setSelected(""); }} /></label>
              {!shown.length && <div className="work-note">{search ? "No matching jobs." : filter === "Upcoming" ? "No upcoming visits." :
                <>All caught up. {all.some(job => job.visit.status === "scheduled") &&
                  <button type="button" className="btn-link" onClick={() => changeFilter("Upcoming")}>View upcoming visits</button>}</>}</div>}
              {shown.map((job) => {
                const { visit } = job;
                const state = jobStatus(job);
                return (
                  <button key={visit.visit_id} className="work-row work-entry" aria-current={job === active ? "true" : undefined}
                    onClick={() => setSelected(visit.visit_id)}>
                    <span>
                      <small>{visitWhen(visit)} <span className={state === "On hold" ? "work-hold" : ""}>· {state}</span></small>
                      <strong>{job.name}</strong>
                      <small>{job.customer}</small>
                    </span>
                    <ChevronRight size={15} />
                  </button>
                );
              })}
            </div>
            {active && <div className="work-selection">
              <button className="btn-link work-back" onClick={() => setSelected("")}><ArrowLeft size={14} />Jobs</button>
              <JobDetail key={active.visit.visit_id} work={work} job={active} openJob={openJob}
                openAgreement={id => openAgreement(active, id)} onSchedule={() => setSchedule({previous:active})}
                onComplete={() => { setSelected(active.visit.visit_id); setFilter(!active.visit.appointment?.sales_line && Number(active.total) > 0 ? "To invoice" : "All jobs"); }} />
            </div>}
          </div>
        )}
      {schedule && <ScheduleVisit work={work} date={schedule.date ?? calendar?.day} crew={calendar?.crew} previous={schedule.previous}
        initialCadence={schedule.repeating ? schedule.previous?.visit.appointment?.agreement?.cadence ?? "weekly" : undefined}
        onClose={() => setSchedule(null)}
        onSaved={(id, visit) => {
          setCalendar(null); setSchedule(null); setSearch(""); setFilter("Upcoming");
          setAgreement(visit.appointment?.agreement?.id ?? null);
          setSelected(visit.appointment?.agreement ? "" : id);
        }} />}
    </div>
  );
}

function JobDetail({ job, work, onComplete, onSchedule, openAgreement, openJob }: {
  openAgreement: (id:string) => void; openJob: (job:Job) => void; onSchedule: () => void; job: Job; work: ReturnType<typeof useWork>; onComplete: () => void }) {
  const { tenant, projects, openProject, canEditIssues, canFinish, reviewInvoice, refresh } = work;
  const { visit, issues } = job;
  const openRecord = useOpenRecord();
  const [projectKey, setProjectKey] = useState(visit.appointment?.project_key ?? "");
  const [editing, setEditing] = useState(false);
  const [logging, setLogging] = useState(false);
  const [error, setError] = useState("");
  const [saving, setSaving] = useState(false);
  const project = projects.data?.find((p) => p.key === (visit.appointment?.project_key || issues[0]?.key.split("-")[0]));
  const state = jobStatus(job);
  const blocker = issues.find((i) => i.open);
  const complete = visit.status === "completed";
  const sale = visit.appointment?.sales_line;
  const callback = visit.appointment?.return_visit;
  const scheduled = visit.status === "scheduled";
  const submit = async (operation: () => Promise<void>) => {
    setError(""); setSaving(true);
    try { await operation(); }
    catch (err) { setError(formatApiError(err).message); await refresh(); }
    finally { setSaving(false); }
  };
  const finish = () => submit(async () => {
    if (sampleWork) (await trialWork(tenant)).complete(visit.visit_id);
    else await bomcadApi.booksOp(tenant, "books.service.visits.complete", { visit_id: visit.visit_id });
    await refresh();
    onComplete();
  });
  const log = (form: FormData) => submit(async () => {
    const result = await workBoard.createIssue(tenant, {
      title: String(form.get("title")).trim(), description: String(form.get("description")).trim(),
      project_key: projectKey, issue_type: "task", priority: "high",
      initial_links: [{ kind: "domain_entity", entity_kind: "service_visit", entity_id: visit.visit_id, label: job.name }],
    });
    await refresh();
    setLogging(false);
    openRecord("issue", result.issue.key);
  });
  return (
    <article className="work-detail">
      <div className="work-row">
        <div><small>Job {visit.visit_id}</small><h2>{job.name}</h2><p>{job.customer}</p></div>
        <strong className={blocker && scheduled ? "work-hold" : "work-state"}>{state}</strong>
      </div>
      <dl className="work-facts">
        <div><dt>Visit</dt><dd>{visitWhen(visit)}</dd></div>
        <div><dt>Assigned to</dt><dd>{visit.crew_id ?? "Unassigned"}</dd></div>
        <div><dt>Agreed price</dt><dd className="num">{Number(job.subtotal) === 0 ? "No charge" : formatMoney(job.subtotal, job.currency)}</dd></div>
        {sale && job.lines[0] ? <div><dt>On order {sale.order_id}</dt>
          <dd>{Number(job.lines[0].quantity)} {sale.unit} × {formatMoney(job.lines[0].unit_price, job.currency)}</dd></div>
          : Number(job.total) > 0 && <div><dt>Payment</dt><dd>{visitTerms(job.terms_days)}</dd></div>}
      </dl>
      <div className="work-row">
        {scheduled && work.canSchedule && visit.appointment && <button type="button" className="btn-link"
          onClick={() => setEditing(true)}>Edit visit</button>}
        {visit.appointment?.agreement && <button className="btn-link" onClick={() => openAgreement(visit.appointment!.agreement!.id)}>
          {agreementLabel(visit)} <ChevronRight size={14} /></button>}
        <SiteHistory work={work} job={job} openJob={openJob} />
        {complete && !callback && work.canEditIssues && <JobFollowUp work={work} job={job} />}
      </div>
      {callback && <div className="work-row work-line">
        <div><strong>{complete ? "Return completed" : scheduled ? "Return visit" : "Return cancelled"}</strong>
          <p>Original job {callback.original} · No charge</p></div>
        <button className={complete ? "btn btn-primary" : "btn-link"} onClick={() => openRecord("issue",callback.ticket_key)}>
          {complete ? "Follow up" : "Open ticket"} · {callback.ticket_key}</button>
      </div>}
      <AgreementHistory job={job} />
      {editing && <EditVisit work={work} job={job} onClose={() => setEditing(false)} />}
      {(job.location || visit.appointment?.crew_instructions || visit.notes) && <div className="work-note work-form">
        {job.location && <strong>{job.location}</strong>}
        {visit.appointment?.crew_instructions && <div><small>Crew instructions</small><p>{visit.appointment.crew_instructions}</p></div>}
        {visit.notes && <div><small>Private visit notes</small><p>{visit.notes}</p></div>}
      </div>}
      {(work.crewNotes || complete || !!visit.photos?.length) && <div className="work-row">
        {work.crewNotes && (scheduled || complete) && <button type="button" className="btn-link"
          onClick={() => work.crewNotes?.(visit)}>Crew notes &amp; time</button>}
        <VisitProof job={job} />
      </div>}
      {issues.map((issue) => <div key={issue.key} className="work-line work-row">
        <div>
          <small>{issue.key} · {issue.open ? "Open" : "Resolved"}</small><h3>{issue.title}</h3>
          <p>{!issue.open && issue.note ? issue.note : issue.description}</p>
        </div>
        <button className={issue === blocker && scheduled ? "btn btn-primary" : "btn-link"} onClick={() => openRecord("issue", issue.key)}>
          Open ticket <ArrowRight size={14} />
        </button>
      </div>)}
      {scheduled && !logging && <div className="work-row">
        {state === "Ready" && canFinish && !editing && <button className="btn btn-primary" disabled={saving} onClick={() => void finish()}>
          <Check size={15} />{saving ? "Completing…" : "Complete visit"}
        </button>}
        {canEditIssues && <button className="btn-link" disabled={saving} onClick={() => setLogging(true)}><Plus size={14} />Log blocker</button>}
      </div>}
      {logging && <form className="work-form" onSubmit={(e) => { if (e.target !== e.currentTarget) return; e.preventDefault(); void log(new FormData(e.currentTarget)); }}>
        <label className="field">What’s blocking this visit?<input className="input" autoFocus name="title" required pattern=".*\S.*" maxLength={240} /></label>
        <label className="field">Details<textarea className="textarea" rows={2} name="description" /></label>
        <ProjectField work={work} value={projectKey} onChange={setProjectKey} required />
        <div className="drawer-actions-row">
          <button type="submit" disabled={saving || !projectKey} className="btn btn-primary">Create ticket</button>
          <button type="button" className="btn btn-ghost" onClick={() => setLogging(false)}>Cancel</button>
        </div>
      </form>}
      {error && <p role="alert">{error}</p>}
      {complete && (visit.billed_invoice_id || readyToInvoice(job)) && <div className="work-line work-row">
        <div><h3>{visit.billed_invoice_id ? `Invoice ${visit.billed_invoice_id}` : "Draft invoice ready for review"}</h3>
          <p>{formatMoney(job.total, job.currency)} · Books</p>
        </div>
        <button className="btn btn-primary" onClick={() => reviewInvoice(visit)}>
          {visit.billed_invoice_id ? "Open invoice" : "Review draft"} <ArrowRight size={14} />
        </button>
      </div>}
      {sale && <VisitBilling line={sale} job={job}/>}
      {work.canSchedule && !scheduled && !sale && !callback && <button className="btn-link" style={{justifySelf: "start"}} onClick={onSchedule}><Plus size={14} />Schedule another visit</button>}
      {project && <button className="work-related" onClick={() => openProject(project.key)}>
        <span><small>Project</small>{project.name}</span><ChevronRight size={16} />
      </button>}
    </article>
  );
}
