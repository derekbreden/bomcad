import type { FitVerification } from "../areas/issues/fitReview";
import { apiDownloadBinary, apiRequest, type OpenApiSchemas } from "./client";

export type BoardKind = "kanban" | "scrum";
export type StatusCategory = "todo" | "in_progress" | "done";
export type WorkflowPreset = "service" | "standard" | "engineering_quality" | "support" | "software" | "capex";
export type SprintState = "planned" | "active" | "completed";
export type IssueType = "epic" | "story" | "task" | "bug" | "subtask" | "change_request";
export type IssuePriority = "lowest" | "low" | "medium" | "high" | "highest";
export type IssueResolution =
  | "done"
  | "fixed"
  | "wont_do"
  | "duplicate"
  | "cannot_reproduce"
  | "superseded"
  | "approved"
  | "declined"
  | "limited_approval";
export type IssueRelation =
  | "blocks"
  | "is_blocked_by"
  | "relates_to"
  | "duplicates"
  | "duplicated_by"
  | "clones"
  | "causes"
  | "caused_by";
export type LinkedEntityKind =
  | "part"
  | "eco"
  | "ncr"
  | "capa"
  | "work_order"
  | "service_visit"
  | "sales_order"
  | "purchase_order"
  | "customer"
  | "drawing"
  | "cad_file"
  | "journal_entry"
  | "url";

export interface WorkflowStatus {
  key: string;
  name: string;
  category: StatusCategory;
  wip_limit?: number | null;
  is_initial?: boolean;
}

export interface WorkflowTransition {
  name: string;
  from: string[];
  to: string;
  require_resolution?: boolean;
  require_comment?: boolean;
  comment_internal_only?: boolean;
  human_only?: boolean;
  lead_only?: boolean;
  require_clear?: boolean;
  outcome?: IssueResolution | null;
}

export interface IssueWorkflow {
  statuses: WorkflowStatus[];
  transitions: WorkflowTransition[];
}

export interface IssueProject {
  key: string;
  name: string;
  description: string;
  company: string;
  board_kind: BoardKind;
  lead_id?: string | null;
  default_assignee_id?: string | null;
  workflow: IssueWorkflow;
  next_issue_number: number;
  archived: boolean;
  version: number;
  created_at: string;
  updated_at: string;
}

export interface IssueSprint {
  id: string;
  project_key: string;
  name: string;
  goal: string;
  state: SprintState;
  start_date?: string | null;
  end_date?: string | null;
  started_at?: string | null;
  completed_at?: string | null;
  created_at: string;
  updated_at: string;
}

export interface IssueRecord {
  id: string;
  key: string;
  project_key: string;
  company: string;
  issue_type: IssueType;
  title: string;
  description: string;
  status: string;
  status_category: StatusCategory;
  blocked_by: string[];
  priority: IssuePriority;
  resolution?: IssueResolution | null;
  assignee_id?: string | null;
  reporter_id: string;
  parent_key?: string | null;
  sprint_id?: string | null;
  story_points?: number | null;
  estimate_minutes?: number | null;
  logged_minutes: number;
  rank: number;
  labels: string[];
  components: string[];
  due_date?: string | null;
  custom_fields: Record<string, unknown>;
  version: number;
  created_at: string;
  updated_at: string;
  resolved_at?: string | null;
}

export interface IssueComment {
  id: string;
  issue_key: string;
  author_id: string;
  author_name: string;
  body: string;
  internal_only: boolean;
  created_at: string;
  updated_at: string;
}

export type IssueLinkTarget =
  | {
      kind: "issue";
      target_key: string;
      relation: IssueRelation;
    }
  | {
      kind: "domain_entity";
      entity_kind: LinkedEntityKind;
      entity_id: string;
      label?: string | null;
    };

export interface IssueLink {
  id: string;
  issue_key: string;
  target: IssueLinkTarget;
  created_by: string;
  created_at: string;
}

export interface IssueAttachmentMeta {
  id: string;
  issue_key: string;
  filename: string;
  content_type: string;
  size_bytes: number;
  sha256: string;
  uploaded_by: string;
  uploaded_by_name: string;
  created_at: string;
}

export interface IssueActivity {
  id: string;
  issue_key: string;
  actor_id: string;
  actor_name: string;
  action: string;
  field?: string | null;
  old_value?: string | null;
  new_value?: string | null;
  created_at: string;
}

export interface IssueDetail {
  issue: IssueRecord;
  comments: IssueComment[];
  links: IssueLink[];
  attachments: IssueAttachmentMeta[];
  children: IssueRecord[];
  activity: IssueActivity[];
  allowed_transitions: WorkflowTransition[];
}

