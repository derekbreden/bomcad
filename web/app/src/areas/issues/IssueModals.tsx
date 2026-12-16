import { usePurchaseBudgets } from "./PurchaseBudgets";
import { PurchaseFields, purchaseDraft, purchaseFields } from "./PurchaseFields";
import { emptyReference, linkedTicket, TicketPicker, type TicketReference } from "./TicketPicker";
import { inBrowserSample } from "../../lib/browserSample";
import { useJobs, visitWhen, workBoard } from "./work";
import React, { useEffect, useMemo, useState } from "react";
import { Link2 } from "lucide-react";
import { formatApiError } from "../../api/client";
import { type BoardKind, type IssueDetail, type IssueLinkTarget, type IssuePriority, type IssueProject, type IssueSprint, type IssueType, type LinkedEntityKind, type SprintCompletionReport, type WorkflowPreset } from "../../api/issuesClient";
import { DrawerModal } from "../../components/DrawerModal";
import { useAppState, useCapabilities } from "../../state/AppStateContext";
import type { TenantMemberDto } from "../../types/domain";
import { followsPreset, BOARD_KIND_LABELS, ISSUE_TYPE_LABELS, ISSUE_TYPE_OPTIONS, LINKED_ENTITY_LABELS, LINKED_ENTITY_OPTIONS, PRIORITY_LABELS, PRIORITY_OPTIONS, STATUS_CATEGORY_LABELS, WORKFLOW_PRESET_SPECS, resolveIssueMemberName, statusCategoryColor } from "./issueLabels";

const BORDER = "1px solid var(--border-subtle, var(--line-default))";
const FORM_STACK: React.CSSProperties = { display: "flex", flexDirection: "column", gap: "12px" };
const DIVIDER_TOP: React.CSSProperties = { borderTop: BORDER, paddingTop: "10px" };
const SUBTLE_BOX: React.CSSProperties = { padding: "10px 12px", borderRadius: "var(--radius-md)", background: "var(--bg-subtle)", border: BORDER };

function buildMemberNameMap(members: TenantMemberDto[]): Map<string, string> {
  const map = new Map<string, string>();
  for (const m of members) {
    const label = (m.display_name || m.email || "Team member").trim();
    if (m.user_id) {
      map.set(m.user_id, label);
      map.set(m.user_id.toLowerCase(), label);
    }
    if (m.email) {
      map.set(m.email, label);
      map.set(m.email.toLowerCase(), label);
    }
  }
  return map;
}

function parseLabelList(raw: string): string[] {
  const seen = new Set<string>();
  const out: string[] = [];
  for (const part of raw.split(",")) {
    const slug = part.trim().toLowerCase().replace(/\s+/g, "-").replace(/[^a-z0-9_-]/g, "");
    if (slug && !seen.has(slug)) {
      seen.add(slug);
      out.push(slug);
    }
  }
  return out;
}

function Field({ label, htmlFor, hint, children }: { label: string; htmlFor?: string; hint?: string; children: React.ReactNode }) {
  return (
    <div className="field">
      <label htmlFor={htmlFor}>{label}</label>
      {children}
      {hint && <span style={{ fontSize: "11px", color: "var(--text-muted)" }}>{hint}</span>}
    </div>
  );
}

function MemberOptions({ members, currentValue, emptyLabel }: { members: TenantMemberDto[]; currentValue: string; emptyLabel: string }) {
  const names = useMemo(() => buildMemberNameMap(members), [members]);
  const hasCurrent = Boolean(currentValue) && members.some((m) => m.user_id === currentValue);
  return (
    <>
      <option value="">{emptyLabel}</option>
      {currentValue && !hasCurrent && <option value={currentValue}>{resolveIssueMemberName(currentValue, names, "Team member")}</option>}
      {members.map((m) => <option key={m.user_id} value={m.user_id}>{m.display_name || m.email}</option>)}
    </>
  );
}

function useModalSubmit(actionLabel: string) {
  const { reportApiError } = useAppState();
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const run = async (fn: () => Promise<void>) => {
    setBusy(true);
    setError(null);
    try {
      await fn();
    } catch (err) {
      setError(formatApiError(err).message);
      reportApiError(actionLabel, err);
    } finally {
      setBusy(false);
    }
  };
  return { busy, error, setError, run };
}

