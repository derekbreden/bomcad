import type {
  CreateIssueRequest, CreateProjectRequest, CreateSprintRequest, IssueComment, IssueDetail, IssueLinkTarget,
  IssueProject, IssueRecord, IssueRelation, IssueSprint, IssueWorkflow, SprintVelocityEntry, TransitionIssueRequest, issuesApi,
} from "../../api/issuesClient";
import { sampleCompanies, type SampleProfile } from "../../lib/studios";
import type { QuoteStudy } from "../engineering/quoteStudy";
import type { TenantMemberDto } from "../../types/domain";
import { lastReturn, recordContact, supportLog, type ContactKind } from "./support";
import { sampleBudgets } from "./sampleBudgets";
import { sampleRelease } from "./sampleRelease";
import { listSampleIssues } from "./sampleIssueList";
import seed from "../../../../../crates/samples/src/software_project.json";

import decisions from "../../../../../crates/samples/src/decision_projects.json";
import presets from "../../../../../crates/issues/workflows.json";
import { affectedOrders, isReviewWorkflow, reviewEntries, reviewMatches, reviewSnapshot, reviewedStudy } from "./engineeringReview";
import { fitError, fitReview } from "./fitReview";
import { checkPurchase, recordPurchase } from "./purchase";
import { followsPreset } from "./issueLabels";
import { blockerText, needsBlockerCleared, startsHere } from "./ticketActions";

type BoardActions = Pick<typeof issuesApi,
  "listProjects" | "createProject" | "updateProject" | "getBoard" | "getMetrics" |
  "listIssues" | "createIssue" | "getIssue" | "updateIssue" | "transitionIssue" | "recordContact" | "addComment" |
  "addLink" | "removeLink" | "listSprints" | "createSprint" | "startSprint" | "completeSprint" | "releaseReview" | "decideRelease"
  | "purchaseBudgets" | "adjustPurchaseBudget"
  | "releaseFollowUps" | "recordDeployment" | "recordReleaseReply"
>;

const now = () => new Date().toISOString();
const points = (items: IssueRecord[]) => items.reduce((sum, issue) => sum + (issue.story_points ?? 0), 0);
const open = (issue: IssueRecord) => issue.status_category !== "done";
const inverse: Partial<Record<IssueRelation, IssueRelation>> = {
  duplicates: "duplicated_by", duplicated_by: "duplicates",
  blocks: "is_blocked_by", is_blocked_by: "blocks", causes: "caused_by", caused_by: "causes",
};
function checkVersion(record: { version: number }, expected: number) {
  if (record.version !== expected) throw new Error("This changed while you were editing. Reopen it and try again.");
}

function activity(detail: IssueDetail, action: string, field?: string, before?: unknown, after?: unknown, author = "You") {
  detail.activity.unshift({
    id: String(detail.activity.length + 1), issue_key: detail.issue.key, actor_id: author, actor_name: author,
    action, field, old_value: before == null ? null : String(before), new_value: after == null ? null : String(after), created_at: now(),
  });
}

function addComment(detail: IssueDetail, body: string, author: string, internal = false, at = now()) {
  const comment: IssueComment = {
    id: String(detail.comments.length + 1), issue_key: detail.issue.key, author_id: author, author_name: author,
    body, internal_only: internal, created_at: at, updated_at: at,
  };
  detail.comments.push(comment);
  activity(detail, "commented", undefined, null, null, author);
  return comment;
}

