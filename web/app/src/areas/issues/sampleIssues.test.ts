import { describe, expect, it } from "vitest";
import { sampleIssues } from "./sampleIssues";
import { browserWork } from "./sampleWork";

const tenant = "sparkline-exterior";

describe("Work trial", () => {
  it("uses one board for both reports, the owner’s investigation and the Friday release", async () => {
    const { issues } = sampleIssues("2026-12-15");
    const board = await issues.getBoard(tenant, "APP");
    expect(board.active_sprint).toMatchObject({ name: "Friday release", start_date: "2026-12-14", end_date: "2026-12-18" });
    expect(board.backlog_count).toBe(2);
    expect(board.total_story_points).toBe(14);
    const original = await issues.getIssue(tenant, "APP-1");
    expect(original.issue).toMatchObject({ assignee_id: "Maya Chen", status: "in_progress" });
    expect(original.links.map((l) => l.target)).toEqual([
      { kind: "issue", target_key: "APP-2", relation: "duplicates" },
      { kind: "issue", target_key: "APP-4", relation: "blocks" },
    ]);
    const reports = await issues.listIssues(tenant, { project_key: "APP", text: "duplicate", issue_type: "bug" });
    expect(reports.items.map((i) => i.key)).toEqual(["APP-1", "APP-2"]);
    const query = "priority >= high AND status != done ORDER BY priority DESC";
    const high = () => issues.listIssues(tenant, { project_key: "APP", query });
    expect((await high()).items.map((i) => i.key)).toEqual(["APP-1", "APP-2", "APP-3", "APP-4"]);
    const move = { expected_version: 1, to_status: "done" };
    await expect(issues.transitionIssue(tenant, "APP-2", move)).rejects.toThrow(/resolution/i);
    await issues.transitionIssue(tenant, "APP-2", { ...move, resolution: "duplicate", comment: "Track this on APP-1." });
    expect((await issues.getIssue(tenant, "APP-2")).comments.at(-1)?.body).toBe("Track this on APP-1.");
    expect((await issues.getIssue(tenant, "APP-1")).issue.status).toBe("in_progress");
    expect((await high()).total).toBe(3);
    expect(await issues.getMetrics(tenant, "APP")).toMatchObject({ total_issues: 10, open_issues: 8, done_issues: 2 });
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
});
