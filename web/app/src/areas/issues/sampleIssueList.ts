import type { IssueDetail, IssueFilterParams, IssuePage, IssueRecord, IssueSprint } from "../../api/issuesClient";
import { purchase, signedSteps } from "./purchase";
import { PRIORITY_OPTIONS } from "./issueLabels";

function searchSource({ issue, comments, attachments, links }: IssueDetail, text: string) {
  const has = (value: string) => value.toLowerCase().includes(text);
  if (has([issue.key, issue.title, issue.description, ...issue.labels, ...issue.components].join(" "))) return "ticket";
  const offer = purchase(issue);
  if (offer && [offer, ...signedSteps(issue).filter(e => e.action === "Submit request").map(e => e.offer)]
    .some(o => [o.supplier, o.quote, o.account, o.terms].some(has))) return "ticket";
  if (attachments.some((file) => has(file.filename))) return "attachment";
  if (comments.some((comment) => has(comment.body))) return "comment";
  if (links.some(({ target }) => target.kind === "domain_entity" &&
    (has(target.entity_id) || has(target.label ?? "")))) return "link";
}

function linked({ links }: IssueDetail, kind?: string, id?: string) {
  return links.some(({ target }) => target.kind === "domain_entity" &&
    (!kind || target.entity_kind === kind) && (!id || target.entity_id === id));
}

function matches(detail: IssueDetail, f: IssueFilterParams, today: string) {
  const i = detail.issue;
  return (!f.project_key || i.project_key === f.project_key) && (!f.issue_type || i.issue_type === f.issue_type)
    && (!f.priority || i.priority === f.priority) && (!f.status || i.status === f.status)
    && (!f.status_category || i.status_category === f.status_category)
    && (!f.assignee_id || i.assignee_id === f.assignee_id) && (!f.unassigned_only || !i.assignee_id)
    && (!f.overdue_only || i.status_category !== "done" && i.due_date && i.due_date < today)
    && (!f.sprint_id || i.sprint_id === f.sprint_id) && (!f.backlog_only || !i.sprint_id)
    && (!f.label || i.labels.includes(f.label)) && (!f.component || i.components.includes(f.component))
    && (!f.parent_key || i.parent_key === f.parent_key) && (!f.reporter_id || i.reporter_id === f.reporter_id)
    && (!f.linked_entity_kind && !f.linked_entity_id || linked(detail, f.linked_entity_kind, f.linked_entity_id));
}

const rank = (priority: string) => PRIORITY_OPTIONS.findIndex((option) => option === priority);

function condition(raw: string, sprints: IssueSprint[]) {
  const clause = raw.match(/^(\w+)\s*(=|!=|>=|<=|~)\s*(?:"((?:[^"\\]|\\.)+)"|'((?:[^'\\]|\\.)+)'|(\S+))$/);
  if (!clause) throw new Error("Check the query syntax or choose a filter.");
  const field = clause[1].toLowerCase();
  const op = clause[2];
  const value = clause[5] ?? (clause[3] ?? clause[4]).replace(/\\(.)/g, "$1");
  const match = value.toLowerCase();
  const checks: Record<string, (d: IssueDetail) => boolean> = {
    project: ({ issue }) => issue.project_key === value.toUpperCase(),
    type: ({ issue }) => issue.issue_type === match,
    status: ({ issue }) => issue.status === match,
    blocked: ({ issue }) => Boolean(issue.blocked_by.length) === (match === "true"),
    category: ({ issue }) => issue.status_category === match,
    priority: ({ issue }) => op === ">=" ? rank(issue.priority) <= rank(match) : op === "<=" ? rank(issue.priority) >= rank(match) : issue.priority === match,
    assignee: ({ issue }) => (issue.assignee_id?.toLowerCase() ?? "empty") === (match === "unassigned" ? "empty" : match),
    sprint: ({ issue }) => match === "backlog" || match === "empty"
      ? !issue.sprint_id
      : sprints.some((s) => s.project_key === issue.project_key && s.id === issue.sprint_id &&
          (s.id === value || s.name.toLowerCase() === match)),
    label: ({ issue }) => issue.labels.includes(value),
    component: ({ issue }) => issue.components.includes(value),
    reporter: ({ issue }) => issue.reporter_id === value,
    parent: ({ issue }) => issue.parent_key === value.toUpperCase(),
    linked_entity: (d) => linked(d, ...value.split(":", 2)),
    text: (d) => !!searchSource(d, match),
  };
  checks.status_category = checks.category;
  checks.issue_type = checks.type;
  if (!Object.hasOwn(checks, field) || (field === "blocked" && !["true", "false"].includes(match)) || ((op === ">=" || op === "<=") && field !== "priority")
    || (op === "~" && field !== "text") || (field === "priority" && rank(match) < 0)) {
    throw new Error("Choose a filter or try one of the query examples.");
  }
  return (item: IssueDetail) => checks[field](item) !== (op === "!=");
}

