import { useState, type ReactNode } from "react";
import { ChevronRight } from "lucide-react";
import { DrawerModal } from "../../components/DrawerModal";
import { countOf, formatShortDate, todayIsoDate } from "../../lib/format";
import { agreementLabel, visitOrder } from "./agreements";
import { visitTime } from "./visitDates";
import { jobStatus, type Job } from "./work";

const date = (d: string) => new Date(d + "T00:00:00Z").toLocaleDateString("en-US", {
  weekday: "long", month: "short", day: "numeric", year: "numeric", timeZone: "UTC",
});
const labels = { week: "Week list", unassigned: "Needs a crew", late: "Past due" };
type Queue = keyof typeof labels;

export function WeekQueue({ jobs, monday, sunday, crew, openJob, move, edit, disabled }: {
  jobs: Job[]; monday: string; sunday: string; crew: string; disabled: boolean;
  openJob: (job: Job) => void;
  move?: (job: Job) => void;
  edit?: (job: Job, close: () => void) => ReactNode;
}) {
  const [mode,setMode] = useState<Queue>();
  const [assign,setAssign] = useState<Job>();
  const today = todayIsoDate();
  const scheduled = jobs.filter(({visit:v}) => v.status === "scheduled" && !v.billed_invoice_id && (!crew || crew === v.crew_id))
    .sort(visitOrder);
  const week = scheduled.filter(({visit:v}) => monday <= v.visit_date && v.visit_date <= sunday);
  const unassigned = week.filter(job => !job.visit.crew_id);
  const late = scheduled.filter(job => job.visit.visit_date < today);
  const rows = mode === "late" ? late : mode === "unassigned" ? unassigned : week;
  const range = formatShortDate(monday, monday.slice(0,4) !== sunday.slice(0,4)) + " – " + formatShortDate(sunday,true);
  const open = (next:Queue) => {setMode(next); setAssign(undefined);};
  return <>
    <div className="week-queue-links">
      {week.length > 0 && <button className="btn-link" disabled={disabled} onClick={() => open("week")}>
        Week list · {countOf(week.length,"visit")}</button>}
      {unassigned.length > 0 && <button className="btn-link" disabled={disabled} onClick={() => open("unassigned")}>
        {unassigned.length} unassigned</button>}
      {late.length > 0 && <button className="btn-link" disabled={disabled} onClick={() => open("late")}>
        {late.length} past due</button>}
    </div>
    {assign && edit ? edit(assign,() => setAssign(undefined)) : mode &&
      <DrawerModal open title={labels[mode]} onClose={() => setMode(undefined)}
        subtitle={[crew || "All crews", mode === "late" ? "Before " + formatShortDate(today,true) : range].join(" · ")}
        footer={<button className="btn" onClick={() => setMode(undefined)}>Back to calendar</button>}>
        <div className="week-queue">
          {!rows.length && <p role="status">{mode === "unassigned" ? "Every scheduled visit this week has a crew." :
            mode === "late" ? "No past-due visits." : "No visits left on this week’s schedule."}</p>}
          {rows.map((job,index) => {
            const {visit} = job;
            const hold = jobStatus(job) === "On hold";
            return <section key={visit.visit_id}>
              {rows[index-1]?.visit.visit_date !== visit.visit_date && <h3>{date(visit.visit_date)}</h3>}
              <button className="work-row work-entry" onClick={() => openJob(job)}>
                <span>
                  <small>{visitTime(visit) || "Time open"} · {visit.crew_id || "Unassigned"}</small>
                  <strong>{job.customer}</strong>
                  <span>{job.name}</span>
                  {job.location && <small>{job.location}</small>}
                  {visit.appointment?.agreement && <small>{agreementLabel(visit)}</small>}
                  {hold && <b className="work-hold">On hold · {job.issues.find(i => i.open)?.title}</b>}
                </span><ChevronRight size={16} />
              </button>
              <div className="week-queue-actions">
                {edit && visit.appointment && <button className="btn" onClick={() => setAssign(job)}>
                  {visit.crew_id ? "Edit visit" : "Assign crew"}</button>}
                {move && <button className="btn-link" onClick={() => {setMode(undefined); move(job);}}>Move to another day</button>}
              </div>
            </section>;
          })}
        </div>
      </DrawerModal>}
  </>;
}