function FormModal({
  open, onClose, title, subtitle, width = "md", testId, formId, busy, error, submitLabel, busyLabel, submitDisabled, submitTestId, cancelLabel = "Cancel", showSubmit = true, onSubmit, children,
}: {
  open: boolean; onClose: () => void; title: string; subtitle?: string; width?: "sm" | "md" | "lg"; testId: string; formId: string; busy: boolean; error: string | null; submitLabel: string; busyLabel: string; submitDisabled: boolean; submitTestId: string; cancelLabel?: string; showSubmit?: boolean; onSubmit: (ev: React.FormEvent) => void; children: React.ReactNode;
}) {
  return (
    <DrawerModal
      open={open}
      onClose={() => !busy && onClose()}
      title={title}
      subtitle={subtitle}
      variant="modal"
      width={width}
      testId={testId}
      footer={
        <>
          <button type="button" className="btn btn-ghost" onClick={onClose} disabled={busy}>{cancelLabel}</button>
          {showSubmit && (
            <button type="submit" form={formId} className="btn btn-primary" disabled={submitDisabled} data-testid={submitTestId}>
              {busy ? busyLabel : submitLabel}
            </button>
          )}
        </>
      }
    >
      <form id={formId} onSubmit={onSubmit} style={FORM_STACK}>
        {error && <div className="banner banner-error">{error}</div>}
        {children}
      </form>
    </DrawerModal>
  );
}

export interface CreateProjectModalProps {
  open: boolean;
  firstWorkflow?: WorkflowPreset;
  tenant: string;
  company: string;
  members: TenantMemberDto[];
  onClose: () => void;
  onCreated: (project: IssueProject) => void;
}

function suggestKey(name: string) {
  const words = name.toUpperCase().match(/[A-Z][A-Z0-9]*/g) ?? [];
  return words.length > 1 ? words.map((w) => w[0]).join("").slice(0, 8) : words[0]?.slice(0, 5) ?? "";
}

const boardKindFor = (preset: WorkflowPreset): BoardKind => preset === "software" ? "scrum" : "kanban";

function blankProject(preset: WorkflowPreset = "service") {
  return { customKey: false, key: "", name: "", description: "", boardKind: boardKindFor(preset), preset, leadId: "", defaultAssigneeId: "" };
}

export function CreateProjectModal({ open, firstWorkflow, tenant, company, members, onClose, onCreated }: CreateProjectModalProps) {
  const { pushToast } = useAppState();
  const [form, setForm] = useState(() => blankProject(firstWorkflow));
  const { busy, error, setError, run } = useModalSubmit("Create project");

  useEffect(() => {
    if (!open) return;
    setForm(blankProject(firstWorkflow));
    setError(null);
  }, [open, firstWorkflow, setError]);

  const presetSpec = useMemo(() => WORKFLOW_PRESET_SPECS.find((p) => p.value === form.preset) ?? WORKFLOW_PRESET_SPECS[0], [form.preset]);
  const canSubmit = !busy && /^[A-Z][A-Z0-9]{1,9}$/.test(form.key) && form.name.trim().length > 0;

  const handleSubmit = (ev: React.FormEvent) => {
    ev.preventDefault();
    if (!canSubmit) return;
    void run(async () => {
      const created = await workBoard.createProject(tenant, {
        key: form.key,
        name: form.name.trim(),
        description: form.description.trim(),
        company,
        board_kind: form.boardKind,
        workflow_preset: form.preset,
        lead_id: form.leadId || null,
        default_assignee_id: form.defaultAssigneeId || null,
      });
      pushToast({ tone: "ok", title: `Created project ${created.key}`, detail: created.name });
      onCreated(created);
      onClose();
    });
  };

  return (
    <FormModal open={open} onClose={onClose} title="New project" testId="create-project-modal" formId="create-project-form" busy={busy} error={error} submitLabel="Create project" busyLabel="Creating..." submitDisabled={!canSubmit} submitTestId="submit-create-project-btn" onSubmit={handleSubmit}>
      <div className="form-grid">
        <Field label="Project name" htmlFor="project-name-input">
          <input id="project-name-input" data-testid="project-name-input" className="input" value={form.name} autoFocus
            onChange={(ev) => { const name = ev.target.value; setForm((f) => ({ ...f, name,
              key: f.customKey ? f.key : suggestKey(name) })); }}
            maxLength={120} required />
        </Field>
        <Field label="Project key" htmlFor="project-key-input" hint="2 to 10 letters or digits, starting with a letter">
          <input id="project-key-input" data-testid="project-key-input" className="input mono" value={form.key}
            onChange={(ev) => setForm((f) => ({ ...f, customKey: true, key: ev.target.value.toUpperCase().replace(/[^A-Z0-9]/g, "").slice(0, 10) }))} maxLength={10} required />
        </Field>
      </div>
      <Field label="Description" htmlFor="project-desc-input">
        <textarea id="project-desc-input" className="textarea" rows={2} value={form.description} onChange={(ev) => setForm((f) => ({ ...f, description: ev.target.value }))} placeholder="What work belongs here?" />
      </Field>
      <div className="form-grid">
        <Field label="Board type" htmlFor="project-board-kind-select">
          <select id="project-board-kind-select" data-testid="project-board-kind-select" className="select" value={form.boardKind} onChange={(ev) => setForm((f) => ({ ...f, boardKind: ev.target.value as BoardKind }))}>
            <option value="kanban">{BOARD_KIND_LABELS.kanban}</option>
            <option value="scrum">{BOARD_KIND_LABELS.scrum}</option>
          </select>
        </Field>
        <Field label="Workflow" htmlFor="project-preset-select">
          <select id="project-preset-select" data-testid="project-preset-select" className="select" value={form.preset} onChange={(ev) => {
            const preset = ev.target.value as WorkflowPreset;
            setForm((f) => ({ ...f, preset, boardKind: boardKindFor(preset) }));
          }}>
            {WORKFLOW_PRESET_SPECS.map((spec) => <option key={spec.value} value={spec.value}>{spec.label}</option>)}
          </select>
        </Field>
      </div>
      <div style={{ ...SUBTLE_BOX, display: "flex", flexDirection: "column", gap: "6px" }}>
        <div style={{ fontSize: "12px", color: "var(--text-secondary)" }}>{presetSpec.summary}</div>
        <div style={{ display: "flex", flexWrap: "wrap", alignItems: "center", gap: "5px" }}>
          {presetSpec.columns.map((col) => <span className="badge badge-neutral" key={col}>{col}</span>)}
        </div>
      </div>
      <div className="form-grid">
        <Field label="Project lead" htmlFor="project-lead-select">
          <select id="project-lead-select" className="select" value={form.leadId} onChange={(ev) => setForm((f) => ({ ...f, leadId: ev.target.value }))}>
            <MemberOptions members={members} currentValue={form.leadId} emptyLabel={presetSpec.requiresLead ? "Me" : "No lead"} />
          </select>
        </Field>
        <Field label="Default assignee" htmlFor="project-default-assignee-select">
          <select id="project-default-assignee-select" className="select" value={form.defaultAssigneeId} onChange={(ev) => setForm((f) => ({ ...f, defaultAssigneeId: ev.target.value }))}>
            <MemberOptions members={members} currentValue={form.defaultAssigneeId} emptyLabel="Unassigned" />
          </select>
        </Field>
      </div>
    </FormModal>
  );
}

