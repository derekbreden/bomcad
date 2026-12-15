import { visitDates } from "./visitDates";
import type { CreateIssueRequest, IssueComment, IssueDetail, IssueProject, IssueWorkflow, issuesApi } from "../../api/issuesClient";
import { todayIsoDate } from "../../lib/format";
import { sampleCompanies } from "../../lib/studios";
import type { LiveServiceCustomer } from "../books/components/ServiceCrmPanel";
import type { ScheduleInput } from "./ScheduleVisit";
import type { Job } from "./work";
import seed from "../../../../../crates/samples/src/service_board.json";

const workflow: IssueWorkflow = {
  statuses: [
    { key: "open", name: "Open", category: "todo", is_initial: true },
    { key: "in_progress", name: "In progress", category: "in_progress" },
    { key: "resolved", name: "Resolved", category: "done" },
  ],
  transitions: [
    { name: "Start work", from: ["open"], to: "in_progress" },
    { name: "Resolve issue", from: ["open", "in_progress"], to: "resolved", require_resolution: true },
    { name: "Reopen", from: ["resolved"], to: "open" },
  ],
};

type BoardActions = Pick<typeof issuesApi,
  "listProjects" | "createProject" | "getBoard" | "createIssue" | "getIssue" | "transitionIssue" | "addComment"
>;