export interface IssuePage {
  items: IssueRecord[];
  match_sources?: Record<string, "comment" | "attachment" | "link">;
  total: number;
  limit: number;
  offset: number;
}

export type ReleaseTicket = OpenApiSchemas["ReleaseTicket"];
export type ReleaseReview = OpenApiSchemas["ReleaseReview"];
export type ReleaseDecision = OpenApiSchemas["ReleaseDecision"];
export type PurchaseBudget = OpenApiSchemas["PurchaseBudget"];
export type AdjustPurchaseBudgetRequest = OpenApiSchemas["AdjustPurchaseBudgetRequest"];
export type BudgetEntry = OpenApiSchemas["BudgetEntry"];
export type ReleaseDelivery = OpenApiSchemas["ReleaseDelivery"];
export type ReleaseFollowUps = OpenApiSchemas["ReleaseFollowUps"];
export type RecordDeploymentRequest = OpenApiSchemas["RecordDeploymentRequest"];
export type RecordReplyRequest = OpenApiSchemas["RecordReplyRequest"];
export type ReportFollowUp = OpenApiSchemas["ReportFollowUp"];
export type DecideReleaseRequest = OpenApiSchemas["DecideReleaseRequest"];

export interface BoardColumn {
  status: WorkflowStatus;
  wip_exceeded: boolean;
  issues: IssueRecord[];
}

export interface BoardView {
  project: IssueProject;
  active_sprint?: IssueSprint | null;
  planned_sprints: IssueSprint[];
  columns: BoardColumn[];
  backlog_count: number;
  total_story_points: number;
}

export interface SprintCompletionReport {
  sprint: IssueSprint;
  completed_issues: number;
  completed_points: number;
  rolled_over_issues: number;
  rolled_over_points: number;
  rolled_over_keys: string[];
  rollover_sprint_id?: string | null;
}

export interface SprintVelocityEntry {
  sprint_id: string;
  sprint_name: string;
  completed_at: string;
  completed_issues: number;
  completed_points: number;
  rolled_over_issues: number;
  rolled_over_points: number;
}

export interface ProjectMetrics {
  project_key: string;
  total_issues: number;
  open_issues: number;
  done_issues: number;
  unassigned_open: number;
  overdue_open: number;
  by_category: Record<string, number>;
  by_priority: Record<string, number>;
  by_type: Record<string, number>;
  wip_violations: string[];
  avg_cycle_hours?: number | null;
  sprint_velocity: SprintVelocityEntry[];
}

export interface CreateProjectRequest {
  key: string;
  name: string;
  description?: string;
  company: string;
  board_kind?: BoardKind;
  lead_id?: string | null;
  default_assignee_id?: string | null;
  workflow_preset?: WorkflowPreset;
  workflow?: IssueWorkflow;
}

export interface UpdateProjectRequest {
  expected_version: number;
  name?: string;
  description?: string;
  board_kind?: BoardKind;
  lead_id?: string | null;
  default_assignee_id?: string | null;
  workflow?: IssueWorkflow;
  archived?: boolean;
}

export interface CreateSprintRequest {
  name: string;
  goal?: string;
  start_date?: string | null;
  end_date?: string | null;
}

export interface CompleteSprintRequest {
  rollover_sprint_id?: string | null;
}

export interface CreateIssueRequest {
  project_key: string;
  issue_type?: IssueType;
  title: string;
  description?: string;
  priority?: IssuePriority;
  assignee_id?: string | null;
  parent_key?: string | null;
  sprint_id?: string | null;
  story_points?: number | null;
  estimate_minutes?: number | null;
  labels?: string[];
  components?: string[];
  due_date?: string | null;
  custom_fields?: Record<string, unknown>;
  initial_links?: IssueLinkTarget[];
}

export interface UpdateIssueRequest {
  expected_version: number;
  issue_type?: IssueType;
  title?: string;
  description?: string;
  priority?: IssuePriority;
  assignee_id?: string | null;
  parent_key?: string | null;
  sprint_id?: string | null;
  story_points?: number | null;
  estimate_minutes?: number | null;
  add_logged_minutes?: number;
  rank?: number;
  labels?: string[];
  components?: string[];
  due_date?: string | null;
  custom_fields?: Record<string, unknown>;
}

export type RecordContactRequest = OpenApiSchemas["RecordContactRequest"];

export interface TransitionIssueRequest {
  expected_version: number;
  action: string;
  resolution?: IssueResolution | null;
  comment?: string | null;
  budget_available_cents?: number | null;
  fit_verification?: FitVerification | null;
}