export interface ProjectSettingsModalProps {
  open: boolean;
  tenant: string;
  project: IssueProject | null;
  members: TenantMemberDto[];
  canWrite: boolean;
  onClose: () => void;
  onUpdated: (project: IssueProject) => void;
}

export function ProjectSettingsModal({ open, tenant, project, members, canWrite, onClose, onUpdated }: ProjectSettingsModalProps) {
  const { pushToast, authUser } = useAppState();
  const caps = useCapabilities();
  const [form, setForm] = useState({ name: "", description: "", boardKind: "kanban" as BoardKind, leadId: "", defaultAssigneeId: "" });
  const [wipLimits, setWipLimits] = useState<Record<string, string>>({});
  const { busy, error, setError, run } = useModalSubmit("Update project settings");

  useEffect(() => {
    if (!open || !project) return;
    setForm({ name: project.name, description: project.description, boardKind: project.board_kind, leadId: project.lead_id ?? "", defaultAssigneeId: project.default_assignee_id ?? "" });
    const limits: Record<string, string> = {};
    for (const st of project.workflow.statuses) limits[st.key] = st.wip_limit != null ? String(st.wip_limit) : "";
    setWipLimits(limits);
    setError(null);
  }, [open, project, setError]);

  if (!project) return null;
  const requiresLead = project.workflow.transitions.some((tr) => tr.lead_only);
  const isLead = members.some((m) => m.user_id === project.lead_id && m.email === authUser?.email);
  const canSetRules = canWrite && (!requiresLead || isLead || caps.is_admin || inBrowserSample);
  const canSubmit = canWrite && !busy && form.name.trim().length > 0 && (!requiresLead || Boolean(form.leadId));

  const handleSubmit = (ev: React.FormEvent) => {
    ev.preventDefault();
    if (!canSubmit) return;
    void run(async () => {
      const statuses = project.workflow.statuses.map((st) => {
        const raw = (wipLimits[st.key] ?? "").trim();
        const parsed = raw ? Number.parseInt(raw, 10) : null;
        return { ...st, wip_limit: parsed !== null && Number.isFinite(parsed) && parsed > 0 ? parsed : null };
      });
      const updated = await workBoard.updateProject(tenant, project.key, {
        expected_version: project.version,
        name: form.name.trim(),
        description: form.description.trim(),
        board_kind: form.boardKind,
        lead_id: form.leadId || null,
        default_assignee_id: form.defaultAssigneeId || null,
        workflow: { ...project.workflow, statuses },
      });
      pushToast({ tone: "ok", title: `Saved ${updated.key} settings` });
      onUpdated(updated);
      onClose();
    });
  };

  return (
    <FormModal open={open} onClose={onClose} title={`${project.key} settings`} subtitle={`Company ${project.company}`} testId="project-settings-modal" formId="project-settings-form" busy={busy} error={error} submitLabel="Save settings" busyLabel="Saving..." submitDisabled={!canSubmit} submitTestId="submit-project-settings-btn" cancelLabel="Close" showSubmit={canWrite} onSubmit={handleSubmit}>
      <div className="form-grid">
        <Field label="Project name" htmlFor="settings-project-name">
          <input id="settings-project-name" className="input" value={form.name} onChange={(ev) => setForm((f) => ({ ...f, name: ev.target.value }))} disabled={!canWrite} required />
        </Field>
        <Field label="Board type" htmlFor="settings-board-kind">
          <select id="settings-board-kind" className="select" value={form.boardKind} onChange={(ev) => setForm((f) => ({ ...f, boardKind: ev.target.value as BoardKind }))} disabled={!canWrite}>
            <option value="kanban">{BOARD_KIND_LABELS.kanban}</option>
            <option value="scrum">{BOARD_KIND_LABELS.scrum}</option>
          </select>
        </Field>
      </div>
      <Field label="Description" htmlFor="settings-project-desc">
        <textarea id="settings-project-desc" className="textarea" rows={2} value={form.description} onChange={(ev) => setForm((f) => ({ ...f, description: ev.target.value }))} disabled={!canWrite} />
      </Field>
      <div className="form-grid">
        <Field label="Project lead" htmlFor="settings-project-lead">
          <select id="settings-project-lead" className="select" value={form.leadId} onChange={(ev) => setForm((f) => ({ ...f, leadId: ev.target.value }))} disabled={!canSetRules}>
            <MemberOptions members={members} currentValue={form.leadId} emptyLabel={requiresLead ? "Choose lead" : "No lead"} />
          </select>
        </Field>
        <Field label="Default assignee" htmlFor="settings-default-assignee">
          <select id="settings-default-assignee" className="select" value={form.defaultAssigneeId} onChange={(ev) => setForm((f) => ({ ...f, defaultAssigneeId: ev.target.value }))} disabled={!canWrite}>
            <MemberOptions members={members} currentValue={form.defaultAssigneeId} emptyLabel="Unassigned" />
          </select>
        </Field>
      </div>
      <div style={{ ...DIVIDER_TOP, display: "flex", flexDirection: "column", gap: "6px" }}>
        <div style={{ fontSize: "12px", fontWeight: 600, color: "var(--text-secondary)" }}>Column WIP limits</div>
        <div style={{ border: BORDER, borderRadius: "var(--radius-md)", overflow: "hidden" }}>
          {project.workflow.statuses.map((st, idx) => (
            <div key={st.key} style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: "10px", padding: "7px 10px", background: "var(--bg-surface, var(--bg-elevated))", borderTop: idx === 0 ? "none" : BORDER }}>
              <div style={{ display: "flex", alignItems: "center", gap: "8px", minWidth: 0 }}>
                <span style={{ width: "7px", height: "7px", borderRadius: "50%", background: statusCategoryColor(st.category), flexShrink: 0 }} />
                <span style={{ fontSize: "12.5px", color: "var(--text-primary)", fontWeight: 500 }}>{st.name}</span>
                <span style={{ fontSize: "11px", color: "var(--text-muted)" }}>{STATUS_CATEGORY_LABELS[st.category]}</span>
              </div>
              <input type="number" min={1} max={999} className="input num" style={{ width: "92px", textAlign: "right" }} value={wipLimits[st.key] ?? ""} onChange={(ev) => setWipLimits((prev) => ({ ...prev, [st.key]: ev.target.value }))} placeholder="No limit" aria-label={`WIP limit for ${st.name}`} disabled={!canSetRules} />
            </div>
          ))}
        </div>
      </div>
    </FormModal>
  );
}