export function browserWork() {
  const jobs: Job[] = [];
  const projects: IssueProject[] = [];
  const details: IssueDetail[] = [];
  const today = todayIsoDate();
  const now = () => new Date().toISOString();
  const company = sampleCompanies.local_service.code;
  const addProject = ({ key, name, description = "" }: Pick<IssueProject, "key" | "name"> & { description?: string }) => {
    if (projects.some((p) => p.key === key)) throw new Error("That project key is already in use.");
    const project: IssueProject = {
      key, name, description, company, workflow, board_kind: "kanban", next_issue_number: 1,
      version: 1, archived: false, created_at: now(), updated_at: now(),
    };
    projects.push(project);
    return project;
  };
  const setStatus = (detail: IssueDetail, key: string) => {
    const status = workflow.statuses.find((entry) => entry.key === key)!;
    Object.assign(detail.issue, { status: key, status_category: status.category, updated_at: now() });
    detail.allowed_transitions = workflow.transitions.filter((tr) => tr.from.includes(key));
  };
  const addIssue = (input: CreateIssueRequest, status = "open") => {
    const project = projects.find((p) => p.key === input.project_key)!;
    const title = input.title.trim();
    if (!title) throw new Error("Give the issue a title.");
    const key = project.key + "-" + project.next_issue_number++;
    const detail: IssueDetail = {
      issue: {
        key, id: key, project_key: project.key, company, title, description: input.description ?? "",
        priority: input.priority ?? "medium", issue_type: input.issue_type ?? "task", status, status_category: "todo",
        reporter_id: "sample", due_date: input.due_date, logged_minutes: 0, rank: details.length, labels: [],
        components: [], custom_fields: {}, version: 1, created_at: now(), updated_at: now(),
      },
      links: (input.initial_links ?? []).map((target, n) => ({
        id: key + "-" + n, issue_key: key, target, created_by: "sample", created_at: now(),
      })),
      activity: [], comments: [], attachments: [], children: [], allowed_transitions: [],
    };
    setStatus(detail, status);
    details.push(detail);
    return detail;
  };
  const addComment = (detail: IssueDetail, body: string, author: string, internal = false) => {
    const comment: IssueComment = {
      id: String(detail.comments.length + 1), issue_key: detail.issue.key, author_id: author, author_name: author,
      body, internal_only: internal, created_at: now(), updated_at: now(),
    };
    detail.comments.push(comment);
    return comment;
  };
  const find = (key: string) => details.find((d) => d.issue.key === key)!;
  const issues: BoardActions = {
    listProjects: async () => structuredClone(projects),
    createProject: async (_, input) => structuredClone(addProject(input)),
    getBoard: async (_, key) => structuredClone({
      project: projects.find((p) => p.key === key)!, planned_sprints: [], backlog_count: 0, total_story_points: 0,
      columns: workflow.statuses.map((status) => ({
        status, wip_exceeded: false,
        issues: details.map((d) => d.issue).filter((issue) => issue.project_key === key && issue.status === status.key),
      })),
    }),
    getIssue: async (_, key) => structuredClone(find(key)),
    createIssue: async (_, input) => structuredClone(addIssue(input)),
    transitionIssue: async (_, key, { to_status }) => {
      const detail = find(key);
      if (!detail.allowed_transitions.some((tr) => tr.to === to_status)) throw new Error("Choose an available status.");
      setStatus(detail, to_status);
      detail.issue.version++;
      return structuredClone(detail);
    },
    addComment: async (_, key, comment) => addComment(find(key), comment.body, "You", comment.internal_only),
  };

  const customers = new Map<string, LiveServiceCustomer>();
  const checkSlot = (job: Job, date: string) => {
    const { crew_id, appointment, route_id } = job.visit;
    const match = jobs.find(({ visit }) => visit.status === "scheduled" && visit.visit_date === date &&
      visit.appointment?.start_time === appointment?.start_time &&
      (visit.route_id === route_id || (appointment?.start_time && crew_id && crew_id.toLowerCase() === visit.crew_id?.toLowerCase())));
    if (match) throw new Error(`Job ${match.visit.visit_id} already occupies that slot on ${date}. Choose another time or crew.`);
  };
  const move = (ids: string[], from: string, to: string) => {
    const selected = jobs.filter(job => ids.includes(job.visit.visit_id));
    if (from === to || !ids.length || selected.length !== ids.length ||
        selected.some(({ visit }) => visit.status !== "scheduled" || visit.visit_date !== from)) {
      throw new Error("Choose scheduled visits and a different date.");
    }
    selected.forEach(job => checkSlot(job, to));
    selected.forEach(job => { job.visit.visit_date = to; });
  };
  const schedule = (input: ScheduleInput) => {
    const previous = jobs.find((job) => job.visit.route_id === input.route_id);
    const id = String(jobs.length + 101);
    const customerId = previous?.visit.customer_id ?? input.customer_id ?? "CUST-" + id;
    const propertyId = previous?.visit.property_id ?? input.property_id ?? "SITE-" + id;
    const customer = customers.get(customerId) ?? {
      customer_id: customerId, name: input.customer!,
      properties: [{ property_id: propertyId, label: input.location || input.customer! }],
    };
    const name = previous?.name ?? input.name!;
    const price = previous?.subtotal ?? Number(input.price).toFixed(2);
    if (!name || !customer.name || !Number.isFinite(Number(price)) || Number(price) <= 0) throw new Error("Enter the job, customer and agreed price.");
    const job: Job = {
      visit: {
        visit_id: id, route_id: input.route_id ?? "JOB-" + id, customer_id: customerId, property_id: propertyId,
        visit_date: input.visit_date, status: "scheduled", notes: input.notes, crew_id: input.crew_id, duration_minutes: 0,
        appointment: { project_key: input.project_key, start_time: input.start_time },
      },
      name, customer: customer.name, location: customer.properties[0].label, currency: "USD", terms_days: 15,
      lines: [{ description: name, quantity: "1", unit_price: price, amount: price }], issues: [],
      subtotal: price, tax_amount: "0", total: price,
    };
    const dates = visitDates(input.visit_date, input.repeat);
    dates.forEach(date => checkSlot(job, date));
    customers.set(customerId, customer);
    for (const visit_date of dates) {
      jobs.push({ ...job, visit: { ...job.visit, visit_date, visit_id: String(jobs.length + 101) } });
    }
    return structuredClone(job.visit);
  };
  const linked = (id: string) => details.filter((d) => d.links.some(({ target }) =>
    target.kind === "domain_entity" && target.entity_kind === "service_visit" && target.entity_id === id,
  ));
  const project = addProject(seed.project);
  const visit = schedule({
    source: "job", ...seed.visit, crew_id: seed.visit.crew, project_key: project.key, visit_date: today,
  });
  const blocker = addIssue({
    project_key: project.key, ...seed.blocker, priority: "high", due_date: today,
    initial_links: [{ kind: "domain_entity", entity_kind: "service_visit", entity_id: visit.visit_id, label: seed.visit.name }],
  });
  addComment(blocker, seed.blocker.reply, seed.blocker.contact);
  for (const item of seed.issues) addIssue({ ...item, project_key: project.key }, item.status);
  for (const [n, entry] of [
    { name: "Weekly Residential Mow & Edge", customer: "Marcus & Elena Henderson", location: "418 Maple Creek Dr", price: "75" },
    { name: "Weekly Commercial Grounds Maintenance", customer: "Oakridge Dental Plaza", location: "1250 Commerce Pkwy", price: "220" },
  ].entries()) {
    const date = new Date(today);
    date.setUTCDate(date.getUTCDate() + n + 1);
    schedule({ ...entry, source: "job", crew_id: "North crew", project_key: project.key,
      start_time: (10 + n) + ":30:00", visit_date: date.toISOString().slice(0, 10) });
  }

  return {
    issues, schedule, move,
    customers: () => structuredClone([...customers.values()]),
    jobs: () => structuredClone(jobs.map((job) => ({
      ...job, issues: linked(job.visit.visit_id).map(({ issue, comments }) => ({
        key: issue.key, title: issue.title, description: issue.description, open: issue.status_category !== "done",
        note: comments.filter((c) => !c.internal_only).at(-1)?.body,
      })),
    })).sort(({ visit: a }, { visit: b }) =>
      Number(a.status !== "scheduled") - Number(b.status !== "scheduled") ||
      (a.status === "scheduled" ? 1 : -1) * a.visit_date.localeCompare(b.visit_date) ||
      (a.appointment?.start_time ?? "24:00").localeCompare(b.appointment?.start_time ?? "24:00"))),
    complete: (id: string) => {
      if (linked(id).some(({ issue }) => issue.status_category !== "done")) throw new Error("Resolve the open issues before completing this visit.");
      jobs.find((j) => j.visit.visit_id === id)!.visit.status = "completed";
    },
  };
}
