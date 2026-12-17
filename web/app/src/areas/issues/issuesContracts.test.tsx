import React, { useEffect, useState } from "react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { AppStateProvider, useAppState } from "../../state/AppStateContext";
import { ToastStack } from "../../components/ToastStack";
import { CommandPalette } from "../../components/CommandPalette";
import { todayIsoDate } from "../../lib/format";
import type { AuthMeResponse } from "../../api/client";
import type {
  BoardView,
  CreateIssueRequest,
  DecideReleaseRequest,
  IssueDetail,
  IssueProject,
  IssueRecord,
  IssueSprint,
  ProjectMetrics,
  RecordDeploymentRequest,
  RecordReplyRequest,
  TransitionIssueRequest,
} from "../../api/issuesClient";
import { READ_ONLY_CAPABILITIES, type TenantMemberDto, type TenantSummary } from "../../types/domain";
import { JobsView } from "./JobsView";
import { browserWork } from "./sampleWork";
import { IssuesView } from "./IssuesView";
import { issueLink } from "./ticketAddress";
import { resolveRouteTarget } from "../../lib/routing";

interface CapturedRequest {
  method: string;
  path: string;
  search: string;
  body: unknown;
}

const TENANT = "acme-hydraulics";
const ELENA_ID = "0195f1a2-7b4c-7000-8000-000000000001";
const MARCUS_ID = "0195f1a2-7b4c-7000-8000-000000000002";

const MEMBERS: TenantMemberDto[] = [
  { user_id: ELENA_ID, email: "elena@acme.test", display_name: "Elena Vance", is_active: true, created_at: "2026-01-01T00:00:00Z", roles: ["admin"], allowed_companies: ["US01"], allowed_plants: ["1010"] },
  { user_id: MARCUS_ID, email: "marcus@acme.test", display_name: "Marcus Reed", is_active: true, created_at: "2026-01-01T00:00:00Z", roles: ["engineer"], allowed_companies: ["US01"], allowed_plants: ["1010"] },
];

const PROJECT_ENG: IssueProject = {
  key: "ENG",
  name: "Hydraulics Engineering",
  description: "Manifold and valve engineering",
  company: "US01",
  board_kind: "scrum",
  lead_id: ELENA_ID,
  default_assignee_id: null,
  workflow: {
    statuses: [
      { key: "todo", name: "To Do", category: "todo", is_initial: true },
      { key: "in_progress", name: "In Progress", category: "in_progress", wip_limit: 1 },
      { key: "done", name: "Done", category: "done" },
    ],
    transitions: [
      { name: "Start", from: ["todo"], to: "in_progress" },
      { name: "Resolve", from: ["in_progress"], to: "done", require_resolution: true, require_comment: true },
    ],
  },
  next_issue_number: 3,
  archived: false,
  version: 1,
  created_at: "2026-06-01T00:00:00Z",
  updated_at: "2026-06-01T00:00:00Z",
};

const SPRINT_1: IssueSprint = {
  id: "0195f1a2-7b4c-7000-8000-100000000001",
  project_key: "ENG",
  name: "Sprint 1",
  goal: "Ship manifold rev B",
  state: "planned",
  start_date: "2026-06-01",
  end_date: "2026-06-14",
  created_at: "2026-06-01T00:00:00Z",
  updated_at: "2026-06-01T00:00:00Z",
};

const SPRINT_2: IssueSprint = {
  id: "0195f1a2-7b4c-7000-8000-100000000002",
  project_key: "ENG",
  name: "Sprint 2",
  goal: "Qualification builds",
  state: "planned",
  start_date: "2026-06-15",
  end_date: "2026-06-28",
  created_at: "2026-06-02T00:00:00Z",
  updated_at: "2026-06-02T00:00:00Z",
};

function makeIssue(overrides: Partial<IssueRecord> & Pick<IssueRecord, "key" | "title">): IssueRecord {
  return {
    id: `id-${overrides.key}`,
    blocked_by: [],
    project_key: "ENG",
    company: "US01",
    issue_type: "bug",
    description: "Valve seat leakage above 3000 psi",
    status: "in_progress",
    status_category: "in_progress",
    priority: "high",
    resolution: null,
    assignee_id: ELENA_ID,
    reporter_id: MARCUS_ID,
    parent_key: null,
    sprint_id: SPRINT_1.id,
    story_points: 5,
    estimate_minutes: 240,
    logged_minutes: 60,
    rank: 100,
    labels: ["hydraulics"],
    components: [],
    due_date: "2026-06-12",
    custom_fields: {},
    version: 3,
    created_at: "2026-06-01T09:00:00Z",
    updated_at: "2026-06-02T10:00:00Z",
    resolved_at: null,
    ...overrides,
  };
}

function jsonResp(data: unknown, status = 200) {
  return new Response(JSON.stringify({ ok: true, data }), {
    status,
    headers: { "Content-Type": "application/json" },
  });
}

function LiveIssuesBoot({ authSession, children }: { authSession?: AuthMeResponse; children: React.ReactNode }) {
  const { setTenants, setActiveTenant, setIsLiveServerConnected, setAuthUser, hydrateAuthSession } = useAppState();
  const [ready, setReady] = useState(false);

  useEffect(() => {
    const tenants: TenantSummary[] = [{
      slug: TENANT,
      legal_name: "Acme Hydraulics",
      business_profile: "cnc_job_shop",
      schema_version: 2,
      last_seq: 10,
      event_count: 10,
      companies: ["US01"],
      wal_mode: true,
      reader_pool_size: 4,
    }];
    setTenants(tenants);
    setActiveTenant(TENANT);
    setIsLiveServerConnected(true);
    if (authSession) hydrateAuthSession(authSession);
    else setAuthUser({ email: "elena@acme.test", display_name: "Elena Vance" });
    setReady(true);
  }, [authSession, hydrateAuthSession, setActiveTenant, setAuthUser, setIsLiveServerConnected, setTenants]);

  if (!ready) return null;
  return (
    <>
      {children}
      <ToastStack />
    </>
  );
}

function renderLiveIssues(authSession?: AuthMeResponse, view = <IssuesView />, qc = new QueryClient({ defaultOptions: { queries: { retry: false } } })) {
  return render(
    <QueryClientProvider client={qc}>
      <AppStateProvider>
        <LiveIssuesBoot authSession={authSession}>
          {view}
        </LiveIssuesBoot>
      </AppStateProvider>
    </QueryClientProvider>,
  );
}

function mockIssuesFetch(handler: (req: CapturedRequest) => Response | Promise<Response>) {
  const requests: CapturedRequest[] = [];
  vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
    const url = new URL(String(input), "http://localhost");
    const method = init?.method ?? "GET";
    const body = typeof init?.body === "string" && init.body.length > 0 ? JSON.parse(init.body) : undefined;
    const req: CapturedRequest = { method, path: url.pathname, search: url.search, body };
    requests.push(req);
    if (url.pathname.endsWith("/members")) {
      return jsonResp({ tenant: TENANT, members: MEMBERS, available_roles: ["admin", "engineer", "auditor"] });
    }
    return handler(req);
  });
  return requests;
}

