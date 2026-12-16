import { describe, expect, it } from "vitest";
import { sampleIssues } from "./sampleIssues";
import { browserWork } from "./sampleWork";

const tenant = "sparkline-exterior";

describe("Tickets trial", () => {
  it("lets the bike shop start a visit board without borrowing engineering or fleet tickets", async () => {
    const { issues, addProject, addIssue } = sampleIssues("2026-12-15", "smb_general");
    expect(await issues.listProjects("willow-spoke")).toEqual([]);
    const project = addProject({ key: "SITE", name: "Store pickup", workflow_preset: "service" });
    expect(addIssue({ project_key: project.key, title: "Check the seat height" }).issue.company).toBe("US01");
  });

  it("finds the original report ahead of references and keeps evidence search current", async () => {
    const { issues } = sampleIssues("2026-12-15");
    const search = (text: string) => issues.listIssues(tenant, { text });
    await issues.addComment(tenant, "APP-3", { body: "Fjord Foods reported the same as APP-4." });
    expect((await search("app-4")).items[0].key).toBe("APP-4");
    expect((await search("FJORD")).match_sources).toEqual({ "APP-3": "comment" });
    const link = await issues.addLink(tenant, "APP-3", {
      target: { kind: "domain_entity", entity_kind: "url", entity_id: "https://example.test/trace?case=55" },
    });
    expect((await search("case=55")).match_sources).toEqual({ "APP-3": "link" });
    expect((await issues.listIssues(tenant, { query: 'text ~ "case=55"' })).total).toBe(1);
    await issues.removeLink(tenant, "APP-3", link.id);
    expect((await search("case=55")).total).toBe(0);
  });

  it("uses one board for both reports, the owner’s investigation and the Friday release", async () => {
    const { issues } = sampleIssues("2026-12-15");
    const board = await issues.getBoard(tenant, "APP");
    expect(board.active_sprint).toMatchObject({ name: "Friday release", start_date: "2026-12-14", end_date: "2026-12-18" });
    expect(board.backlog_count).toBe(2);
    expect(board.total_story_points).toBe(14);
    const original = await issues.getIssue(tenant, "APP-1");
    expect(original.issue).toMatchObject({ assignee_id: "Maya Chen", status: "in_progress" });
    expect(original.links.map((l) => l.target)).toEqual([
      { kind: "issue", target_key: "APP-2", relation: "duplicated_by" },
      { kind: "issue", target_key: "APP-4", relation: "blocks" },
    ]);
    const reports = await issues.listIssues(tenant, { project_key: "APP", text: "duplicate", issue_type: "bug" });
    expect(reports.items.map((i) => i.key)).toEqual(["APP-1", "APP-2"]);
    const query = "priority >= high AND status != done ORDER BY priority DESC";
    const high = () => issues.listIssues(tenant, { project_key: "APP", query });
    expect((await high()).items.map((i) => i.key)).toEqual(["APP-1", "APP-2", "APP-3", "APP-4"]);
    const move = { expected_version: 1, action: "Resolve" };
    await expect(issues.transitionIssue(tenant, "APP-2", move)).rejects.toThrow(/resolution/i);
    await issues.transitionIssue(tenant, "APP-2", { ...move, resolution: "duplicate", comment: "Track this on APP-1." });
    expect((await issues.getIssue(tenant, "APP-2")).comments.at(-1)?.body).toBe("Track this on APP-1.");
    expect((await issues.getIssue(tenant, "APP-1")).issue.status).toBe("in_progress");
    expect((await high()).total).toBe(3);
    expect(await issues.getMetrics(tenant, "APP")).toMatchObject({ total_issues: 10, open_issues: 8, done_issues: 2 });
  });

  it("schedules both verification subtasks in Friday release and finds them by the sprint shown on the board", async () => {
    const { issues } = sampleIssues("2026-12-15");
    const board = () => issues.getBoard(tenant, "APP");
    const { active_sprint, planned_sprints } = await board();
    const child = (title: string, sprint_id?: string | null) => issues.createIssue(tenant, {
      project_key: "APP", issue_type: "subtask", parent_key: "APP-4", title, sprint_id,
    });
    await child("iOS retries");
    await child("Android retries");
    const friday = await board();
    expect(friday.backlog_count).toBe(2);
    expect(friday.columns.flatMap((column) => column.issues)).toHaveLength(9);
    const search = (query: string) => issues.listIssues(tenant, { project_key: "APP", query });
    expect((await search('sprint = "Friday release"')).total).toBe(9);
    expect((await search('sprint = "FRIDAY RELEASE" AND type = subtask ORDER BY key')).items.map((i) => i.key)).toEqual(["APP-11", "APP-12"]);
    expect((await search("sprint = " + active_sprint!.id)).total).toBe(9);
    expect((await search('sprint != "Friday release"')).total).toBe(3);
    expect((await child("Backlog", null)).issue.sprint_id).toBeNull();
    expect((await child("Tablet", planned_sprints[0].id)).issue.sprint_id).toBe(planned_sprints[0].id);
    const other = await issues.createSprint(tenant, "APP", { name: 'Repair and review "mobile"' });
    await child("Refactor", other.id);
    expect((await search("sprint = " + JSON.stringify(other.name))).total).toBe(1);
    const done = await issues.getIssue(tenant, "APP-6");
    await issues.completeSprint(tenant, "APP", active_sprint!.id);
    const later = await issues.createIssue(tenant, {
      project_key: "APP", issue_type: "subtask", parent_key: done.issue.key, title: "Later finding",
    });
    expect(later.issue.sprint_id).toBeNull();
  });

  it("moves a teammate’s work and calculates what ships and what rolls over", async () => {
    const { issues } = sampleIssues("2026-12-19");
    const project = await issues.getBoard(tenant, "APP");
    const active = project.active_sprint!;
    const [planned] = project.planned_sprints;
    expect(active.end_date).toBe("2026-12-25");
    const owned = () => issues.listIssues(tenant, { query: 'assignee = "Leo Park"', sprint_id: active.id });
    expect((await owned()).total).toBe(2);
    await issues.updateIssue(tenant, "APP-4", { expected_version: 1, sprint_id: planned.id });
    await expect(issues.updateIssue(tenant, "APP-4", { expected_version: 1, sprint_id: null })).rejects.toThrow(/changed/);
    expect((await owned()).total).toBe(1);
    await issues.updateIssue(tenant, "APP-2", { expected_version: 1, assignee_id: "Sam Rivera" });
    expect((await owned()).total).toBe(0);
    expect((await issues.getBoard(tenant, "APP")).total_story_points).toBe(12);
    expect((await issues.getBoard(tenant, "APP", planned.id)).total_story_points).toBe(7);
    const report = await issues.completeSprint(tenant, "APP", active.id, { rollover_sprint_id: planned.id });
    expect(report).toMatchObject({ completed_issues: 1, completed_points: 2, rolled_over_issues: 5, rolled_over_points: 10 });
    await issues.startSprint(tenant, "APP", planned.id);
    expect((await issues.getBoard(tenant, "APP")).total_story_points).toBe(17);
    expect((await issues.getMetrics(tenant, "APP")).sprint_velocity[0]).toMatchObject({ sprint_name: "Friday release", completed_points: 2 });
  });

  it("keeps service jobs independent when creating, linking and updating work in the other project", async () => {
    const { issues, jobs } = browserWork();
    const [job] = jobs();
    const [blocker] = job.issues;
    expect(blocker.key).toBe("SITE-1");
    const child = await issues.createIssue(tenant, {
      project_key: "APP", issue_type: "subtask", title: "Try offline mode", parent_key: "APP-1",
      assignee_id: "Maya Chen", labels: ["offline"],
    });
    expect((await issues.getIssue(tenant, "APP-1")).children[0].key).toBe(child.issue.key);
    const link = await issues.addLink(tenant, child.issue.key, { target: { kind: "issue", target_key: blocker.key, relation: "relates_to" } });
    expect((await issues.getIssue(tenant, blocker.key)).links).toHaveLength(2);
    await issues.removeLink(tenant, blocker.key, link.id);
    expect((await issues.getIssue(tenant, child.issue.key)).links).toHaveLength(0);
    expect(jobs()[0].issues).toEqual([blocker]);
    expect((await issues.listIssues(tenant, { project_key: "APP", label: "offline", assignee_id: "Maya Chen" })).total).toBe(2);
  });
  it("keeps both purchase outcomes even though they land in the same column", async () => {
    const { issues } = sampleIssues("2026-12-15");
    const { issue, allowed_transitions } = await issues.getIssue(tenant, "CAP-1");
    expect(allowed_transitions.filter((step) => step.to === "decided").map((step) => step.outcome)).toEqual(["approved", "declined"]);
    const approve = { expected_version: issue.version, action: "Approve purchase", comment: "USD 4,800 on Friday." };
    await expect(issues.transitionIssue(tenant, issue.key, { ...approve, comment: " " })).rejects.toThrow(/note/);
    await expect(issues.transitionIssue(tenant, issue.key, { ...approve, resolution: "declined" })).rejects.toThrow(/resolution/);
    const trailer = await issues.getIssue(tenant, "CAP-2");
    const check = { expected_version: trailer.issue.version, action: "Verify budget", budget_available_cents: 500000, comment: "USD 5,000 available." };
    const reviewed = await issues.transitionIssue(tenant, "CAP-2", check);
    const accepted = await issues.transitionIssue(tenant, issue.key, approve);
    expect(accepted.issue).toMatchObject({ status: "decided", resolution: "approved" });
    expect(accepted.comments.at(-1)?.body).toBe(approve.comment);
    const declined = await issues.transitionIssue(tenant, "CAP-2", {
      expected_version: reviewed.issue.version, action: "Decline purchase", comment: "Rent in summer.",
    });
    expect(declined.issue).toMatchObject({ status: "decided", resolution: "declined" });
    expect(declined.activity.some((entry) => entry.field === "Decline purchase")).toBe(true);
  });

  it("takes a customer through delivery and confirmation, or directly to an answer", async () => {
    const { issues } = sampleIssues("2026-12-15");
    const release = (await issues.getIssue(tenant, "SUP-1")).issue;
    const verify = { action: "Verify delivery", expected_version: release.version };
    await expect(issues.transitionIssue(tenant, release.key, verify)).rejects.toThrow(/note/);
    const delivered = await issues.transitionIssue(tenant, release.key, { ...verify, comment: "Portal 4.8 printed all three lines." });
    expect(delivered.issue.status).toBe("follow_up");
    const done = await issues.transitionIssue(tenant, release.key, {
      expected_version: delivered.issue.version, action: "Confirm resolution", comment: "Willow Court confirmed by email.",
    });
    expect(done.issue.status).toBe("closed");
    const question = (await issues.getIssue(tenant, "SUP-2")).issue;
    const answer = await issues.transitionIssue(tenant, question.key, {
      expected_version: question.version, action: "Record answer", comment: "Call the office to move just that visit.",
    });
    expect(answer.issue.status).toBe("follow_up");
  });

  it("keeps dependencies consistent across the board, queries and both link directions", async () => {
    const { issues } = sampleIssues("2026-12-15");
    const waiting = () => issues.listIssues(tenant, { query: "blocked = true" });
    expect((await waiting()).items.map((i) => i.key)).toEqual(["APP-4"]);
    const board = await issues.getBoard(tenant, "APP");
    const test = board.columns.flatMap((c) => c.issues).find((i) => i.key === "APP-4")!;
    expect(test.blocked_by).toEqual(["APP-1"]);
    const start = { expected_version: test.version, action: "Start work" };
    await expect(issues.transitionIssue(tenant, test.key, start)).rejects.toThrow(/APP-1/);
    await expect(issues.addLink(tenant, test.key, { target: { kind: "issue", relation: "blocks", target_key: "APP-1" } })).rejects.toThrow(/circular/);
    await expect(issues.createIssue(tenant, { project_key: "APP", title: "Mistake", initial_links: [
      { kind: "issue", relation: "blocks", target_key: "APP-1" },
      { kind: "issue", relation: "is_blocked_by", target_key: "APP-4" },
    ] })).rejects.toThrow(/circular/);
    const fix = await issues.getIssue(tenant, "APP-1");
    expect(fix.links).toHaveLength(2);
    await issues.transitionIssue(tenant, fix.issue.key, { action: "Resolve", resolution: "fixed", expected_version: fix.issue.version });
    expect((await waiting()).total).toBe(0);
    expect((await issues.transitionIssue(tenant, test.key, start)).issue.status).toBe("in_progress");
  });
});
