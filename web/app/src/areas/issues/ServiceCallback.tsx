import { useQuery } from "@tanstack/react-query";
import { useState, type FormEvent } from "react";
import { bomcadApi, formatApiError } from "../../api/client";
import type { IssueRecord } from "../../api/issuesClient";
import { DrawerModal } from "../../components/DrawerModal";
import { useOpenRecord } from "../../components/RecordLink";
import { todayIsoDate } from "../../lib/format";
import { useAppState } from "../../state/AppStateContext";
import { selectedVisit, unworked } from "./agreements";
import { followsPreset } from "./issueLabels";
import { SiteHistory } from "./RecurringVisits";
import { ScheduleVisit } from "./ScheduleVisit";
import { lastReturn } from "./support";
import { localInput } from "./SupportTicket";
import { projectMembers, sampleWork, trialWork, useWork, visitWhen, workBoard, type Job } from "./work";

type Work = ReturnType<typeof useWork>;

export function JobFollowUp({work, job}: {work: Work; job: Job}) {
  const [open,setOpen] = useState(false);
  return <>
    <button type="button" className="btn-link" onClick={() => setOpen(true)}>Customer callback</button>
    {open && <NewCallback work={work} job={job} close={() => setOpen(false)} />}
  </>;
}

function NewCallback({work, job, close}: {work: Work; job: Job; close: () => void}) {
  const { tenant, company } = work;
  const { pushToast, authUser } = useAppState();
  const openRecord = useOpenRecord();
  const projects = useQuery({queryKey:["issues",tenant,"projects",authUser?.email,"all"],
    queryFn:() => workBoard.listProjects(tenant,true), retry:false});
  const members = useQuery({queryKey:["tenant-members",tenant],queryFn:() => projectMembers(tenant),retry:false});
  const boards = projects.data?.filter(p => !p.archived && p.company === company && followsPreset(p.workflow, "support")) ?? [];
  const [busy,setBusy] = useState(false);
  const [error,setError] = useState("");
  const [promise,setPromise] = useState(false);
  const owner = sampleWork ? "You" : members.data?.members.find(m => m.email === authUser?.email)?.user_id;
  const next = new Date(Date.now() + 3600000);
  if (next.getHours() >= 18 || next.getHours() < 8) {
    if (next.getHours() >= 18) next.setDate(next.getDate() + 1);
    next.setHours(9,0,0,0);
  }
  const save = async (e:FormEvent<HTMLFormElement>) => {
    e.preventDefault();
    if (busy || !projects.data) return;
    const form = new FormData(e.currentTarget);
    const value = (name:string) => String(form.get(name) ?? "").trim();
    const by = new Date(value("by"));
    if (promise && (Number.isNaN(by.getTime()) || localInput(by) !== value("by"))) {
      setError("Choose a valid local time."); return;
    }
    setBusy(true); setError("");
    let key = value("project") || boards[0]?.key;
    try {
      if (!key) {
        let i = 1;
        key = "CARE";
        while (projects.data.some(p => p.key === key)) key = "CARE" + (++i);
        await workBoard.createProject(tenant, {company, key, name:"Customer callbacks", workflow_preset:"support", board_kind:"kanban"});
      }
      const {issue} = await workBoard.createIssue(tenant, {
        project_key:key, title:job.customer + " · " + value("problem"), priority:"high", issue_type:"task", assignee_id:owner,
        initial_links:[{kind:"domain_entity", entity_kind:"service_visit", entity_id:job.visit.visit_id, label:job.name}],
      });
      if (promise) {
        try {
          await workBoard.recordContact(tenant, issue.key, {expected_version:issue.version, action:"plan",
            next_at:by.toISOString(), next_step:value("plan")});
        } catch (err) {
          pushToast({tone:"warn", title:issue.key + " saved. Review the follow-up time.", detail:formatApiError(err).message});
        }
      }
      await work.refresh();
      close();
      openRecord("issue",issue.key);
    } catch (err) {
      setError(formatApiError(err).message);
      await work.refresh();
      setBusy(false);
    }
  };
  return <DrawerModal open title="Customer callback" subtitle={job.customer} onClose={() => !busy && close()} width="sm">
    <form className="work-form" onSubmit={save}>
      <div className="work-note">
        <small>Job {job.visit.visit_id} · {visitWhen(job.visit)}</small>
        <p>{job.name}</p>
        {job.location && <p>{job.location}</p>}
      </div>
      <label className="field">What needs attention?
        <input className="input" autoFocus required pattern=".*\S.*" maxLength={Math.max(1,237-job.customer.length)} name="problem" />
      </label>
      {boards.length > 1 ? <label className="field">Support project
        <select className="select" required name="project">{boards.map(p => <option key={p.key} value={p.key}>{p.name}</option>)}</select>
      </label> : projects.isSuccess && <small>{boards[0]?.name || "Creates a Customer callbacks project"}{owner && " · Assigned to me"}</small>}
      <label className="support-next"><input type="checkbox" checked={promise} onChange={e => setPromise(e.target.checked)} />
        I promised to follow up</label>
      {promise && <>
        <label className="field">What did you promise?
          <input className="input" name="plan" required pattern=".*\S.*" maxLength={400} /></label>
        <label className="field">Contact by
          <input className="input" type="datetime-local" name="by" defaultValue={localInput(next)} required /></label>
      </>}
      {projects.isError && <p role="alert">Couldn’t load support projects.</p>}
      {error && <p role="alert">{error}</p>}
      <small>Internal ticket. No message will be sent.</small>
      <div className="drawer-actions-row">
        <button className="btn btn-primary" disabled={busy || !projects.isSuccess}>{busy ? "Saving…" : "Create callback"}</button>
        <button type="button" className="btn" onClick={close} disabled={busy}>Cancel</button>
      </div>
    </form>
  </DrawerModal>;
}