describe("Ticket board", () => {
  afterEach(() => {
    vi.restoreAllMocks();
    localStorage.clear();
    sessionStorage.clear();
  });

  it("keeps company records out of global search without read access", async () => {
    const requests = mockIssuesFetch(() => jsonResp({}));
    const capabilities = { ...READ_ONLY_CAPABILITIES, can_read_all: false };
    renderLiveIssues({
      email: "assigned@acme.test", display_name: "Restricted account",
      memberships: [{ tenant_slug: TENANT, roles: [], capabilities }],
      default_capabilities: capabilities,
    }, <CommandPalette />);
    fireEvent.keyDown(window, { ctrlKey: true, key: "k" });
    fireEvent.change(await screen.findByRole("textbox", { name: "Search" }), { target: { value: "ENG-1" } });
    expect(await screen.findByText("No matching views or records.")).toBeInTheDocument();
    expect(requests.filter((req) => req.path.includes("/tenants/"))).toHaveLength(0);
  });

  it("distinguishes an interrupted ticket search from no matches and dates bills and invoices on the local day", async () => {
    let attempts = 0;
    const requests = mockIssuesFetch(({ path }) => {
      if (path.endsWith("/issues/projects")) return jsonResp([PROJECT_ENG]);
      if (path.endsWith("/issues")) {
        if (!attempts++) return jsonResp({}, 503);
        return jsonResp({ items: [makeIssue({ key: "ENG-3", title: "Verify pressure" })], total: 1, match_sources: { "ENG-3": "comment" } });
      }
      return jsonResp([]);
    });
    renderLiveIssues(undefined, <CommandPalette />);
    fireEvent.keyDown(window, { ctrlKey: true, key: "k" });
    fireEvent.change(await screen.findByRole("textbox", { name: "Search" }), { target: { value: "Atlas" } });
    expect(await screen.findByText("Couldn’t search tickets.")).toBeInTheDocument();
    expect(screen.queryByText("No matching views or records.")).not.toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Try again" }));
    expect(await screen.findByRole("button", { name: /ENG-3.*Verify pressure.*Comment/ })).toBeInTheDocument();
    for (const op of ["books.invoices.list", "books.bills.list"]) {
      expect(requests.find((req) => req.path.endsWith(op))?.body).toEqual({ as_of: todayIsoDate() });
    }
  });

  it("holds a linked visit, then opens the completed visit in Books without posting an invoice", async () => {
    const data = browserWork();
    const [job] = data.jobs();
    const [blocker] = job.issues;
    const requests = mockIssuesFetch(async ({ path, body }) => {
      if (path.endsWith("/issues/projects")) return jsonResp(await data.issues.listProjects(TENANT));
      if (path.endsWith("/books.service.jobs.list")) return jsonResp(data.jobs());
      if (path.endsWith("/books.service.visits.complete")) {
        expect(body).toMatchObject({ visit_id: job.visit.visit_id });
        data.complete(job.visit.visit_id);
        return jsonResp(data.jobs()[0].visit);
      }
      return jsonResp({});
    });
    const held = renderLiveIssues(undefined, <JobsView />);
    expect(await screen.findByText(blocker.title)).toBeInTheDocument();
    expect(screen.queryByText("Complete visit")).not.toBeInTheDocument();
    expect(() => data.complete(job.visit.visit_id)).toThrow(/resolve/i);
    fireEvent.click(screen.getByText("Open ticket"));
    expect(sessionStorage.getItem("bomcad.issues.focusIssueKey")).toBe(blocker.key);
    held.unmount();
    await data.issues.transitionIssue(TENANT, blocker.key, { expected_version: 1, action: "Resolve ticket", resolution: "done" });
    renderLiveIssues(undefined, <JobsView />);
    fireEvent.click(await screen.findByText("Complete visit"));
    fireEvent.click(await screen.findByText("Review draft"));
    expect(sessionStorage.getItem("bomcad.books.focusVisitId")).toBe(job.visit.visit_id);
    expect(requests.some(({ path }) => path.endsWith("/books.service.batch_invoice"))).toBe(false);
  });

  it("shows a visit saving while its new assignment arrives and the workspace is still refreshing", async () => {
    const [first, next] = browserWork().jobs();
    let job = { ...first, visit: { ...first.visit, crew_id: "North crew" } };
    const other = { ...next, visit: { ...next.visit, crew_id: "South crew" } };
    let finishRefresh!: (response: Response) => void;
    const projectRefresh = new Promise<Response>(resolve => { finishRefresh = resolve; });
    let moved = false;
    mockIssuesFetch(({ path, body }) => {
      if (path.endsWith("/issues/projects")) return moved ? projectRefresh : jsonResp([]);
      if (path.endsWith("/books.service.jobs.list")) return jsonResp([job, other]);
      if (path.endsWith("/books.service.visits.move")) {
        expect(body).toMatchObject({ assignment: { crew_id: "South crew" } });
        job = { ...job, revision: job.revision + 1, visit: { ...job.visit, crew_id: "South crew" } };
        moved = true;
        return jsonResp(job.visit);
      }
      return jsonResp({});
    });

    renderLiveIssues(undefined, <JobsView />);
    fireEvent.click(await screen.findByRole("button", { name: "Edit visit" }));
    const editor = within(await screen.findByRole("dialog"));
    fireEvent.change(editor.getByLabelText("Assigned to"), { target: { value: "South crew" } });
    fireEvent.click(editor.getByRole("button", { name: "Save visit" }));

    try {
      expect(await screen.findByText("South crew", { selector: "dd" })).toBeInTheDocument();
      expect(editor.queryByText("This visit changed. Your edits are unsaved.")).not.toBeInTheDocument();
      expect(editor.getByRole("button", { name: "Saving…" })).toBeDisabled();
    } finally {
      finishRefresh(jsonResp([]));
    }
    await waitFor(() => expect(screen.queryByRole("dialog")).not.toBeInTheDocument());
  });

  it("renders empty state and creates the first project via POST /issues/projects", async () => {
    let projects: IssueProject[] = [];
    const requests = mockIssuesFetch((req) => {
      if (req.method === "GET" && req.path.endsWith("/issues/projects")) return jsonResp(projects);
      if (req.method === "POST" && req.path.endsWith("/issues/projects")) {
        projects = [PROJECT_ENG];
        return jsonResp(PROJECT_ENG, 201);
      }
      if (req.path.endsWith("/board")) {
        return jsonResp({ project: PROJECT_ENG, active_sprint: null, planned_sprints: [], columns: [], backlog_count: 0, total_story_points: 0 } satisfies BoardView);
      }
      if (req.path.endsWith("/sprints")) return jsonResp([]);
      return jsonResp({});
    });

    renderLiveIssues();
    const firstBtn = await screen.findByTestId("issues-create-first-project-btn");
    fireEvent.click(firstBtn);

    fireEvent.change(await screen.findByTestId("project-key-input"), { target: { value: "eng" } });
    fireEvent.change(screen.getByTestId("project-name-input"), { target: { value: "Hydraulics Engineering" } });
    fireEvent.click(screen.getByTestId("submit-create-project-btn"));

    await waitFor(() => {
      const post = requests.find((r) => r.method === "POST" && r.path === `/api/tenants/${TENANT}/issues/projects`);
      expect(post).toBeDefined();
      expect(post?.body).toMatchObject({ key: "ENG", name: "Hydraulics Engineering", company: "US01" });
    });
    expect(await screen.findByTestId("issues-project-select")).toHaveValue("ENG");
  });

  it.each([
    ["software", "software", "scrum"],
    ["capex", "capex", "kanban"],
    ["field", "service", "kanban"],
    ["support", "support", "kanban"],
  ])("starts a new company with an empty %s project form and no automatic writes", async (start, workflow, kind) => {
    const original = window.location.href;
    try {
      window.history.replaceState(null, "", "?studio=tickets&start=" + start);
      const requests = mockIssuesFetch(({ path }) => jsonResp(path.endsWith("/issues/projects") ? [] : {}));
      renderLiveIssues();
      expect(await screen.findByTestId("project-preset-select")).toHaveValue(workflow);
      expect(screen.getByTestId("project-board-kind-select")).toHaveValue(kind);
      expect(screen.getByTestId("project-name-input")).toHaveValue("");
      expect(screen.getByTestId("project-key-input")).toHaveValue("");
      expect(screen.getByTestId("submit-create-project-btn")).toBeDisabled();
      expect(requests.every((req) => req.method === "GET")).toBe(true);
    } finally {
      window.history.replaceState(null, "", original);
    }
  });

  it("renders board columns with WIP exceeded indicator and creates an issue with initial ECO link", async () => {
    const issue1 = makeIssue({ key: "ENG-1", title: "Fix check-valve chatter" });
    const issue2 = makeIssue({ key: "ENG-2", title: "Update manifold bore tolerance" });
    const board: BoardView = {
      project: PROJECT_ENG,
      active_sprint: { ...SPRINT_1, state: "active" },
      planned_sprints: [SPRINT_2],
      columns: [
        { status: PROJECT_ENG.workflow.statuses[0], wip_exceeded: false, issues: [] },
        { status: PROJECT_ENG.workflow.statuses[1], wip_exceeded: true, issues: [issue1, issue2] },
        { status: PROJECT_ENG.workflow.statuses[2], wip_exceeded: false, issues: [] },
      ],
      backlog_count: 1,
      total_story_points: 10,
    };

    const requests = mockIssuesFetch((req) => {
      if (req.method === "GET" && req.path.endsWith("/issues/projects")) return jsonResp([PROJECT_ENG]);
      if (req.path.endsWith("/board")) return jsonResp(board);
      if (req.path.endsWith("/sprints")) return jsonResp([{ ...SPRINT_1, state: "active" }, SPRINT_2]);
      if (req.method === "POST" && req.path === `/api/tenants/${TENANT}/issues`) {
        const created = makeIssue({ key: "ENG-3", title: "Release spool valve ECO", status: "todo", status_category: "todo" });
        return jsonResp({ issue: created, comments: [], links: [], attachments: [], children: [], activity: [], allowed_transitions: [] } satisfies IssueDetail, 201);
      }
      return jsonResp({});
    });

    renderLiveIssues();
    expect(await screen.findByTestId("issue-card-ENG-1")).toBeInTheDocument();
    expect(screen.getByTestId("board-column-count-in_progress")).toHaveTextContent("2 / 1");
    expect(screen.getAllByTitle("Elena Vance").length).toBeGreaterThan(0);
    expect(document.body.textContent).not.toContain(ELENA_ID);

    fireEvent.click(screen.getByTestId("issues-new-issue-btn"));
    fireEvent.change(await screen.findByTestId("issue-title-input"), { target: { value: "Release spool valve ECO" } });
    fireEvent.change(screen.getByTestId("issue-link-kind-select"), { target: { value: "eco" } });
    fireEvent.change(screen.getByTestId("issue-link-id-input"), { target: { value: "ECO-2026-0001" } });
    fireEvent.click(screen.getByTestId("submit-create-issue-btn"));

    await waitFor(() => {
      const post = requests.find((r) => r.method === "POST" && r.path === `/api/tenants/${TENANT}/issues`);
      expect(post?.body).toMatchObject({
        project_key: "ENG",
        title: "Release spool valve ECO",
        initial_links: [{ kind: "domain_entity", entity_kind: "eco", entity_id: "ECO-2026-0001", label: null }],
      });
    });
  });

  it("opens issue detail, transitions with resolution and comment, posts comments, and adds/removes links without exposing UUIDs", async () => {
    const issue1 = makeIssue({ key: "ENG-1", title: "Fix check-valve chatter", version: 3 });
    let detail: IssueDetail = {
      issue: issue1,
      comments: [],
      links: [{ id: "lnk-1", issue_key: "ENG-1", target: { kind: "domain_entity", entity_kind: "part", entity_id: "PRT-200", label: "Check valve" }, created_by: ELENA_ID, created_at: "2026-06-01T10:00:00Z" }],
      attachments: [],
      children: [],
      activity: [],
      allowed_transitions: [{ name: "Resolve", from: ["in_progress"], to: "done", require_resolution: true, require_comment: true }],
    };

    const requests = mockIssuesFetch((req) => {
      if (req.method === "GET" && req.path.endsWith("/issues/projects")) return jsonResp([PROJECT_ENG]);
      if (req.path.endsWith("/board")) {
        return jsonResp({ project: PROJECT_ENG, active_sprint: null, planned_sprints: [], columns: [{ status: PROJECT_ENG.workflow.statuses[1], wip_exceeded: false, issues: [detail.issue] }], backlog_count: 0, total_story_points: 5 } satisfies BoardView);
      }
      if (req.path.endsWith("/sprints")) return jsonResp([]);
      if (req.method === "GET" && req.path.endsWith("/issues/ENG-1")) return jsonResp(detail);
      if (req.method === "POST" && req.path.endsWith("/issues/ENG-1/transition")) {
        detail = { ...detail, issue: { ...detail.issue, status: "done", status_category: "done", resolution: "fixed", version: 4 }, allowed_transitions: [] };
        return jsonResp(detail);
      }
      if (req.method === "POST" && req.path.endsWith("/issues/ENG-1/comments")) {
        const body = req.body as { body: string; internal_only?: boolean };
        const comment = { id: "cmt-1", issue_key: "ENG-1", author_id: ELENA_ID, author_name: "Elena Vance", body: body.body, internal_only: Boolean(body.internal_only), created_at: "2026-06-02T11:00:00Z", updated_at: "2026-06-02T11:00:00Z" };
        detail = { ...detail, comments: [...detail.comments, comment] };
        return jsonResp(comment, 201);
      }
      if (req.method === "POST" && req.path.endsWith("/issues/ENG-1/links")) {
        const body = req.body as { target: IssueDetail["links"][number]["target"] };
        const added = { id: "lnk-2", issue_key: "ENG-1", target: body.target, created_by: ELENA_ID, created_at: "2026-06-02T11:05:00Z" };
        detail = { ...detail, links: [...detail.links, added] };
        return jsonResp(added, 201);
      }
      if (req.method === "DELETE" && req.path.endsWith("/issues/ENG-1/links/lnk-1")) {
        detail = { ...detail, links: detail.links.filter((l) => l.id !== "lnk-1") };
        return jsonResp({ deleted: true });
      }
      return jsonResp({});
    });

    renderLiveIssues();
    fireEvent.click(await screen.findByTestId("issue-card-ENG-1"));
    expect(await screen.findByRole("button", { name: "Resolve" })).toBeInTheDocument();
    expect(document.body.textContent).not.toContain(ELENA_ID);
    expect(document.body.textContent).not.toContain(MARCUS_ID);
    expect(screen.getAllByText("Marcus Reed").length).toBeGreaterThan(0);

    fireEvent.click(screen.getByRole("button", { name: "Resolve" }));
    fireEvent.change(screen.getByLabelText("Resolution"), { target: { value: "fixed" } });
    fireEvent.change(screen.getByLabelText("Reason"), { target: { value: "Verified on 3500 psi bench" } });
    fireEvent.click(screen.getByTestId("issue-transition-confirm-btn"));

    await waitFor(() => {
      const trReq = requests.find((r) => r.method === "POST" && r.path.endsWith("/issues/ENG-1/transition"));
      expect(trReq?.body).toEqual({ expected_version: 3, action: "Resolve", resolution: "fixed", comment: "Verified on 3500 psi bench" });
    });

    fireEvent.change(screen.getByTestId("issue-comment-input"), { target: { value: "Bench cert attached to traveler." } });
    fireEvent.click(screen.getByTestId("issue-comment-submit-btn"));
    await waitFor(() => {
      const cmtReq = requests.find((r) => r.method === "POST" && r.path.endsWith("/issues/ENG-1/comments"));
      expect(cmtReq?.body).toMatchObject({ body: "Bench cert attached to traveler." });
    });

    const linksSection = screen.getByTestId("issue-links-section");
    fireEvent.click(within(linksSection).getByRole("button", { name: /Add link/i }));
    fireEvent.change(within(linksSection).getByLabelText("Linked record type"), { target: { value: "ncr" } });
    fireEvent.change(within(linksSection).getByPlaceholderText("Record ID"), { target: { value: "NCR-2026-07" } });
    fireEvent.submit(within(linksSection).getByPlaceholderText("Record ID").closest("form")!);
    await waitFor(() => {
      const addReq = requests.find((r) => r.method === "POST" && r.path.endsWith("/issues/ENG-1/links"));
      expect(addReq?.body).toMatchObject({ target: { kind: "domain_entity", entity_kind: "ncr", entity_id: "NCR-2026-07" } });
    });

    const removeButtons = within(linksSection).getAllByRole("button", { name: "Remove link" });
    fireEvent.click(removeButtons[0]);
    await waitFor(() => {
      expect(requests.some((r) => r.method === "DELETE" && r.path.endsWith("/issues/ENG-1/links/lnk-1"))).toBe(true);
    });
  });

  it("opens a decision when dropping onto Decided and submits only the selected action with its evidence", async () => {
    const { issues } = browserWork();
    const requests = mockIssuesFetch(async ({ path, body }) => {
      if (path.endsWith("/issues/projects")) return jsonResp((await issues.listProjects(TENANT)).filter((p) => p.key === "CAP"));
      if (path.endsWith("/board")) return jsonResp(await issues.getBoard(TENANT, "CAP"));
      if (path.endsWith("/sprints")) return jsonResp([]);
      if (path.endsWith("/budgets")) return jsonResp(await issues.purchaseBudgets(TENANT, "CAP"));
      if (path.endsWith("/issues/CAP-1")) return jsonResp(await issues.getIssue(TENANT, "CAP-1"));
      if (path.endsWith("/issues/CAP-1/transition")) return jsonResp(await issues.transitionIssue(TENANT, "CAP-1", body as TransitionIssueRequest));
      return jsonResp({});
    });
    const queryClient = new QueryClient();
    renderLiveIssues(undefined, <IssuesView />, queryClient);
    await screen.findByTestId("issue-card-CAP-1");
    fireEvent.drop(screen.getByTestId("board-column-decided"), { dataTransfer: { getData: () => "CAP-1" } });
    const drawer = within(await screen.findByTestId("issue-detail-drawer"));
    expect(await drawer.findByRole("button", { name: "Approve purchase" })).toBeInTheDocument();
    expect(drawer.getByText(/Checked the fleet reserve/)).toBeInTheDocument();
    fireEvent.click(drawer.getByRole("button", { name: "Decline purchase" }));
    expect(drawer.getByTestId("issue-transition-confirm-btn")).toBeDisabled();
    expect(requests.some((r) => r.method === "POST")).toBe(false);
    fireEvent.change(drawer.getByLabelText("Reason for declining"), { target: { value: "Budget exhausted." } });
    const edited = await issues.updateIssue(TENANT, "CAP-1", { expected_version: 3, priority: "high" });
    queryClient.setQueryData(["issues-detail", TENANT, "CAP-1"], edited);
    expect(await drawer.findByRole("alert")).toHaveTextContent("This ticket changed");
    expect(drawer.getByTestId("issue-transition-confirm-btn")).toBeDisabled();
    fireEvent.click(drawer.getByRole("button", { name: "Decline purchase" }));
    fireEvent.change(drawer.getByLabelText("Reason for declining"), { target: { value: "Repair the existing lift." } });
    fireEvent.click(drawer.getByTestId("issue-transition-confirm-btn"));
    expect(await drawer.findByText("Declined")).toBeInTheDocument();
    expect(requests.filter((r) => r.method === "POST").map((r) => r.body)).toEqual([
      { expected_version: 4, action: "Decline purchase", resolution: null, comment: "Repair the existing lift." },
    ]);
  });

  it("shows the internal note action on the fix and keeps the QA task blocked during renewed review", async () => {
    const { issues } = browserWork();
    const fix = await issues.getIssue(TENANT, "APP-1");
    const inReview = await issues.transitionIssue(TENANT, "APP-1", {
      expected_version: fix.issue.version, action: "Request review",
    });
    const board = await issues.getBoard(TENANT, "APP");
    const requests = mockIssuesFetch(async ({ path, body }) => {
      if (path.endsWith("/issues/projects")) return jsonResp((await issues.listProjects(TENANT)).filter(project => project.key === "APP"));
      if (path.endsWith("/board")) return jsonResp(await issues.getBoard(TENANT, "APP"));
      if (path.endsWith("/sprints")) return jsonResp(await issues.listSprints(TENANT, "APP"));
      if (path.endsWith("/follow-ups")) return jsonResp(await issues.releaseFollowUps(TENANT, "APP"));
      if (path.endsWith("/release")) return jsonResp(await issues.releaseReview(TENANT, "APP", board.active_sprint!.id));
      if (path.endsWith("/issues/APP-4")) return jsonResp(await issues.getIssue(TENANT, "APP-4"));
      if (path.endsWith("/issues/APP-1")) return jsonResp(await issues.getIssue(TENANT, "APP-1"));
      if (path.endsWith("/issues/APP-1/transition")) return jsonResp(await issues.transitionIssue(TENANT, "APP-1", body as TransitionIssueRequest));
      return jsonResp({});
    });
    renderLiveIssues();
    fireEvent.click(await screen.findByTestId("issue-card-APP-4"));
    const drawer = within(await screen.findByTestId("issue-detail-drawer"));
    fireEvent.click(await drawer.findByRole("button", { name: "Waiting on APP-1" }));
    fireEvent.click(await drawer.findByRole("button", { name: "Return to work with an internal note" }));
    const confirm = await drawer.findByTestId("issue-transition-confirm-btn");
    expect(confirm).toBeDisabled();
    expect(requests.filter(request => request.method === "POST")).toHaveLength(0);
    const reason = "Android kept two photos after Retry. iPhone kept one.";
    fireEvent.change(drawer.getByLabelText("What needs to change? · Internal only"), { target: { value: reason } });
    fireEvent.click(confirm);
    fireEvent.click(await drawer.findByRole("button", { name: "Request review" }));
    expect(await drawer.findByRole("button", { name: "Return to work with an internal note" })).toBeInTheDocument();
    const writes = requests.filter(request => request.method === "POST");
    expect(writes.map(request => request.body)).toEqual([
      { expected_version: inReview.issue.version, action: "Return to work", comment: reason, resolution: null },
      { expected_version: inReview.issue.version + 1, action: "Request review", comment: null, resolution: null },
    ]);
    expect((await issues.getIssue(TENANT, "APP-1")).comments).toEqual(expect.arrayContaining([
      expect.objectContaining({ body: reason, internal_only: true }),
    ]));
    expect((await issues.getIssue(TENANT, "APP-4")).issue).toMatchObject({ status: "todo", blocked_by: ["APP-1"] });
  });

  it("rechecks a private release decision before copying a report to support", async () => {
    const { issues } = browserWork();
    const board = await issues.getBoard(TENANT, "APP");
    const id = board.active_sprint!.id;
    mockIssuesFetch(async ({ method, path, body }) => {
      if (path.endsWith("/issues/projects")) return jsonResp([board.project]);
      if (path.endsWith("/board")) return jsonResp(board);
      if (path.endsWith("/sprints")) return jsonResp(await issues.listSprints(TENANT, "APP"));
      if (path.endsWith("/follow-ups")) return jsonResp(await issues.releaseFollowUps(TENANT, "APP"));
      if (path.endsWith("/sprints/" + id + "/release")) {
        return jsonResp(method === "POST"
          ? await issues.decideRelease(TENANT, "APP", id, body as DecideReleaseRequest)
          : await issues.releaseReview(TENANT, "APP", id));
      }
      return jsonResp({});
    });
    renderLiveIssues();
    fireEvent.click(await screen.findByRole("tab", { name: "Release" }));
    expect(await screen.findByText(/Sam Rivera · 5 pts/)).toBeVisible();
    fireEvent.click(screen.getByRole("button", { name: "Record hold" }));
    const hold = within(await screen.findByRole("dialog"));
    fireEvent.change(hold.getByRole("textbox"), { target: { value: "Private alert from Oakridge." } });
    fireEvent.click(hold.getByRole("button", { name: "Confirm hold" }));
    await screen.findByText("On hold");
    fireEvent.click(screen.getByRole("button", { name: "Support handoff" }));
    const preview = await screen.findByRole("dialog");
    expect(preview).toHaveTextContent("APP-2 · Follow APP-1");
    expect(preview).not.toHaveTextContent(/Oakridge|Maya Chen|Private alert/);
    await issues.updateIssue(TENANT, "APP-1", { expected_version: 1, assignee_id: "Mia" });
    fireEvent.click(within(preview).getByRole("button", { name: "Copy for support" }));
    expect(await within(preview).findByRole("alert")).toHaveTextContent("The release changed");
    expect(preview).not.toHaveTextContent("APP-2");
  });

  it("checks coverage again before copying a reply and requires a separate manual record", async () => {
    const { issues } = browserWork();
    const board = await issues.getBoard(TENANT, "APP");
    const id = board.active_sprint!.id;
    const review = () => issues.releaseReview(TENANT, "APP", id);
    for (const key of ["APP-2", "APP-1", "APP-4", "APP-3", "APP-5", "APP-7"]) {
      const issue = (await issues.getIssue(TENANT, key)).issue;
      await issues.transitionIssue(TENANT, key, {
        action: "Resolve", expected_version: issue.version, comment: "Tested mobile uploads.",
        resolution: key === "APP-2" ? "duplicate" : key === "APP-1" ? "fixed" : "done",
      });
    }
    await issues.decideRelease(TENANT, "APP", id, { stamp: (await review()).stamp, approved: true, reason: "Checks passed." });
    mockIssuesFetch(async ({ path, body }) => {
      if (path.endsWith("/issues/projects")) return jsonResp([board.project]);
      if (path.endsWith("/board")) return jsonResp(board);
      if (path.endsWith("/sprints")) return jsonResp(await issues.listSprints(TENANT, "APP"));
      if (path.endsWith("/follow-ups")) return jsonResp(await issues.releaseFollowUps(TENANT, "APP"));
      if (path.endsWith("/release")) return jsonResp(await review());
      if (path.endsWith("/deployments")) return jsonResp(await issues.recordDeployment(TENANT, "APP", id, body as RecordDeploymentRequest));
      if (path.endsWith("/replies")) return jsonResp(await issues.recordReleaseReply(TENANT, "APP", id, body as RecordReplyRequest));
      return jsonResp({});
    });
    renderLiveIssues();
    fireEvent.click(await screen.findByRole("tab", { name: "Release" }));
    fireEvent.click(await screen.findByRole("button", { name: "Record deployment" }));
    const pilot = within(await screen.findByRole("dialog"));
    fireEvent.change(pilot.getByRole("combobox", { name: "Result" }), { target: { value: "partial" } });
    fireEvent.change(pilot.getByLabelText("Public version"), { target: { value: "1.4" } });
    fireEvent.change(pilot.getByLabelText(/Who was affected/), { target: { value: "Private pilot" } });
    fireEvent.change(pilot.getByLabelText(/Evidence/), { target: { value: "Internal build record" } });
    fireEvent.click(pilot.getByRole("checkbox", { name: /APP-2/ }));
    fireEvent.click(pilot.getByRole("button", { name: "Save deployment" }));
    fireEvent.click(await screen.findByRole("button", { name: "Follow up APP-2" }));
    expect(screen.queryByRole("button", { name: "Follow up APP-1" })).toBeNull();
    const follow = within(await screen.findByRole("dialog"));
    expect(follow.getByText(/version 1.4/)).not.toHaveTextContent(/Private|APP-|Internal|Oakridge/);
    fireEvent.change(follow.getByRole("combobox"), { target: { value: "phone" } });
    fireEvent.change(follow.getByLabelText(/What did you tell/), { target: { value: "Spoke by phone." } });
    const save = follow.getByRole("button", { name: "Record reply" });
    expect(save).toBeDisabled();
    fireEvent.click(follow.getByRole("checkbox"));
    fireEvent.click(save);
    await screen.findByText("Replied");
    const full = await issues.recordDeployment(TENANT, "APP", id, {
      stamp: (await review()).stamp, date: todayIsoDate(), version: "1.4", outcome: "full",
      scope: "Every device", evidence: "Signed check", reports: ["APP-1", "APP-2"],
    });
    fireEvent.click(screen.getByRole("button", { name: "Refresh release" }));
    fireEvent.click(await screen.findByRole("button", { name: "Follow up APP-1" }));
    const stale = within(await screen.findByRole("dialog"));
    await issues.recordDeployment(TENANT, "APP", id, {
      stamp: full.stamp, date: todayIsoDate(), version: "1.4", outcome: "withdrawn",
      scope: "Every device", evidence: "Reverted", reports: [],
    });
    fireEvent.click(stale.getByRole("button", { name: "Copy customer reply" }));
    expect(await stale.findByRole("alert")).toHaveTextContent("The release changed");
    expect(stale.queryByText(/version 1.4/)).toBeNull();
    expect((await review()).delivery.replies).toHaveLength(1);
  });

  it("includes a drawer subtask in both its parent’s board and a search for that sprint", async () => {
    const { issues } = browserWork();
    const requests = mockIssuesFetch(async ({ method, path, search, body }) => {
      if (path.endsWith("/issues/projects")) return jsonResp((await issues.listProjects(TENANT)).filter((p) => p.key === "APP"));
      if (path.endsWith("/board")) return jsonResp(await issues.getBoard(TENANT, "APP"));
      if (path.endsWith("/sprints")) return jsonResp(await issues.listSprints(TENANT, "APP"));
      if (path.endsWith("/follow-ups")) return jsonResp(await issues.releaseFollowUps(TENANT, "APP"));
      if (path.endsWith("/release")) return jsonResp(await issues.releaseReview(TENANT, "APP", "sprint-1"));
      if (path.endsWith("/issues/APP-4")) return jsonResp(await issues.getIssue(TENANT, "APP-4"));
      if (path.endsWith("/issues")) {
        if (method === "POST") return jsonResp(await issues.createIssue(TENANT, body as CreateIssueRequest), 201);
        const params = new URLSearchParams(search);
        return jsonResp(await issues.listIssues(TENANT, { project_key: "APP", query: params.get("query") ?? "" }));
      }
      return jsonResp({});
    });
    renderLiveIssues();
    fireEvent.click(await screen.findByTestId("issue-card-APP-4"));
    const drawer = within(await screen.findByTestId("issue-detail-drawer"));
    fireEvent.click(await drawer.findByRole("button", { name: "Add subtask" }));
    fireEvent.change(drawer.getByPlaceholderText("Subtask title..."), { target: { value: "Retry on Android" } });
    fireEvent.click(drawer.getByRole("button", { name: "Add" }));
    await drawer.findByText("Retry on Android");
    fireEvent.click(drawer.getByRole("button", { name: "Close" }));
    expect(await screen.findByTestId("issue-card-APP-11")).toHaveTextContent("Retry on Android");
    fireEvent.click(screen.getByTestId("issues-tab-list"));
    fireEvent.click(screen.getByTestId("issues-query-help-btn"));
    const query = 'sprint = "Friday release"';
    fireEvent.click(screen.getByRole("button", { name: query }));
    expect(await screen.findByText("8 matching tickets")).toBeInTheDocument();
    expect(screen.getByText("Retry on Android")).toBeInTheDocument();
    expect(requests.some((r) => new URLSearchParams(r.search).get("query") === query)).toBe(true);
  });

  it("keeps sprint tools, assignment filters and project commands accessible on a narrow board", async () => {
    const { issues } = browserWork();
    mockIssuesFetch(async ({ path }) => {
      if (path.endsWith("/issues/projects")) return jsonResp((await issues.listProjects(TENANT)).filter(p => p.key === "APP"));
      if (path.endsWith("/board")) return jsonResp(await issues.getBoard(TENANT, "APP"));
      if (path.endsWith("/sprints")) return jsonResp(await issues.listSprints(TENANT, "APP"));
      if (path.endsWith("/follow-ups")) return jsonResp(await issues.releaseFollowUps(TENANT, "APP"));
      return jsonResp({});
    });
    const width = vi.spyOn(window, "innerWidth", "get").mockReturnValue(320);
    renderLiveIssues();
    await screen.findByTestId("issue-card-APP-4");
    const sprint = screen.getByRole("button", { name: /Friday release/ });
    expect(sprint).toHaveAttribute("aria-expanded", "false");
    fireEvent.click(sprint);
    expect(await screen.findByLabelText("Filter board by sprint")).toBeVisible();
    expect(screen.getByTestId("issues-board-complete-sprint-btn")).toBeVisible();
    fireEvent.click(sprint);
    fireEvent.click(screen.getByRole("button", { name: /Blocked 1/ }));
    expect(screen.queryByTestId("issue-card-APP-2")).toBeNull();
    const owner = screen.getByLabelText("Assignee");
    const leo = within(owner).getByRole("option", { name: /Leo Park/ }) as HTMLOptionElement;
    fireEvent.change(owner, { target: { value: leo.value } });
    expect(screen.getByTestId("issue-card-APP-2")).toBeVisible();
    expect(screen.queryByTestId("issue-card-APP-1")).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "Project actions" }));
    expect(screen.getByTestId("issues-new-project-btn")).toBeVisible();
    expect(screen.getByTestId("issues-project-settings-btn")).toBeVisible();
    width.mockReturnValue(1360);
    fireEvent(window, new Event("resize"));
    expect(screen.queryByRole("button", { name: "Project actions" })).toBeNull();
    expect(screen.getByRole("button", { name: /Leo Park 2/ })).toHaveAttribute("aria-pressed", "true");
  });

  it("opens the blocker instead of moving a waiting card and offers a clean address when copying fails", async () => {
    const { issues } = browserWork();
    const requests = mockIssuesFetch(async ({ path }) => {
      if (path.endsWith("/issues/projects")) return jsonResp((await issues.listProjects(TENANT)).filter((p) => p.key === "APP"));
      if (path.endsWith("/board")) return jsonResp(await issues.getBoard(TENANT, "APP"));
      if (path.endsWith("/sprints")) return jsonResp(await issues.listSprints(TENANT, "APP"));
      if (path.endsWith("/follow-ups")) return jsonResp(await issues.releaseFollowUps(TENANT, "APP"));
      if (path.endsWith("/release")) return jsonResp(await issues.releaseReview(TENANT, "APP", "sprint-1"));
      if (/issues\/APP-\d+$/.test(path)) return jsonResp(await issues.getIssue(TENANT, path.split("/").at(-1)!));
      return jsonResp({});
    });
    renderLiveIssues();
    await screen.findByTestId("issue-card-APP-4");
    fireEvent.drop(screen.getByTestId("board-column-in_progress"), { dataTransfer: { getData: () => "APP-4" } });
    const drawer = within(await screen.findByTestId("issue-detail-drawer"));
    fireEvent.click(await drawer.findByRole("button", { name: "Waiting on APP-1" }));
    await waitFor(() => expect(drawer.getByLabelText("Ticket title")).toHaveValue("Duplicate photos after reconnecting"));
    expect(requests.some((r) => r.method === "POST")).toBe(false);
    const original = window.location.href;
    const clipboard = Object.getOwnPropertyDescriptor(navigator, "clipboard");
    try {
      Object.defineProperty(navigator, "clipboard", { configurable: true, value: undefined });
      window.history.replaceState(null, "", "?access=temporary&tenant=other#work/issues");
      fireEvent.click(drawer.getByRole("button", { name: "Copy link" }));
      const field = await drawer.findByLabelText("Ticket link") as HTMLInputElement;
      expect(new URL(field.value).search).toBe("?tenant=" + TENANT);
      expect(new URL(field.value).hash).toBe("#work/issues/APP-1?project=APP");
      expect(field.selectionEnd).toBe(field.value.length);
    } finally {
      if (clipboard) Object.defineProperty(navigator, "clipboard", clipboard);
      else Reflect.deleteProperty(navigator, "clipboard");
      window.history.replaceState(null, "", original);
    }
  });

  it("links a ticket to its tenant, board and drawer while omitting unrelated access parameters", () => {
    const original = window.location.href;
    try {
      window.history.replaceState(null, "", "?access=temporary&tenant=other#work/issues?project=CAP");
      const link = new URL(issueLink(TENANT, "APP", "APP-4"));
      expect(link.search).toBe("?tenant=" + TENANT);
      expect(resolveRouteTarget(link.hash)).toMatchObject({
        destination: "work.issues",
        navHints: { "bomcad.issues.focusIssueKey": "APP-4", "bomcad.issues.focusProjectKey": "APP" },
      });
    } finally {
      window.history.replaceState(null, "", original);
    }
  });

  it("starts a planned sprint and completes an active sprint with rollover from the Backlog tab", async () => {
    let sprints: IssueSprint[] = [SPRINT_1, SPRINT_2];
    const items = [
      makeIssue({ key: "ENG-1", title: "Open valve task", sprint_id: SPRINT_1.id }),
      makeIssue({ key: "ENG-2", title: "Done spool check", status: "done", status_category: "done", sprint_id: SPRINT_1.id }),
    ];

    const requests = mockIssuesFetch((req) => {
      if (req.method === "GET" && req.path.endsWith("/issues/projects")) return jsonResp([PROJECT_ENG]);
      if (req.path.endsWith("/sprints") && req.method === "GET") return jsonResp(sprints);
      if (req.path.endsWith("/board")) {
        return jsonResp({
          project: PROJECT_ENG,
          active_sprint: sprints.find((s) => s.state === "active") ?? null,
          planned_sprints: sprints.filter((s) => s.state === "planned"),
          columns: [{ status: PROJECT_ENG.workflow.statuses[1], wip_exceeded: false, issues: items }],
          backlog_count: 0,
          total_story_points: 10,
        } satisfies BoardView);
      }
      if (req.method === "GET" && req.path === `/api/tenants/${TENANT}/issues`) {
        return jsonResp({ items, total: items.length, limit: 200, offset: 0 });
      }
      if (req.method === "POST" && req.path.endsWith(`/sprints/${SPRINT_1.id}/start`)) {
        sprints = [{ ...SPRINT_1, state: "active" }, SPRINT_2];
        return jsonResp(sprints[0]);
      }
      if (req.method === "POST" && req.path.endsWith(`/sprints/${SPRINT_1.id}/complete`)) {
        sprints = [{ ...SPRINT_1, state: "completed" }, SPRINT_2];
        return jsonResp({ sprint: sprints[0], completed_issues: 1, completed_points: 5, rolled_over_issues: 1, rolled_over_points: 5, rolled_over_keys: ["ENG-1"], rollover_sprint_id: SPRINT_2.id });
      }
      return jsonResp({});
    });

    renderLiveIssues();
    fireEvent.click(await screen.findByTestId("issues-tab-backlog"));

    fireEvent.click(await screen.findByTestId(`start-sprint-btn-${SPRINT_1.id}`));
    await waitFor(() => {
      expect(requests.some((r) => r.method === "POST" && r.path.endsWith(`/sprints/${SPRINT_1.id}/start`))).toBe(true);
    });

    fireEvent.click(await screen.findByTestId(`complete-sprint-btn-${SPRINT_1.id}`));
    fireEvent.change(await screen.findByTestId("rollover-sprint-select"), { target: { value: SPRINT_2.id } });
    fireEvent.click(screen.getByTestId("submit-complete-sprint-btn"));

    await waitFor(() => {
      const comp = requests.find((r) => r.method === "POST" && r.path.endsWith(`/sprints/${SPRINT_1.id}/complete`));
      expect(comp?.body).toEqual({ rollover_sprint_id: SPRINT_2.id });
    });
  });

  it("sends structured query param in List & Query tab and renders metrics and velocity in Metrics tab", async () => {
    const metrics: ProjectMetrics = {
      project_key: "ENG",
      total_issues: 6,
      open_issues: 2,
      done_issues: 4,
      unassigned_open: 1,
      overdue_open: 1,
      by_category: { todo: 1, in_progress: 1, done: 4 },
      by_priority: { highest: 1, high: 2, medium: 3 },
      by_type: { bug: 2, task: 4 },
      wip_violations: ["in_progress"],
      avg_cycle_hours: 14.2,
      sprint_velocity: [{ sprint_id: SPRINT_1.id, sprint_name: "Sprint 1", completed_at: "2026-06-14T18:00:00Z", completed_issues: 4, completed_points: 18, rolled_over_issues: 1, rolled_over_points: 3 }],
    };

    const requests = mockIssuesFetch((req) => {
      if (req.method === "GET" && req.path.endsWith("/issues/projects")) return jsonResp([PROJECT_ENG]);
      if (req.path.endsWith("/board")) return jsonResp({ project: PROJECT_ENG, active_sprint: null, planned_sprints: [], columns: [], backlog_count: 0, total_story_points: 0 } satisfies BoardView);
      if (req.path.endsWith("/sprints")) return jsonResp([SPRINT_1]);
      if (req.method === "GET" && req.path === `/api/tenants/${TENANT}/issues`) return jsonResp({ items: [], total: 0, limit: 200, offset: 0 });
      if (req.method === "GET" && req.path.endsWith("/metrics")) return jsonResp(metrics);
      return jsonResp({});
    });

    renderLiveIssues();
    fireEvent.click(await screen.findByTestId("issues-tab-list"));
    fireEvent.change(await screen.findByTestId("issues-query-input"), { target: { value: "priority >= high AND status != done" } });

    await waitFor(() => {
      const qReq = requests.find((r) => r.method === "GET" && r.path === `/api/tenants/${TENANT}/issues` && new URLSearchParams(r.search).get("query") === "priority >= high AND status != done");
      expect(qReq).toBeDefined();
      expect(new URLSearchParams(qReq!.search).get("text")).toBeNull();
    });

    fireEvent.click(screen.getByTestId("issues-tab-metrics"));
    expect(await screen.findByText("14.2h")).toBeInTheDocument();
    expect(screen.getByText("WIP limit exceeded")).toBeInTheDocument();
    expect(screen.getByText("Sprint 1")).toBeInTheDocument();
    expect(screen.getByText("18")).toBeInTheDocument();
  });

  it("hides all mutating controls for a read-only Auditor across empty state, board, backlog, and drawer", async () => {
    const auditorSession: AuthMeResponse = {
      email: "auditor@acme.test",
      display_name: "External Auditor",
      memberships: [{ tenant_slug: TENANT, roles: ["auditor"], capabilities: READ_ONLY_CAPABILITIES }],
      default_capabilities: READ_ONLY_CAPABILITIES,
    };

    mockIssuesFetch((req) => {
      if (req.method === "GET" && req.path.endsWith("/issues/projects")) return jsonResp([]);
      if (req.path.endsWith("/books.service.jobs.list")) return jsonResp([]);
      return jsonResp({});
    });
    const jobs = renderLiveIssues(auditorSession, <JobsView />);
    expect(await screen.findByText("Schedule your first visit")).toBeInTheDocument();
    expect(screen.queryByText("New job")).not.toBeInTheDocument();
    jobs.unmount();
    const emptyRender = renderLiveIssues(auditorSession);
    expect(await screen.findByText("No projects yet")).toBeInTheDocument();
    expect(screen.queryByTestId("issues-create-first-project-btn")).not.toBeInTheDocument();
    emptyRender.unmount();

    const issue1 = makeIssue({ key: "ENG-1", title: "Audit check-valve spec" });
    const activeSprint: IssueSprint = { ...SPRINT_1, state: "active" };
    mockIssuesFetch((req) => {
      if (req.method === "GET" && req.path.endsWith("/issues/projects")) return jsonResp([PROJECT_ENG]);
      if (req.path.endsWith("/sprints")) return jsonResp([activeSprint, SPRINT_2]);
      if (req.path.endsWith("/board")) {
        return jsonResp({ project: PROJECT_ENG, active_sprint: activeSprint, planned_sprints: [SPRINT_2], columns: [{ status: PROJECT_ENG.workflow.statuses[1], wip_exceeded: false, issues: [issue1] }], backlog_count: 0, total_story_points: 5 } satisfies BoardView);
      }
      if (req.method === "GET" && req.path === `/api/tenants/${TENANT}/issues`) return jsonResp({ items: [issue1], total: 1, limit: 200, offset: 0 });
      if (req.method === "GET" && req.path.endsWith("/issues/ENG-1")) {
        return jsonResp({ issue: issue1, comments: [], links: [], attachments: [], children: [], activity: [], allowed_transitions: [{ name: "Resolve", from: ["in_progress"], to: "done" }] } satisfies IssueDetail);
      }
      return jsonResp({});
    });

    renderLiveIssues(auditorSession);
    expect(await screen.findByTestId("issue-card-ENG-1")).toBeInTheDocument();
    expect(screen.queryByTestId("issues-new-issue-btn")).not.toBeInTheDocument();
    expect(screen.queryByTestId("issues-new-project-btn")).not.toBeInTheDocument();
    expect(screen.queryByTestId("issues-project-settings-btn")).not.toBeInTheDocument();
    expect(screen.queryByTestId("issues-board-complete-sprint-btn")).not.toBeInTheDocument();

    fireEvent.click(screen.getByTestId("issues-tab-backlog"));
    await screen.findByText("Audit check-valve spec");
    expect(screen.queryByTestId("issues-create-sprint-btn")).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: /Start sprint/i })).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: /Complete sprint/i })).not.toBeInTheDocument();
    expect(screen.queryByTestId("backlog-move-ENG-1")).not.toBeInTheDocument();

    fireEvent.click(screen.getByTestId("issues-tab-board"));
    fireEvent.click(await screen.findByTestId("issue-card-ENG-1"));
    await screen.findByText("No comments yet.");
    expect(screen.queryByRole("button", { name: "Resolve" })).not.toBeInTheDocument();
    expect(screen.queryByTestId("issue-comment-submit-btn")).not.toBeInTheDocument();
  });
  it("keeps every workflow status on the board as a full column, empty or not", async () => {
    const project: IssueProject = {
      ...PROJECT_ENG,
      board_kind: "kanban",
      workflow: {
        statuses: [
          { key: "triage", name: "Triage", category: "todo", is_initial: true },
          { key: "investigating", name: "Investigating", category: "in_progress" },
          { key: "in_design", name: "In Design", category: "in_progress" },
          { key: "verification", name: "Verification", category: "in_progress" },
          { key: "mrb_review", name: "MRB / CCB Review", category: "in_progress" },
          { key: "closed", name: "Closed", category: "done" },
        ],
        transitions: [],
      },
    };
    const issue = makeIssue({ key: "ENG-1", title: "Update chamfer drawing", status: "triage", status_category: "todo" });
    const board: BoardView = {
      project,
      active_sprint: null,
      planned_sprints: [],
      columns: project.workflow.statuses.map((status) => ({
        status,
        wip_exceeded: false,
        issues: status.key === "triage" ? [issue] : [],
      })),
      backlog_count: 0,
      total_story_points: 5,
    };
    mockIssuesFetch((req) => {
      if (req.method === "GET" && req.path.endsWith("/issues/projects")) return jsonResp([project]);
      if (req.path.endsWith("/board")) return jsonResp(board);
      if (req.path.endsWith("/sprints")) return jsonResp([]);
      return jsonResp({});
    });

    renderLiveIssues();
    await screen.findByTestId("issue-card-ENG-1");
    for (const status of project.workflow.statuses) {
      const column = screen.getByTestId(`board-column-${status.key}`);
      expect(within(column).getByText(status.name)).toBeInTheDocument();
    }
    expect(screen.getByTestId("board-column-count-closed")).toHaveTextContent("0");
  });
});
