import { useState } from "react";
import { useAppState } from "../../state/AppStateContext";
import { useQuery } from "@tanstack/react-query";
import { ArrowRight, FolderOpen, Plus } from "lucide-react";
import { useOpenRecord } from "../../components/RecordLink";
import { countOf } from "../../lib/format";
import { consumeNavHint, useNavHintListener } from "../../lib/navHints";
import { CreateProjectModal, ProjectSettingsModal } from "./IssueModals";
import { jobStatus, projectMembers, workBoard, useWork, visitWhen } from "./work";
import { usePageAddress } from "../../lib/usePageAddress";
import "./work.css";

export function ProjectsView() {
  const { activeTenant } = useAppState();
  return <ProjectList key={activeTenant} />;
}

function ProjectList() {
  const { tenant, company, jobs, projects, refresh, canEditIssues, openBoard } = useWork();
  const [key, setKey] = useState("");
  const [form, setForm] = useState<"create" | "edit" | null>(null);
  const openRecord = useOpenRecord();
  useNavHintListener(() => {
    const focus = consumeNavHint("bomcad.work.focusProjectKey");
    if (focus) setKey(focus);
  });
  const all = projects.data ?? [];
  const project = all.find((p) => p.key === key) ?? all[0];
  usePageAddress(tenant, project && "#work/projects/" + encodeURIComponent(project.key));
  const related = jobs.data?.filter((job) => job.visit.appointment?.project_key === project?.key || job.issues.some((issue) => issue.key.startsWith(`${project?.key}-`))) ?? [];
  const members = useQuery({
    queryKey: ["tenant-members", tenant],
    queryFn: () => projectMembers(tenant),
    enabled: Boolean(form),
    retry: false,
  });
  const board = useQuery({
    queryKey: ["issues", tenant, "board", project?.key, ""],
    queryFn: () => workBoard.getBoard(tenant, project!.key),
    enabled: Boolean(project), retry: false,
  });
  const issues = board.data?.columns.flatMap((col) => col.issues) ?? [];
  const open = issues.filter((issue) => issue.status_category !== "done");
  const create = canEditIssues && <button type="button" className="btn btn-primary" onClick={() => setForm("create")}><Plus size={14} />New project</button>;
  return (
    <div className="work-view">
      <div className="view-header">
        <h1 className="view-title">Projects</h1>
        {project && create}
      </div>
      {projects.isError ? <p role="alert">Couldn’t load projects. <button className="btn-link" onClick={() => void projects.refetch()}>Try again</button></p>
        : projects.isLoading ? <p className="cell-muted">Loading projects…</p>
        : !project ? (
          <div className="work-empty">
            <FolderOpen size={28} />
            <h2>Keep related jobs and tickets together</h2>
            <p>A project gives the team a shared board for open questions, work in progress and decisions.</p>
            {create}
          </div>
        ) : (
          <div className="work-projects">
            <div className="work-row">
              {all.length > 1 && (
                <select className="select inline-select" value={project.key} aria-label="Project" onChange={(e) => setKey(e.target.value)}>
                  {all.map((p) => <option key={p.key} value={p.key}>{p.name}</option>)}
                </select>
              )}
              {canEditIssues && <button className="btn-link" onClick={() => setForm("edit")}>Project settings</button>}
            </div>
            <div>
              <h2>{project.name}</h2>
              {project.description && <p className="cell-muted">{project.description}</p>}
            </div>
            <section>
              <div className="work-row"><h3>{countOf(open.length, "open ticket")}</h3>
                <button className="btn btn-primary" onClick={() => openBoard(project.key)}>Open board <ArrowRight size={14} /></button>
              </div>
              {board.isError && <p role="alert">Couldn’t load this board.</p>}
              {open.map((issue) => (
                <button key={issue.key} className="work-related" onClick={() => openRecord("issue", issue.key)}>
                  <span><small>{issue.key} · {project.workflow.statuses.find((st) => st.key === issue.status)?.name}</small>{issue.title}</span>
                  <ArrowRight size={16} />
                </button>
              ))}
            </section>
            {related.length > 0 && (
              <section>
                <h3>{countOf(related.length, "job")}</h3>
                {related.map((job) => (
                  <button key={job.visit.visit_id} className="work-related" onClick={() => openRecord("service_visit", job.visit.visit_id)}>
                    <span><small>{visitWhen(job.visit)} · {jobStatus(job)}</small>{job.name} · {job.customer}</span>
                    <ArrowRight size={16} />
                  </button>
                ))}
              </section>
            )}
          </div>
        )}
      <CreateProjectModal open={form === "create"} tenant={tenant} company={company} members={members.data?.members ?? []}
        onClose={() => setForm(null)} onCreated={(p) => { setKey(p.key); void refresh(); }} />
      {project && <ProjectSettingsModal open={form === "edit"} tenant={tenant} project={project} canWrite={canEditIssues}
        members={members.data?.members ?? []} onClose={() => setForm(null)} onUpdated={() => { setForm(null); void refresh(); }} />}
    </div>
  );
}