export interface AddCommentRequest {
  body: string;
  internal_only?: boolean;
}

export interface AddLinkRequest {
  target: IssueLinkTarget;
}

export interface AddAttachmentRequest {
  filename: string;
  content_type?: string;
  content_base64: string;
}

export interface IssueFilterParams {
  project_key?: string;
  status?: string;
  status_category?: StatusCategory;
  issue_type?: IssueType;
  priority?: IssuePriority;
  assignee_id?: string;
  unassigned_only?: boolean;
  reporter_id?: string;
  sprint_id?: string;
  backlog_only?: boolean;
  parent_key?: string;
  label?: string;
  component?: string;
  linked_entity_kind?: LinkedEntityKind;
  linked_entity_id?: string;
  overdue_only?: boolean;
  as_of?: string;
  text?: string;
  query?: string;
  limit?: number;
  offset?: number;
}

const enc = (value: string) => encodeURIComponent(value);

export const issuesApi = {
  listProjects: (tenant: string, includeArchived = false) =>
    apiRequest<IssueProject[]>(`/tenants/${enc(tenant)}/issues/projects`, {
      query: includeArchived ? { include_archived: true } : undefined,
    }),

  createProject: (tenant: string, body: CreateProjectRequest) =>
    apiRequest<IssueProject>(`/tenants/${enc(tenant)}/issues/projects`, {
      method: "POST",
      body,
    }),

  getProject: (tenant: string, projectKey: string) =>
    apiRequest<IssueProject>(`/tenants/${enc(tenant)}/issues/projects/${enc(projectKey)}`),

  updateProject: (tenant: string, projectKey: string, body: UpdateProjectRequest) =>
    apiRequest<IssueProject>(`/tenants/${enc(tenant)}/issues/projects/${enc(projectKey)}`, {
      method: "PATCH",
      body,
    }),

  getBoard: (tenant: string, projectKey: string, sprintId?: string) =>
    apiRequest<BoardView>(`/tenants/${enc(tenant)}/issues/projects/${enc(projectKey)}/board`, {
      query: sprintId ? { sprint_id: sprintId } : undefined,
    }),

  getMetrics: (tenant: string, projectKey: string, asOf?: string) =>
    apiRequest<ProjectMetrics>(
      `/tenants/${enc(tenant)}/issues/projects/${enc(projectKey)}/metrics`,
      { query: { as_of: asOf } },
    ),

  listSprints: (tenant: string, projectKey: string) =>
    apiRequest<IssueSprint[]>(
      `/tenants/${enc(tenant)}/issues/projects/${enc(projectKey)}/sprints`,
    ),

  createSprint: (tenant: string, projectKey: string, body: CreateSprintRequest) =>
    apiRequest<IssueSprint>(
      `/tenants/${enc(tenant)}/issues/projects/${enc(projectKey)}/sprints`,
      { method: "POST", body },
    ),

  startSprint: (tenant: string, projectKey: string, sprintId: string) =>
    apiRequest<IssueSprint>(
      `/tenants/${enc(tenant)}/issues/projects/${enc(projectKey)}/sprints/${enc(sprintId)}/start`,
      { method: "POST", body: {} },
    ),

  releaseReview: (tenant: string, project: string, sprint: string) =>
    apiRequest<ReleaseReview>(`/tenants/${enc(tenant)}/issues/projects/${enc(project)}/sprints/${enc(sprint)}/release`),

  purchaseBudgets: (tenant: string, project: string) =>
    apiRequest<PurchaseBudget[]>(`/tenants/${enc(tenant)}/issues/projects/${enc(project)}/budgets`),

  adjustPurchaseBudget: (tenant: string, project: string, body: AdjustPurchaseBudgetRequest) =>
    apiRequest<PurchaseBudget[]>(`/tenants/${enc(tenant)}/issues/projects/${enc(project)}/budgets`, { method: "POST", body }),

  releaseFollowUps: (tenant: string, project: string) =>
    apiRequest<ReleaseFollowUps[]>(`/tenants/${enc(tenant)}/issues/projects/${enc(project)}/follow-ups`),

  recordDeployment: (tenant: string, project: string, sprint: string, body: RecordDeploymentRequest) =>
    apiRequest<ReleaseReview>(`/tenants/${enc(tenant)}/issues/projects/${enc(project)}/sprints/${enc(sprint)}/release/deployments`,
      { method: "POST", body }),

  recordReleaseReply: (tenant: string, project: string, sprint: string, body: RecordReplyRequest) =>
    apiRequest<ReleaseReview>(`/tenants/${enc(tenant)}/issues/projects/${enc(project)}/sprints/${enc(sprint)}/release/replies`,
      { method: "POST", body }),

  decideRelease: (tenant: string, project: string, sprint: string, body: DecideReleaseRequest) =>
    apiRequest<ReleaseReview>(`/tenants/${enc(tenant)}/issues/projects/${enc(project)}/sprints/${enc(sprint)}/release`,
      { method: "POST", body }),

  completeSprint: (
    tenant: string,
    projectKey: string,
    sprintId: string,
    body: CompleteSprintRequest = {},
  ) =>
    apiRequest<SprintCompletionReport>(
      `/tenants/${enc(tenant)}/issues/projects/${enc(projectKey)}/sprints/${enc(sprintId)}/complete`,
      { method: "POST", body },
    ),

  listIssues: (tenant: string, filter: IssueFilterParams = {}) =>
    apiRequest<IssuePage>(`/tenants/${enc(tenant)}/issues`, {
      query: {
        project_key: filter.project_key,
        status: filter.status,
        status_category: filter.status_category,
        issue_type: filter.issue_type,
        priority: filter.priority,
        assignee_id: filter.assignee_id,
        unassigned_only: filter.unassigned_only ? true : undefined,
        reporter_id: filter.reporter_id,
        sprint_id: filter.sprint_id,
        backlog_only: filter.backlog_only ? true : undefined,
        parent_key: filter.parent_key,
        label: filter.label,
        component: filter.component,
        linked_entity_kind: filter.linked_entity_kind,
        linked_entity_id: filter.linked_entity_id,
        overdue_only: filter.overdue_only ? true : undefined,
        as_of: filter.as_of,
        text: filter.text,
        query: filter.query,
        limit: filter.limit,
        offset: filter.offset,
      },
    }),

  createIssue: (tenant: string, body: CreateIssueRequest) =>
    apiRequest<IssueDetail>(`/tenants/${enc(tenant)}/issues`, {
      method: "POST",
      body,
    }),

  getIssue: (tenant: string, issueKey: string) =>
    apiRequest<IssueDetail>(`/tenants/${enc(tenant)}/issues/${enc(issueKey)}`),

  updateIssue: (tenant: string, issueKey: string, body: UpdateIssueRequest) =>
    apiRequest<IssueDetail>(`/tenants/${enc(tenant)}/issues/${enc(issueKey)}`, {
      method: "PATCH",
      body,
    }),

  transitionIssue: (tenant: string, issueKey: string, body: TransitionIssueRequest) =>
    apiRequest<IssueDetail>(`/tenants/${enc(tenant)}/issues/${enc(issueKey)}/transition`, {
      method: "POST",
      body,
    }),

  recordContact: (tenant: string, issueKey: string, body: RecordContactRequest) =>
    apiRequest<IssueDetail>(`/tenants/${enc(tenant)}/issues/${enc(issueKey)}/contacts`, { method: "POST", body }),

  addComment: (tenant: string, issueKey: string, body: AddCommentRequest) =>
    apiRequest<IssueComment>(`/tenants/${enc(tenant)}/issues/${enc(issueKey)}/comments`, {
      method: "POST",
      body,
    }),

  addLink: (tenant: string, issueKey: string, body: AddLinkRequest) =>
    apiRequest<IssueLink>(`/tenants/${enc(tenant)}/issues/${enc(issueKey)}/links`, {
      method: "POST",
      body,
    }),

  removeLink: (tenant: string, issueKey: string, linkId: string) =>
    apiRequest<{ deleted: boolean }>(
      `/tenants/${enc(tenant)}/issues/${enc(issueKey)}/links/${enc(linkId)}`,
      { method: "DELETE" },
    ),

  addAttachment: (tenant: string, issueKey: string, body: AddAttachmentRequest) =>
    apiRequest<IssueAttachmentMeta>(
      `/tenants/${enc(tenant)}/issues/${enc(issueKey)}/attachments`,
      { method: "POST", body },
    ),

  downloadAttachment: (tenant: string, issueKey: string, attachmentId: string) =>
    apiDownloadBinary(
      `/tenants/${enc(tenant)}/issues/${enc(issueKey)}/attachments/${enc(attachmentId)}`,
      { accept: "*/*" },
    ),

  deleteAttachment: (tenant: string, issueKey: string, attachmentId: string) =>
    apiRequest<{ deleted: boolean }>(
      `/tenants/${enc(tenant)}/issues/${enc(issueKey)}/attachments/${enc(attachmentId)}`,
      { method: "DELETE" },
    ),
};