export function sampleIssues(today: string, profile: SampleProfile = "local_service") {
  const company = sampleCompanies[profile].code;
  const projects: IssueProject[] = [];
  const sprints: IssueSprint[] = [];
  const velocity = new Map<string, SprintVelocityEntry[]>();
  const details: IssueDetail[] = [];
  const projectFor = (key: string) => projects.find((p) => p.key === key)!;
  const projectIssues = (key: string) => details.map((d) => d.issue).filter((i) => i.project_key === key);
  const projectSprints = (key: string) => sprints.filter((s) => s.project_key === key);
  const addProject = (input: Omit<CreateProjectRequest, "company">) => {
    if (projectFor(input.key)) throw new Error("That project key is already in use.");
    const workflow = structuredClone(input.workflow ?? presets[input.workflow_preset ?? "service"]) as IssueWorkflow;
    const lead = input.lead_id ?? (workflow.transitions.some((step) => step.lead_only) ? "You" : null);
    const project: IssueProject = {
      key: input.key, name: input.name, description: input.description ?? "", company,
      lead_id: lead, default_assignee_id: input.default_assignee_id,
      workflow, board_kind: input.board_kind ?? "kanban",
      next_issue_number: 1, version: 1, archived: false, created_at: now(), updated_at: now(),
    };
    projects.push(project);
    return project;
  };
  const addSprint = (project_key: string, input: CreateSprintRequest) => {
    if (input.start_date && input.end_date && input.start_date > input.end_date) throw new Error("End the sprint on or after its start date.");
    const sprint: IssueSprint = {
      ...input, project_key, id: "sprint-" + (sprints.length + 1), state: "planned",
      goal: input.goal ?? "", created_at: now(), updated_at: now(),
    };
    sprints.push(sprint);
    return sprint;
  };
  const find = (key: string) => {
    const detail = details.find((d) => d.issue.key === key);
    if (!detail) throw new Error("No ticket matches " + key + ".");
    return detail;
  };
  const dependencies = ({ links }: IssueDetail) => links.flatMap(({ target }) =>
    target.kind === "issue" && target.relation === "is_blocked_by" ? [target.target_key] : []);
  const checkDependency = (waiting: string, prerequisite: string) => {
    const pending = new Set([prerequisite]);
    for (const key of pending) {
      if (key === waiting) throw new Error("That would create a circular dependency between " + waiting + " and " + prerequisite + ".");
      for (const next of dependencies(find(key))) pending.add(next);
    }
  };
  const refreshActions = () => {
    for (const detail of details) {
      detail.issue.blocked_by = dependencies(detail).filter((key) => open(find(key).issue)).sort();
    }
    for (const detail of details) {
      const project = projectFor(detail.issue.project_key);
      detail.allowed_transitions = project.workflow.transitions.filter((step) =>
        startsHere(step, detail.issue) && !needsBlockerCleared(step, detail.issue, project) &&
        (!step.lead_only || project.lead_id === "You"));
    }
  };
  const read = (detail: IssueDetail) => structuredClone({
    ...detail, children: details.filter((d) => d.issue.parent_key === detail.issue.key).map((d) => d.issue),
  });
  let linkId = 0;
  const addLink = (detail: IssueDetail, target: IssueLinkTarget) => {
    const issue_key = detail.issue.key;
    if (target.kind === "domain_entity" && target.entity_kind === "service_visit" &&
      supportLog(detail.issue).some(c => c.kind === "visit" && c.visit_id === target.entity_id)) {
      throw new Error("This ticket already tracks the return. It cannot block the crew.");
    }
    const link = { id: String(++linkId), issue_key, target, created_by: "You", created_at: now() };
    if (target.kind === "issue") {
      if (target.target_key === issue_key) throw new Error("Choose a different ticket.");
      const other = find(target.target_key);
      if (detail.links.some(({ target: link }) => link.kind === "issue" && link.target_key === target.target_key && link.relation === target.relation)) {
        throw new Error("That link already exists.");
      }
      if (target.relation === "is_blocked_by") checkDependency(issue_key, target.target_key);
      if (target.relation === "blocks") checkDependency(target.target_key, issue_key);
      other.links.push({ ...link, issue_key: target.target_key, target: {
        kind: "issue", target_key: issue_key, relation: inverse[target.relation] ?? target.relation,
      } });
    }
    detail.links.push(link);
    activity(detail, "linked", undefined, null, target.kind === "issue" ? target.target_key : target.label);
    return link;
  };
  const setStatus = (detail: IssueDetail, key: string) => {
    const workflow = projectFor(detail.issue.project_key).workflow;
    const status = workflow.statuses.find((entry) => entry.key === key)!;
    Object.assign(detail.issue, {
      status: key, status_category: status.category, updated_at: now(), resolved_at: status.category === "done" ? now() : null,
    });
  };
  const validate = (issue: IssueRecord) => {
    if (!issue.title.trim()) throw new Error("Give the ticket a title.");
    if (issue.issue_type === "subtask" && !issue.parent_key) throw new Error("Choose a parent ticket for this subtask.");
    if (issue.sprint_id && issue.sprint_id !== details.find((d) => d.issue.key === issue.key)?.issue.sprint_id && !projectSprints(issue.project_key).some((s) => s.id === issue.sprint_id && s.state !== "completed")) {
      throw new Error("Choose an open sprint for this project.");
    }
    for (let key = issue.parent_key; key; key = find(key).issue.parent_key) {
      if (key === issue.key || find(key).issue.project_key !== issue.project_key) throw new Error("Choose another parent in this project.");
    }
  };
  const addIssue = (input: CreateIssueRequest, status?: string, reporter = "You") => {
    const project = projectFor(input.project_key);
    const key = project.key + "-" + project.next_issue_number;
    const { initial_links = [], ...fields } = structuredClone(input);
    const detail: IssueDetail = {
      issue: {
        description: "", priority: "medium", issue_type: "task", logged_minutes: 0, labels: [], components: [], custom_fields: {},
        ...fields, key, id: key, title: input.title.trim(), company, reporter_id: reporter,
        assignee_id: input.assignee_id ?? project.default_assignee_id,
        status: "", status_category: "todo", blocked_by: [], rank: details.length, version: 1, created_at: now(), updated_at: now(),
      },
      links: [], activity: [], comments: [], attachments: [], children: [], allowed_transitions: [],
    };
    if (input.issue_type === "subtask" && input.parent_key && input.sprint_id === undefined) {
      const parent = find(input.parent_key).issue;
      detail.issue.sprint_id = projectSprints(project.key).find((s) => s.id === parent.sprint_id && s.state !== "completed")?.id ?? null;
    }
    validate(detail.issue);
    if ("support_log" in detail.issue.custom_fields) throw new Error("Use a support action to record contact.");
    checkPurchase(detail.issue, followsPreset(project.workflow, "capex"));
    const custom = detail.issue.custom_fields;
    if ("review_log" in custom || "fit_verification" in custom) throw new Error("Only a review action can record a decision.");
    if ("fit_review" in custom) {
      const fit = fitReview(detail.issue);
      if (!fit || !isReviewWorkflow(project.workflow) || detail.issue.issue_type !== "change_request" ||
        !detail.issue.description.trim() || "change_study" in custom) {
        throw new Error("File a separate change request describing the fit that failed.");
      }
      const error = fitError(fit);
      if (error) throw new Error(error);
    }
    const study = detail.issue.custom_fields.change_study as QuoteStudy | undefined;
    if (study) {
      if (!isReviewWorkflow(project.workflow) || detail.issue.issue_type !== "change_request" || study.company !== company ||
          study.ticketId || !detail.issue.description.trim() || !study.components.length || !study.change.trim() ||
          !study.toRevision.trim() || study.toRevision === study.fromRevision) {
        throw new Error("Submit a complete change study to an engineering changes project.");
      }
      detail.issue.custom_fields.change_study = reviewSnapshot(study);
      if (!initial_links.some(link => link.kind === "domain_entity" && link.entity_kind === "part" && link.entity_id === study.partId)) {
        initial_links.push({ kind: "domain_entity", entity_kind: "part", entity_id: study.partId, label: study.partName });
      }
      const existing = details.find(item => reviewMatches(item.issue, study));
      if (existing) throw new Error("This change is already on " + existing.issue.key + ".");
    }
    activity(detail, "created", undefined, null, null, reporter);
    setStatus(detail, status ?? project.workflow.statuses.find((s) => s.is_initial)!.key);
    if (!open(detail.issue)) detail.issue.resolution = status === "resolved" ? "done" : "fixed";
    details.push(detail);
    try {
      for (const target of initial_links) addLink(detail, target);
    } catch (error) {
      details.pop();
      const linked = new Set(detail.links.map((link) => link.id));
      for (const other of details) other.links = other.links.filter((link) => !linked.has(link.id));
      throw error;
    }
    refreshActions();
    project.next_issue_number++;
    return detail;
  };
  const budgets = sampleBudgets(details, projectFor);
  const release = sampleRelease(details, projects, sprints);
  const transition = (detail: IssueDetail, request: TransitionIssueRequest, by = "You") => {
    const { issue } = detail;
    checkVersion(issue, request.expected_version);
    const step = detail.allowed_transitions.find((candidate) => candidate.name === request.action);
    if (!step) throw new Error(blockerText(issue) || "Choose an available action.");
    if (step.require_resolution && !request.resolution) throw new Error("Choose a resolution.");
    if (request.resolution && (!step.require_resolution || ["approved", "declined", "limited_approval"].includes(request.resolution))) {
      throw new Error("Choose a valid resolution for this action.");
    }
    if (step.require_comment && !request.comment?.trim()) throw new Error("Add a note for this action.");
    if (request.comment && new TextEncoder().encode(request.comment.trim()).length > 16000) throw new Error("Shorten the note to 16,000 bytes or fewer.");
    const at = now();
    const fit = fitReview(issue);
    const proof = request.fit_verification;
    if (fit && step.name === "Record verification") {
      if (!proof) throw new Error("Measure the corrected revision in CAD before verification.");
      const error = fitError(fit, proof);
      if (error) throw new Error(error);
    } else if (proof) {
      throw new Error("Record measured revisions on a fit review during verification.");
    }
    const verification = release.verify(detail, request, by, at);
    recordPurchase(issue, request, by, at, budgets.available(issue));
    const study = reviewedStudy(issue);
    if (study || fit) {
      const note = request.comment?.trim() ?? "";
      if (study && step.name === "Approve one order") {
        const [order, ...reason] = note.split("\n");
        if (!affectedOrders(study).includes(order) || !reason.join("").trim()) {
          throw new Error("Choose one affected order and explain the exception.");
        }
      }
      issue.custom_fields.review_log = [...reviewEntries(issue), {
        action: step.name, by, actorId: by, at, note, ...(proof && { fit_verification: structuredClone(proof) }),
      }];
    }
    const support = followsPreset(projectFor(issue.project_key).workflow, "support");
    activity(detail, "transitioned", step.name, issue.status, step.to, by);
    setStatus(detail, step.to);
    issue.resolution = open(issue) ? null : step.outcome ?? request.resolution ?? "done";
    issue.version++;
    const comment = request.comment?.trim() ? addComment(detail, request.comment.trim(), by,
      step.comment_internal_only || support || !!issue.custom_fields.purchase || verification, at) : undefined;
    if (support) issue.custom_fields.support_log = [...supportLog(issue), {
      kind: "stage", action: step.name, by, actorId: by, at, commentId: comment?.id,
    }];
    refreshActions();
    return read(detail);
  };
  const issues: BoardActions = {
    listProjects: async (_, includeArchived) => structuredClone(projects.filter((p) => includeArchived || !p.archived)),
    createProject: async (_, input) => structuredClone(addProject({ workflow_preset: "standard", ...input })),
    updateProject: async (_, key, { expected_version, ...patch }) => {
      const project = projectFor(key);
      checkVersion(project, expected_version);
      if ((patch.workflow ?? project.workflow).transitions.some((step) => step.lead_only) && patch.lead_id === null) {
        throw new Error("Choose a project lead to sign off decisions.");
      }
      if (patch.workflow && projectIssues(key).length && followsPreset(patch.workflow, "capex") !== followsPreset(project.workflow, "capex")) {
        throw new Error("Keep purchase decisions on the capital purchases board.");
      }
      if (patch.workflow && !isReviewWorkflow(patch.workflow) && projectIssues(key).some(issue => reviewedStudy(issue) || fitReview(issue))) {
        throw new Error("Keep the engineering review actions on this project.");
      }
      Object.assign(project, patch, { version: project.version + 1, updated_at: now() });
      refreshActions();
      return structuredClone(project);
    },
    listSprints: async (_, key) => structuredClone(projectSprints(key)),
    createSprint: async (_, key, input) => structuredClone(addSprint(key, input)),
    startSprint: async (_, key, id) => {
      const sprint = projectSprints(key).find((s) => s.id === id && s.state === "planned");
      if (!sprint || projectSprints(key).some((s) => s.state === "active")) throw new Error("Complete the active sprint first.");
      Object.assign(sprint, { state: "active", started_at: now() });
      return structuredClone(sprint);
    },
    releaseReview: async (_, key, id) => release.read(key, id),
    purchaseBudgets: async (_, key) => budgets.read(key),
    adjustPurchaseBudget: async (_, key, request) => budgets.adjust(key, request),
    releaseFollowUps: async (_, key) => release.outstanding(key),
    recordDeployment: async (_, key, id, request) => release.deploy(key, id, request),
    recordReleaseReply: async (_, key, id, request) => release.reply(key, id, request),
    decideRelease: async (_, key, id, request) => release.decide(key, id, request),
    completeSprint: async (_, key, id, { rollover_sprint_id } = {}) => {
      const sprint = projectSprints(key).find((s) => s.id === id && s.state === "active");
      if (!sprint) throw new Error("Choose the active sprint.");
      if (rollover_sprint_id && !projectSprints(key).some((s) => s.id === rollover_sprint_id && s.state === "planned")) {
        throw new Error("Choose a planned sprint or the backlog.");
      }
      const items = projectIssues(key).filter((i) => i.sprint_id === id);
      const done = items.filter((i) => !open(i));
      const remaining = items.filter(open);
      for (const issue of remaining) {
        issue.sprint_id = rollover_sprint_id;
        issue.version++;
      }
      const counts = {
        completed_issues: done.length, completed_points: points(done),
        rolled_over_issues: remaining.length, rolled_over_points: points(remaining),
      };
      const completed_at = now();
      Object.assign(sprint, { state: "completed", completed_at });
      velocity.set(key, [...(velocity.get(key) ?? []), { ...counts, sprint_id: id, sprint_name: sprint.name, completed_at }]);
      return structuredClone({ ...counts, sprint, rollover_sprint_id, rolled_over_keys: remaining.map((i) => i.key) });
    },
    getBoard: async (_, key, sprintId) => {
      const project = projectFor(key);
      const active_sprint = projectSprints(key).find((s) => s.state === "active");
      const planned_sprints = projectSprints(key).filter((s) => s.state === "planned");
      const selected = sprintId ?? (project.board_kind === "scrum" ? active_sprint?.id : undefined);
      const all = projectIssues(key);
      const visible = all.filter((i) => !selected || i.sprint_id === selected);
      return structuredClone({
        project, active_sprint, planned_sprints, total_story_points: points(visible),
        backlog_count: all.filter((i) => !i.sprint_id && open(i)).length,
        columns: project.workflow.statuses.map((status) => {
          const issues = visible.filter((issue) => issue.status === status.key);
          return { status, issues, wip_exceeded: status.wip_limit != null && issues.length > status.wip_limit };
        }),
      });
    },
    getMetrics: async (_, key, asOf = today) => {
      const all = projectIssues(key);
      const remaining = all.filter(open);
      const done = all.filter((i) => !open(i));
      const counts = (field: "status_category" | "priority" | "issue_type" | "status") => {
        const totals: Record<string, number> = {};
        for (const item of all) totals[item[field]] = (totals[item[field]] ?? 0) + 1;
        return totals;
      };
      const statuses = counts("status");
      const duration = done.reduce((sum, i) => sum + Date.parse(i.resolved_at!) - Date.parse(i.created_at), 0);
      return {
        project_key: key, total_issues: all.length, open_issues: remaining.length, done_issues: done.length,
        overdue_open: remaining.filter((i) => i.due_date && i.due_date < asOf).length,
        unassigned_open: remaining.filter((i) => !i.assignee_id).length, avg_cycle_hours: done.length ? duration / 3600000 / done.length : null,
        by_category: counts("status_category"), by_priority: counts("priority"), by_type: counts("issue_type"),
        wip_violations: projectFor(key).workflow.statuses.filter((s) => s.wip_limit && statuses[s.key] > s.wip_limit).map((s) => s.key),
        sprint_velocity: structuredClone(velocity.get(key) ?? []),
      };
    },
    listIssues: async (_, filter) => listSampleIssues(details, sprints, today, filter),
    getIssue: async (_, key) => read(find(key)),
    createIssue: async (_, input) => read(addIssue(input)),
    updateIssue: async (_, key, { expected_version, add_logged_minutes = 0, ...patch }) => {
      const detail = find(key);
      const issue = detail.issue;
      checkVersion(issue, expected_version);
      const updated = { ...issue, ...patch, logged_minutes: issue.logged_minutes + add_logged_minutes, version: issue.version + 1, updated_at: now() };
      if ("fit_verification" in updated.custom_fields || ["change_study", "fit_review", "review_log"].some(field =>
        JSON.stringify(updated.custom_fields[field]) !== JSON.stringify(issue.custom_fields[field])) ||
        ((reviewedStudy(issue) || fitReview(issue)) &&
          (issue.title !== updated.title || issue.description !== updated.description || issue.issue_type !== updated.issue_type))) {
        throw new Error("The submitted revision and signed decisions are read-only.");
      }
      if (["support_log", "conversation"].some(k => JSON.stringify(issue.custom_fields[k]) !== JSON.stringify(updated.custom_fields[k]))) {
        throw new Error("Keep the original conversation and support history.");
      }
      checkPurchase(updated, followsPreset(projectFor(issue.project_key).workflow, "capex"), issue);
      if (patch.custom_fields) updated.custom_fields = structuredClone(patch.custom_fields);
      validate(updated);
      for (const field of Object.keys(patch) as (keyof IssueRecord)[]) {
        if (issue[field] !== updated[field]) activity(detail, "updated", field, issue[field], updated[field]);
      }
      if (add_logged_minutes) activity(detail, "updated", "logged_minutes", issue.logged_minutes, updated.logged_minutes);
      detail.issue = updated;
      return read(detail);
    },
    recordContact: async (_, key, request) => {
      const detail = find(key);
      const board = projectFor(detail.issue.project_key);
      if (board.archived || !followsPreset(board.workflow, "support")) throw new Error("Choose an open support ticket.");
      checkVersion(detail.issue, request.expected_version);
      recordContact(detail.issue, request, "You", now());
      activity(detail, "contact", request.action, null, request.next_at);
      return read(detail);
    },
    transitionIssue: async (_, key, request) => transition(find(key), request),
    addComment: async (_, key, comment) => addComment(find(key), comment.body, "You", comment.internal_only),
    addLink: async (_, key, { target }) => {
      const link = addLink(find(key), target);
      refreshActions();
      return structuredClone(link);
    },
    removeLink: async (_, key, id) => {
      const detail = find(key);
      const target = detail.links.find(link => link.id === id)?.target;
      if (!target) return { deleted: false };
      if (target.kind === "domain_entity" && target.entity_kind === "service_visit" &&
          supportLog(detail.issue).some(c => c.kind === "visit" && c.original === target.entity_id)) {
        throw new Error("Keep the original job with its return visit.");
      }
      if (target.kind === "domain_entity" && target.entity_kind === "part" && reviewedStudy(detail.issue)?.partId === target.entity_id) {
        throw new Error("The assembly link belongs to this change study.");
      }
      for (const d of details) d.links = d.links.filter((link) => link.id !== id);
      activity(detail, "unlinked");
      refreshActions();
      return { deleted: true };
    },
  };

  const names = new Set(["You"]);
  if (profile === "hardware_d2c" || profile === "enterprise_mfg") {
    addProject({ key: "ENG", name: "Engineering changes", workflow_preset: "engineering_quality" });
  } else if (profile === "local_service") {
    const project = addProject(seed.project as Omit<CreateProjectRequest, "company">);
    const date = (offset: number) => {
      const day = new Date(today);
      day.setUTCDate(day.getUTCDate() + (5 - day.getUTCDay() + 7) % 7 + offset);
      return day.toISOString().slice(0, 10);
    };
    seed.sprints.forEach((item, n) => {
      const sprint = addSprint(project.key, { ...item, start_date: date(n * 7 - 4), end_date: date(n * 7) });
      if (!n) Object.assign(sprint, { state: "active", started_at: now() });
    });
    for (const { status, sprint, comment, ...fields } of seed.issues) {
      const planned = sprint != null ? sprints[sprint] : undefined;
      const detail = addIssue({
        ...fields, labels: fields.labels.map((label) => label.toLowerCase()),
        project_key: project.key, sprint_id: planned?.id, due_date: planned?.end_date,
      } as CreateIssueRequest, status);
      if (fields.assignee_id) names.add(fields.assignee_id);
      if (comment) addComment(detail, comment, fields.assignee_id ?? "You");
    }
    for (const board of decisions) {
      const project = addProject(board.project as Omit<CreateProjectRequest, "company">);
      for (const entry of board.tickets) {
        const { steps: seedSteps, contact, ...ticket } = entry as Omit<CreateIssueRequest, "project_key"> & {
          steps: (Omit<TransitionIssueRequest, "expected_version"> & { by?: string })[];
          contact?: { action: ContactKind; note?: string; minutes: number; next_step: string };
        };
        const detail = addIssue({ ...ticket, project_key: project.key }, undefined, seedSteps[0]?.by);
        for (const { by, ...step } of seedSteps) {
          if (by) names.add(by);
          transition(detail, { ...step, expected_version: detail.issue.version }, by);
        }
        if (contact) recordContact(detail.issue, {
          action: contact.action, note: contact.note, next_step: contact.next_step,
          next_at: new Date(Date.now() + contact.minutes * 60000).toISOString(), expected_version: detail.issue.version,
        }, detail.issue.assignee_id ?? "You", now());
      }
    }
  }
  const members: TenantMemberDto[] = [...names].map((name) => ({
    user_id: name, display_name: name, email: "", is_active: true, roles: [],
    created_at: now(), allowed_companies: [company], allowed_plants: [],
  }));
  function recordReturn(ticket: string, original: string, visit_id: string, change:
    {status:"scheduled"; version:number} | {status:"completed"} | {status:"cancelled"; reason:string}) {
    const detail = find(ticket);
    const { issue } = detail;
    const last = lastReturn(issue);
    const pending = last?.status === "scheduled";
    if (change.status === "scheduled") {
      const project = projectFor(issue.project_key);
      if (project.archived || !followsPreset(project.workflow, "support") ||
          !["new","in_progress","waiting_on_customer"].includes(issue.status) || !detail.links.some(({target}) =>
            target.kind === "domain_entity" && target.entity_kind === "service_visit" && target.entity_id === original)) {
        throw new Error("Choose an open support ticket linked to this job.");
      }
      if (pending) throw new Error("A return is already scheduled. Open that visit to move it.");
      checkVersion(issue, change.version);
    } else if (!pending || last.original !== original || last.visit_id !== visit_id) {
      throw new Error("Open the scheduled return on this ticket.");
    }
    const note = change.status === "cancelled" ? change.reason.trim() : undefined;
    if (note != null && (!note || new TextEncoder().encode(note).length > 400)) {
      throw new Error("Give a short reason for cancelling.");
    }
    const action = {scheduled:"Scheduled",completed:"Completed",cancelled:"Cancelled"}[change.status] + " return visit";
    issue.updated_at = now();
    issue.version++;
    issue.custom_fields.support_log = [...supportLog(issue), {
      kind:"visit", action, status:change.status, visit_id, original, by:"You", actorId:"You", at:issue.updated_at, note,
    }];
    activity(detail, "contact", action);
    refreshActions();
  }
  /** Brings back engineering reviews of kept quotes, each once, and numbers the next review after them. */
  const restoreReviews = (project: IssueProject, restored: IssueDetail[]) => {
    const existing = projects.find(p => p.key === project.key);
    if (profile !== "hardware_d2c" || project.company !== company || !isReviewWorkflow(project.workflow)
        || existing && !isReviewWorkflow(existing.workflow)) return;
    const fresh = restored.filter((detail, index) => detail.issue.company === company && detail.issue.project_key === project.key
      && !details.some(entry => entry.issue.key === detail.issue.key)
      && restored.findIndex(other => other.issue.key === detail.issue.key) === index);
    if (!fresh.length) return;
    const target = existing ?? structuredClone(project);
    if (!existing) projects.push(target);
    target.next_issue_number = Math.max(target.next_issue_number, project.next_issue_number,
      ...fresh.map(detail => Number(detail.issue.key.split("-").at(-1)) + 1 || 0));
    details.push(...structuredClone(fresh));
    linkId = Math.max(linkId, ...fresh.flatMap(detail => detail.links.map(link => Number(link.id) || 0)));
    refreshActions();
  };
  return { issues, members, details, addProject, addIssue, addComment, recordReturn, restoreReviews };
}