export interface CreateIssueModalProps {
  open: boolean;
  tenant: string;
  projects: IssueProject[];
  defaultProjectKey: string;
  sprints: IssueSprint[];
  defaultSprintId?: string | null;
  defaultParentKey?: string | null;
  /** A record the new issue starts linked to, e.g. the ECO it was raised from. */
  defaultLink?: { kind: LinkedEntityKind; id: string; label?: string };
  members: TenantMemberDto[];
  onClose: () => void;
  onCreated: (detail: IssueDetail) => void;
}

export function CreateIssueModal({ open, tenant, projects, defaultProjectKey, sprints, defaultSprintId, defaultParentKey, defaultLink, members, onClose, onCreated }: CreateIssueModalProps) {
  const { pushToast } = useAppState();
  const [form, setForm] = useState({
    projectKey: defaultProjectKey, issueType: "task" as IssueType, title: "", description: "", priority: "medium" as IssuePriority,
    assigneeId: "", sprintId: "", parentKey: "", storyPoints: "", dueDate: "", labelsInput: "",
    linkKind: "part" as LinkedEntityKind, linkEntityId: "", linkLabel: "",
  });
  const { busy, error, setError, run } = useModalSubmit("Create ticket");
  const [offer, setOffer] = useState(purchaseDraft());
  const capital = projects.some(p => p.key === form.projectKey && followsPreset(p.workflow, "capex"));
  const budgets = usePurchaseBudgets(tenant, open && capital ? form.projectKey : undefined);
  const purchase = capital ? purchaseFields(offer) : null;
  const [ticket, setTicket] = useState<TicketReference | null>(null);
  const reference = ticket && linkedTicket(ticket);

  const defaultLinkKind = defaultLink?.kind ?? (inBrowserSample ? "service_visit" : "part");
  const jobs = useJobs(open && form.linkKind === "service_visit");
  const defaultLinkId = defaultLink?.id ?? "";
  const defaultLinkLabel = defaultLink?.label ?? "";
  useEffect(() => {
    if (!open) return;
    setTicket(null);
    setOffer(purchaseDraft());
    setForm({
      projectKey: defaultProjectKey || projects[0]?.key || "", issueType: defaultParentKey ? "subtask" : "task", title: "", description: "", priority: "medium",
      assigneeId: "", sprintId: defaultSprintId ?? "", parentKey: defaultParentKey ?? "", storyPoints: "", dueDate: "", labelsInput: "",
      linkKind: defaultLinkKind, linkEntityId: defaultLinkId, linkLabel: defaultLinkLabel,
    });
    setError(null);
  }, [open, defaultProjectKey, defaultSprintId, defaultParentKey, defaultLinkKind, defaultLinkId, defaultLinkLabel, projects, setError]);

  const activeSprints = useMemo(() => sprints.filter((s) => s.project_key === form.projectKey && s.state !== "completed"), [sprints, form.projectKey]);
  const canSubmit = !busy && Boolean(form.projectKey) && (capital ? !!purchase : form.title.trim().length > 0 && (!ticket || !!reference));

  const handleProjectChange = (nextKey: string) => {
    setForm((f) => ({
      ...f,
      projectKey: nextKey,
      sprintId: f.sprintId && sprints.some((s) => s.id === f.sprintId && s.project_key === nextKey) ? f.sprintId : "",
    }));
  };

  const handleSubmit = (ev: React.FormEvent) => {
    ev.preventDefault();
    if (!canSubmit) return;
    void run(async () => {
      const pts = form.storyPoints.trim() ? Number.parseInt(form.storyPoints.trim(), 10) : null;
      const initialLinks: IssueLinkTarget[] = form.linkEntityId.trim()
        ? [{ kind: "domain_entity", entity_kind: form.linkKind, entity_id: form.linkEntityId.trim(), label: form.linkLabel.trim() || null }]
        : [];
      if (reference) initialLinks.push(reference);
      const detail = await workBoard.createIssue(tenant, purchase ? {
        ...purchase, project_key: form.projectKey, initial_links: defaultLink ? initialLinks : [],
      } : {
        project_key: form.projectKey,
        issue_type: form.issueType,
        title: form.title.trim(),
        description: form.description.trim(),
        priority: form.priority,
        assignee_id: form.assigneeId || null,
        sprint_id: form.sprintId || null,
        parent_key: form.parentKey.trim() ? form.parentKey.trim().toUpperCase() : null,
        story_points: pts !== null && Number.isFinite(pts) ? pts : null,
        due_date: form.dueDate || null,
        labels: parseLabelList(form.labelsInput),
        initial_links: initialLinks,
      });
      pushToast({ tone: "ok", title: `Created ${detail.issue.key}`, detail: detail.issue.title });
      onCreated(detail);
      onClose();
    });
  };

  return (
    <FormModal open={open} onClose={onClose} title={capital ? "New purchase request" : "New ticket"} width="lg" testId="create-issue-modal" formId="create-issue-form" busy={busy} error={error} submitLabel={capital ? "Save draft" : "Create ticket"} busyLabel="Creating..." submitDisabled={!canSubmit} submitTestId="submit-create-issue-btn" onSubmit={handleSubmit}>
      <div className="form-grid">
        <Field label="Project" htmlFor="issue-project-select">
          <select id="issue-project-select" className="select" value={form.projectKey} onChange={(ev) => handleProjectChange(ev.target.value)}>
            {projects.map((p) => <option key={p.key} value={p.key}>{p.key} · {p.name}</option>)}
          </select>
        </Field>
        {!capital && <>
        <Field label="Ticket type" htmlFor="issue-type-select">
          <select id="issue-type-select" data-testid="issue-type-select" className="select" value={form.issueType} onChange={(ev) => setForm((f) => ({ ...f, issueType: ev.target.value as IssueType }))}>
            {ISSUE_TYPE_OPTIONS.map((t) => <option key={t} value={t}>{ISSUE_TYPE_LABELS[t]}</option>)}
          </select>
        </Field>
        <Field label="Priority" htmlFor="issue-priority-select">
          <select id="issue-priority-select" data-testid="issue-priority-select" className="select" value={form.priority} onChange={(ev) => setForm((f) => ({ ...f, priority: ev.target.value as IssuePriority }))}>
            {PRIORITY_OPTIONS.map((p) => <option key={p} value={p}>{PRIORITY_LABELS[p]}</option>)}
          </select>
        </Field>
        </>}
      </div>
      {capital ? <PurchaseFields budgets={budgets.data} draft={offer} onChange={setOffer} /> : <>
      <Field label="Title" htmlFor="issue-title-input">
        <input id="issue-title-input" data-testid="issue-title-input" className="input" value={form.title} onChange={(ev) => setForm((f) => ({ ...f, title: ev.target.value }))} placeholder="Summarize the work or defect" maxLength={240} required />
      </Field>
      <div style={FORM_STACK}>
        <button type="button" className="btn-link" style={{ alignSelf: "flex-start" }}
          onClick={() => setTicket(ticket ? null : emptyReference)} aria-expanded={!!ticket}>
          <Link2 size={13} /> {ticket ? "Remove ticket link" : "Link another ticket"}
        </button>
        {ticket && <TicketPicker tenant={tenant} value={ticket} suggestion={form.title} onChange={setTicket} />}
      </div>
      <Field label="Description" htmlFor="issue-desc-input">
        <textarea id="issue-desc-input" className="textarea" rows={3} value={form.description} onChange={(ev) => setForm((f) => ({ ...f, description: ev.target.value }))} placeholder="Context, acceptance criteria, or reproduction notes" />
      </Field>
      <div className="form-grid">
        <Field label="Assignee" htmlFor="issue-assignee-select">
          <select id="issue-assignee-select" data-testid="issue-assignee-select" className="select" value={form.assigneeId} onChange={(ev) => setForm((f) => ({ ...f, assigneeId: ev.target.value }))}>
            <MemberOptions members={members} currentValue={form.assigneeId} emptyLabel="Unassigned" />
          </select>
        </Field>
        <Field label="Sprint" htmlFor="issue-sprint-select">
          <select id="issue-sprint-select" data-testid="issue-sprint-select" className="select" value={form.sprintId} onChange={(ev) => setForm((f) => ({ ...f, sprintId: ev.target.value }))}>
            <option value="">Backlog</option>
            {activeSprints.map((s) => <option key={s.id} value={s.id}>{s.name} ({s.state === "active" ? "Active" : "Planned"})</option>)}
          </select>
        </Field>
        <Field label="Parent key" htmlFor="issue-parent-input">
          <input id="issue-parent-input" className="input mono" value={form.parentKey} onChange={(ev) => setForm((f) => ({ ...f, parentKey: ev.target.value.toUpperCase() }))} placeholder={form.projectKey + "-12"} />
        </Field>
      </div>
      <div className="form-grid">
        <Field label="Story points" htmlFor="issue-points-input">
          <input id="issue-points-input" type="number" min={0} max={1000} className="input num" value={form.storyPoints} onChange={(ev) => setForm((f) => ({ ...f, storyPoints: ev.target.value }))} placeholder="3" />
        </Field>
        <Field label="Due date" htmlFor="issue-due-input">
          <input id="issue-due-input" type="date" className="input" value={form.dueDate} onChange={(ev) => setForm((f) => ({ ...f, dueDate: ev.target.value }))} />
        </Field>
        <Field label="Labels" htmlFor="issue-labels-input">
          <input id="issue-labels-input" className="input" value={form.labelsInput} onChange={(ev) => setForm((f) => ({ ...f, labelsInput: ev.target.value }))} placeholder="Separate labels with commas" />
        </Field>
      </div>
      <details open={Boolean(defaultLink) || projects.find((p) => p.key === form.projectKey)?.board_kind !== "scrum"} style={DIVIDER_TOP}>
        <summary style={{ cursor: "pointer", fontSize: "12px", fontWeight: 600, color: "var(--text-secondary)", display: "inline-flex", alignItems: "center", gap: "6px", userSelect: "none" }}>
          <Link2 size={13} /> Link Bomcad record
        </summary>
        <div className="form-grid" style={{ marginTop: "8px" }}>
          {!inBrowserSample && <Field label="Record type" htmlFor="issue-link-kind-select">
            <select id="issue-link-kind-select" data-testid="issue-link-kind-select" className="select" value={form.linkKind} onChange={(ev) => setForm((f) => ({ ...f, linkKind: ev.target.value as LinkedEntityKind, linkEntityId: "", linkLabel: "" }))}>
              {LINKED_ENTITY_OPTIONS.map((k) => <option key={k} value={k}>{LINKED_ENTITY_LABELS[k]}</option>)}
            </select>
          </Field>}
          {form.linkKind === "service_visit" ? (
            <Field label="Blocks a visit (optional)" htmlFor="issue-visit-select">
              <select id="issue-visit-select" className="select" value={form.linkEntityId} onChange={(ev) => {
                const id = ev.target.value;
                setForm((f) => ({ ...f, linkEntityId: id, linkLabel: jobs.data?.find((job) => job.visit.visit_id === id)?.name ?? "" }));
              }}>
                <option value="">No visit</option>
                {jobs.data?.filter(({ visit }) => visit.status === "scheduled").map(({ visit, name, customer }) => (
                  <option key={visit.visit_id} value={visit.visit_id}>{visitWhen(visit)} · {customer} · {name}</option>
                ))}
              </select>
            </Field>
          ) : <>
          <Field label={form.linkKind === "url" ? "URL" : "Record ID"} htmlFor="issue-link-id-input">
            <input id="issue-link-id-input" data-testid="issue-link-id-input" className="input mono" value={form.linkEntityId} onChange={(ev) => setForm((f) => ({ ...f, linkEntityId: ev.target.value }))} placeholder={form.linkKind === "url" ? "https://..." : "PRT-1001"} />
          </Field>
          <Field label="Label (optional)" htmlFor="issue-link-label-input">
            <input id="issue-link-label-input" className="input" value={form.linkLabel} onChange={(ev) => setForm((f) => ({ ...f, linkLabel: ev.target.value }))} placeholder={form.linkKind === "url" ? "Link title" : "Record name"} />
          </Field>
          </>}
        </div>
      </details>
      </>}
    </FormModal>
  );
}