function sorter(term: string) {
  const order = term.trim().match(/^(priority|rank|created(?:_at)?|updated(?:_at)?|due(?:_date)?|key)(?:\s+(asc|desc))?$/i);
  if (!order) throw new Error("Sort by priority, rank, created, updated, due or key.");
  const by = order[1].toLowerCase().split("_")[0];
  const direction = order[2]?.toLowerCase() === "desc" ? -1 : 1;
  const compare = (a: IssueRecord, b: IssueRecord) => {
    switch (by) {
      case "priority": return rank(b.priority) - rank(a.priority);
      case "rank": return a.rank - b.rank;
      case "created": return a.created_at.localeCompare(b.created_at);
      case "updated": return a.updated_at.localeCompare(b.updated_at);
      case "due": return (a.due_date ?? "").localeCompare(b.due_date ?? "");
      default: return a.key.localeCompare(b.key);
    }
  };
  return (a: IssueRecord, b: IssueRecord) => direction * compare(a, b);
}

function parseQuery(query: string, sprints: IssueSprint[]) {
  const checks: Array<(ticket: IssueDetail) => boolean> = [];
  let start = 0;
  for (const token of query.matchAll(/"(?:[^"\\]|\\.)*"|'(?:[^'\\]|\\.)*'|(\s+AND\s+)|(\bORDER\s+BY\s+)/gi)) {
    if (!token[1] && !token[2]) continue;
    const term = query.slice(start, token.index).trim();
    if (term) checks.push(condition(term, sprints));
    start = token.index + token[0].length;
    if (token[2]) return { checks, order: query.slice(start) };
  }
  if (query) checks.push(condition(query.slice(start).trim(), sprints));
  return { checks, order: "" };
}

export function listSampleIssues(details: IssueDetail[], sprints: IssueSprint[], today: string, filter: IssueFilterParams = {}) {
  const { query = "", offset = 0, limit = 100 } = filter;
  const { checks, order } = parseQuery(query.trim(), sprints);
  const text = filter.text?.trim().toLowerCase();
  const sources: NonNullable<IssuePage["match_sources"]> = {};
  const items = details.filter((detail) => {
    if (!matches(detail, filter, filter.as_of ?? today) || !checks.every((test) => test(detail))) return false;
    if (!text) return true;
    const source = searchSource(detail, text);
    if (!source) return false;
    if (source !== "ticket") sources[detail.issue.key] = source;
    return true;
  }).map((d) => d.issue);
  if (order) {
    const sorters = order.split(",").map(sorter);
    items.sort((a, b) => sorters.reduce((result, compare) => result || compare(a, b), 0));
  } else if (text) {
    const score = (i: IssueRecord) => i.key.toLowerCase() === text ? 2 : i.title.toLowerCase().includes(text) ? 1 : 0;
    items.sort((a, b) => score(b) - score(a));
  }
  const page = items.slice(offset, offset + limit);
  const match_sources = Object.fromEntries(page.filter((i) => sources[i.key]).map((i) => [i.key, sources[i.key]]));
  return structuredClone({ total: items.length, limit, offset, items: page, match_sources });
}