export function ServiceCallback({job,issue,canEdit}: {job:Job;issue:IssueRecord;canEdit:boolean}) {
  const work = useWork();
  const openRecord = useOpenRecord();
  const [booking,setBooking] = useState(false);
  const [cancel,setCancel] = useState<Job>();
  const [busy,setBusy] = useState(false);
  const [error,setError] = useState("");
  const last = lastReturn(issue);
  const current = work.jobs.data?.find(j => j.visit.visit_id === last?.visit_id && last.original === job.visit.visit_id &&
    j.visit.appointment?.return_visit?.ticket_key === issue.key);
  const pending = last?.status === "scheduled";
  const canBook = canEdit && work.canSchedule && ["new","in_progress","waiting_on_customer"].includes(issue.status);
  const close = () => {setCancel(undefined);setError("");};
  const withdraw = async (e:FormEvent<HTMLFormElement>) => {
    e.preventDefault();
    if (!cancel || busy) return;
    const reason = String(new FormData(e.currentTarget).get("reason") ?? "").trim();
    const visit = selectedVisit(cancel);
    setBusy(true);setError("");
    try {
      if (sampleWork) (await trialWork(work.tenant)).cancelReturn(visit,reason);
      else await bomcadApi.booksOp(work.tenant,"books.service.visits.cancel_return",{visit,reason});
      close();
    } catch (err) {
      setError(formatApiError(err).message);
    } finally {
      await work.refresh();setBusy(false);
    }
  };
  const open = (j:Job) => openRecord("service_visit", j.visit.visit_id);
  return <div className="support-message work-note support-job">
    <div className="work-row">
      <strong>{job.name}</strong>
      <button className="btn-link" onClick={() => open(job)}>Original job {job.visit.visit_id}</button>
    </div>
    <small>{[visitWhen(job.visit),job.visit.crew_id,job.location].filter(Boolean).join(" · ")}</small>
    {current && <div className="work-form">
      <strong>{last?.status === "completed" ? "Return completed" : pending ? "Return scheduled" : "Return cancelled"} · No charge</strong>
      <span>{visitWhen(current.visit)} · {current.visit.crew_id || "Unassigned"}</span>

    </div>}
    <div className="drawer-actions-row">
      {current && <button type="button" className={pending ? "btn" : "btn-link"} onClick={() => open(current)}>Open return visit</button>}
      {canBook && !pending && <button className={current ? "btn-link" : "btn"} onClick={() => setBooking(true)}>
        {last?.status === "completed" ? "Schedule another return" : "Schedule return"}</button>}
      <SiteHistory work={work} job={job} openJob={open} />
      {current && canBook && pending && unworked(current.visit) &&
        <button className="btn-link" onClick={() => setCancel(current)}>Cancel return</button>}
    </div>
    {booking && <ScheduleVisit work={work} previous={job} date={todayIsoDate()} callback={issue}
      onClose={() => setBooking(false)} onSaved={() => setBooking(false)} />}
    {cancel && <DrawerModal open title="Cancel return" onClose={() => !busy && close()}
      subtitle={job.customer + " · " + visitWhen(cancel.visit)} width="sm">
      <form className="work-form" onSubmit={withdraw}>
        <label className="field">Why is the return no longer needed?
          <input className="input" required autoFocus name="reason" maxLength={400} pattern=".*\S.*" /></label>
        <small>The ticket and any promise to call remain open.</small>
        {error && <p role="alert">{error}</p>}
        <div className="drawer-actions-row">
          <button type="submit" className="btn btn-primary" disabled={busy}>Cancel this visit</button>
          <button type="button" className="btn" disabled={busy} onClick={close}>Keep visit</button>
        </div>
      </form>
    </DrawerModal>}
  </div>;
}