export interface CreateSprintModalProps {
  open: boolean;
  tenant: string;
  projectKey: string;
  onClose: () => void;
  onCreated: (sprint: IssueSprint) => void;
}

export function CreateSprintModal({ open, tenant, projectKey, onClose, onCreated }: CreateSprintModalProps) {
  const { pushToast } = useAppState();
  const [form, setForm] = useState({ name: "", goal: "", startDate: "", endDate: "" });
  const { busy, error, setError, run } = useModalSubmit("Create sprint");

  useEffect(() => {
    if (!open) return;
    setForm({ name: "", goal: "", startDate: "", endDate: "" });
    setError(null);
  }, [open, setError]);

  const dateInvalid = Boolean(form.startDate && form.endDate && form.endDate < form.startDate);
  const canSubmit = !busy && form.name.trim().length > 0 && !dateInvalid;

  const handleSubmit = (ev: React.FormEvent) => {
    ev.preventDefault();
    if (!canSubmit) return;
    void run(async () => {
      const sprint = await workBoard.createSprint(tenant, projectKey, {
        name: form.name.trim(),
        goal: form.goal.trim(),
        start_date: form.startDate || null,
        end_date: form.endDate || null,
      });
      pushToast({ tone: "ok", title: `Created ${sprint.name}` });
      onCreated(sprint);
      onClose();
    });
  };

  return (
    <FormModal open={open} onClose={onClose} title="New sprint" subtitle={projectKey} width="sm" testId="create-sprint-modal" formId="create-sprint-form" busy={busy} error={error} submitLabel="Create sprint" busyLabel="Creating..." submitDisabled={!canSubmit} submitTestId="submit-create-sprint-btn" onSubmit={handleSubmit}>
      <Field label="Sprint name" htmlFor="sprint-name-input">
        <input id="sprint-name-input" data-testid="sprint-name-input" className="input" value={form.name} onChange={(ev) => setForm((f) => ({ ...f, name: ev.target.value }))} placeholder="Sprint 1" maxLength={120} required />
      </Field>
      <Field label="Sprint goal" htmlFor="sprint-goal-input">
        <textarea id="sprint-goal-input" data-testid="sprint-goal-input" className="textarea" rows={2} value={form.goal} onChange={(ev) => setForm((f) => ({ ...f, goal: ev.target.value }))} placeholder="Outcome this sprint commits to deliver" />
      </Field>
      <div className="form-grid">
        <Field label="Start date" htmlFor="sprint-start-date">
          <input id="sprint-start-date" type="date" className="input" value={form.startDate} onChange={(ev) => setForm((f) => ({ ...f, startDate: ev.target.value }))} />
        </Field>
        <Field label="End date" htmlFor="sprint-end-date">
          <input id="sprint-end-date" type="date" className="input" value={form.endDate} onChange={(ev) => setForm((f) => ({ ...f, endDate: ev.target.value }))} />
        </Field>
      </div>
      {dateInvalid && <div style={{ fontSize: "12px", color: "var(--danger, var(--err-ink))" }}>End date cannot precede start date.</div>}
    </FormModal>
  );
}

export interface CompleteSprintModalProps {
  open: boolean;
  tenant: string;
  projectKey: string;
  sprint: IssueSprint | null;
  plannedSprints: IssueSprint[];
  openIssueCount: number;
  doneIssueCount: number;
  onClose: () => void;
  onCompleted: (report: SprintCompletionReport) => void;
}

export function CompleteSprintModal({ open, tenant, projectKey, sprint, plannedSprints, openIssueCount, doneIssueCount, onClose, onCompleted }: CompleteSprintModalProps) {
  const { pushToast } = useAppState();
  const [rolloverSprintId, setRolloverSprintId] = useState("");
  const { busy, error, setError, run } = useModalSubmit("Complete sprint");

  useEffect(() => {
    if (!open) return;
    setRolloverSprintId("");
    setError(null);
  }, [open, sprint?.id, setError]);

  if (!sprint) return null;

  const handleSubmit = (ev: React.FormEvent) => {
    ev.preventDefault();
    if (busy) return;
    void run(async () => {
      const report = await workBoard.completeSprint(tenant, projectKey, sprint.id, { rollover_sprint_id: rolloverSprintId || null });
      pushToast({ tone: "ok", title: `Completed ${report.sprint.name}`, detail: `${report.completed_issues} done, ${report.rolled_over_issues} rolled over` });
      onCompleted(report);
      onClose();
    });
  };

  return (
    <FormModal open={open} onClose={onClose} title={`Complete ${sprint.name}`} subtitle={projectKey} width="sm" testId="complete-sprint-modal" formId="complete-sprint-form" busy={busy} error={error} submitLabel="Complete sprint" busyLabel="Completing..." submitDisabled={busy} submitTestId="submit-complete-sprint-btn" onSubmit={handleSubmit}>
      <div style={{ display: "grid", gridTemplateColumns: "1fr 1fr", border: BORDER, borderRadius: "var(--radius-md)", background: "var(--bg-subtle)", overflow: "hidden" }}>
        <div style={{ padding: "10px 12px" }}>
          <div style={{ fontSize: "11px", color: "var(--text-muted)" }}>Completed</div>
          <div className="num" style={{ fontSize: "18px", fontWeight: 600, color: "var(--ok-ink, #166534)" }}>{doneIssueCount}</div>
        </div>
        <div style={{ padding: "10px 12px", borderLeft: BORDER }}>
          <div style={{ fontSize: "11px", color: "var(--text-muted)" }}>Open to roll over</div>
          <div className="num" style={{ fontSize: "18px", fontWeight: 600, color: openIssueCount > 0 ? "var(--warning, var(--warn-ink))" : "var(--text-primary)" }}>{openIssueCount}</div>
        </div>
      </div>
      <Field label="Move open tickets to" htmlFor="rollover-sprint-select" hint={openIssueCount === 0 ? "All tickets in this sprint are complete." : `${openIssueCount} open ${openIssueCount === 1 ? "ticket" : "tickets"} will move on completion.`}>
        <select id="rollover-sprint-select" data-testid="rollover-sprint-select" className="select" value={rolloverSprintId} onChange={(ev) => setRolloverSprintId(ev.target.value)}>
          <option value="">Backlog</option>
          {plannedSprints.filter((s) => s.id !== sprint.id).map((s) => <option key={s.id} value={s.id}>{s.name}</option>)}
        </select>
      </Field>
    </FormModal>
  );
}
