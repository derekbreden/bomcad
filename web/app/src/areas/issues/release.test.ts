import { describe, expect, it } from "vitest";
import type { IssueResolution, IssueSprint } from "../../api/issuesClient";
import { todayIsoDate } from "../../lib/format";
import { sampleIssues } from "./sampleIssues";
import { currentDecision, customerReply, releaseChanges, supportHandoff } from "./release";

function team() {
  const { issues } = sampleIssues("2026-12-15");
  const tenant = "company";
  const review = () => issues.releaseReview(tenant, "APP", "sprint-1");
  const issue = (key: string) => issues.getIssue(tenant, key);
  const resolve = async (key: string, resolution: IssueResolution, comment?: string) =>
    issues.transitionIssue(tenant, key, {
      expected_version: (await issue(key)).issue.version, action: "Resolve", resolution, comment,
    });
  const reopen = async (key: string) => issues.transitionIssue(tenant, key, {
    expected_version: (await issue(key)).issue.version, action: "Reopen",
  });
  const decide = (stamp: string, approved: boolean) =>
    issues.decideRelease(tenant, "APP", "sprint-1", { approved, stamp, reason: "Sensitive account context" });
  const handoff = async () => supportHandoff(await review(), (await issues.getBoard(tenant, "APP")).active_sprint as IssueSprint);
  return { issues, tenant, review, issue, resolve, reopen, decide, handoff };
}

describe("Software releases", () => {
  it("preserves a hold, its reports and owners while a deferred check still protects the fix", async () => {
    const { issues, tenant, review, resolve, reopen, decide, handoff, issue } = team();
    const pending = await review();
    expect(pending.tickets).toHaveLength(7);
    expect(pending.tickets.find(t => t.key === "APP-4")).toMatchObject({
      hold: "Waiting on APP-1", check: true, assignee_id: "Leo Park",
    });
    expect(pending.tickets.find(t => t.key === "APP-2")?.duplicate_of).toEqual(["APP-1"]);
    await expect(decide(pending.stamp, true)).rejects.toThrow(/verify/);
    const held = await decide(pending.stamp, false);
    expect(currentDecision(held)?.approved).toBe(false);
    await expect(decide(pending.stamp, false)).rejects.toThrow(/changed/);
    await issues.addComment(tenant, "APP-1", { internal_only: true, body: "Retest with account owner Ana." });
    const copy = await handoff();
    expect(copy).toContain("APP-2 · Follow APP-1");
    expect(customerReply(held, "APP-2")).not.toMatch(/APP|Maya|Oakridge|Leo|approved|Friday|private/i);
    expect(customerReply(held, "APP-1")).toContain("don’t have a confirmed date");
    expect(copy).toContain("APP-4 · Verification pending");
    expect(copy).not.toMatch(/Sensitive|Ana|Oakridge|Willow|Maya|Leo|Android|photos|https?|@/i);
    await issues.updateIssue(tenant, "APP-4", { expected_version: 1, sprint_id: "sprint-2" });
    await resolve("APP-2", "duplicate");
    await resolve("APP-1", "fixed");
    await resolve("APP-3", "wont_do");
    await resolve("APP-5", "done");
    await resolve("APP-7", "done");
    const wait = await review();
    expect(wait.can_go).toBe(false);
    expect(releaseChanges(wait)).toContain("APP-4 moved out");
    expect(currentDecision(wait)).toBeUndefined();
    await expect(resolve("APP-4", "done")).rejects.toThrow(/tested/);
    await resolve("APP-4", "done", "iPhone and Android each kept one image.");
    expect((await issue("APP-4")).comments.at(-1)?.internal_only).toBe(true);
    const ready = await review();
    expect(ready.can_go).toBe(true);
    await expect(decide(held.stamp, true)).rejects.toThrow(/changed/);
    const released = await decide(ready.stamp, true);
    expect(released.decisions).toHaveLength(2);
    expect(await handoff()).toContain("Approved for release");
    expect(customerReply(released, "APP-2")).toMatch(/approved.*confirm when/);
    expect(await handoff()).toContain("APP-3 · No fix");
    expect(await handoff()).not.toMatch(/Android|iPhone|Sensitive/);
    await reopen("APP-1");
    expect(releaseChanges(await review())).toContain("APP-1 reopened");
    expect(customerReply(await review(), "APP-2")).not.toMatch(/approved/);
    await resolve("APP-1", "fixed");
    expect((await review()).can_go).toBe(false);
    expect(await handoff()).not.toMatch(/Approved|passed/);
    await reopen("APP-4");
    await resolve("APP-4", "wont_do");
    expect((await review()).can_go).toBe(false);
  });

  it("keeps software subtasks open across sprints and leaves a distinct route to cancellation", async () => {
    const { issues, tenant, resolve, review } = team();
    const child = await issues.createIssue(tenant, {
      title: "Check the clock", parent_key: "APP-3", issue_type: "subtask", project_key: "APP", sprint_id: null,
    });
    expect((await review()).tickets.find(t => t.key === child.issue.key)).toMatchObject({ in_scope: false, hold: "Work open" });
    await expect(resolve("APP-3", "fixed")).rejects.toThrow(/subtasks/);
    await expect(resolve("APP-3", "done")).rejects.toThrow(/subtasks/);
    expect((await resolve("APP-3", "duplicate")).issue.resolution).toBe("duplicate");
  });

  it("follows each report through a pilot, a wider release and a withdrawal without sharing private evidence", async () => {
    const { issues, tenant, review, resolve, decide, handoff, reopen } = team();
    const date = todayIsoDate();
    const all = ["APP-1", "APP-2"];
    const pending = () => issues.releaseFollowUps(tenant, "APP");
    const deploy = (stamp: string, outcome: string, reports: string[], version = "1.4.1", day = date) =>
      issues.recordDeployment(tenant, "APP", "sprint-1", { stamp, date: day, version, reports, outcome,
        evidence: "Internal private logs", scope: "Oakridge account enabled" });
    const reply = (stamp: string, report: string, confirmed = true) =>
      issues.recordReleaseReply(tenant, "APP", "sprint-1", { stamp, date, channel: "phone", report,
        note: "Call private line", confirmed });
    await resolve("APP-2", "duplicate");
    await resolve("APP-1", "fixed");
    await resolve("APP-3", "fixed");
    await resolve("APP-5", "done");
    await resolve("APP-7", "done");
    await resolve("APP-4", "done", "Passed on both devices");
    const ready = await review();
    await expect(deploy(ready.stamp, "full", all)).rejects.toThrow();
    const go = await decide(ready.stamp, true);
    expect(go.delivery.reports.map(r => r.report)).toEqual(all);
    await expect(reply(go.stamp, "APP-1")).rejects.toThrow();
    await expect(deploy(go.stamp, "full", ["APP-2"])).rejects.toThrow();
    await expect(deploy(go.stamp, "partial", ["APP-3"])).rejects.toThrow();
    await expect(deploy(go.stamp, "full", all, "1.4 Oakridge")).rejects.toThrow();
    await expect(deploy(go.stamp, "full", all, "1", todayIsoDate(1))).rejects.toThrow();
    const pilot = await deploy(go.stamp, "partial", ["APP-2"]);
    expect(customerReply(pilot, "APP-2")).toContain("1.4.1");
    expect(customerReply(pilot, "APP-1")).not.toContain("1.4.1");
    expect(await pending()).toEqual([{ sprint_id: "sprint-1", ready: 1, corrections: 0, waiting: 1 }]);
    await expect(reply(go.stamp, "APP-2")).rejects.toThrow();
    await expect(reply(pilot.stamp, "APP-2", false)).rejects.toThrow();
    const answered = await reply(pilot.stamp, "APP-2");
    await expect(reply(answered.stamp, "APP-2")).rejects.toThrow();
    await expect(deploy(pilot.stamp, "full", all)).rejects.toThrow();
    const wider = await deploy(answered.stamp, "full", all);
    expect(wider.delivery.reports.map(r => r.state)).toEqual(["ready", "answered"]);
    expect(await handoff()).not.toMatch(/Oakridge|private|logs|Call|Passed on|account|Internal/i);
    expect(customerReply(wider, "APP-1")).not.toMatch(/Oakridge|private|logs|Call|APP-|account|Internal/i);
    const done = await reply(wider.stamp, "APP-1");
    expect(await pending()).toEqual([]);
    const failed = await deploy(done.stamp, "withdrawn", []);
    expect(customerReply(failed, "APP-2")).toMatch(/disregard/);
    expect((await pending())[0].corrections).toBe(2);
    const corrected = await reply(failed.stamp, "APP-1");
    expect(corrected.delivery.replies.at(-1)?.correction).toBe(true);
    expect((await pending())[0].corrections).toBe(1);
    const restored = await deploy(corrected.stamp, "full", all, "1.4.2");
    expect((await pending())[0].ready).toBe(2);
    await issues.completeSprint(tenant, "APP", "sprint-1");
    await issues.startSprint(tenant, "APP", "sprint-2");
    expect((await pending())[0].sprint_id).toBe("sprint-1");
    await expect(reply(restored.stamp, "APP-1")).rejects.toThrow();
    const final = await reply((await review()).stamp, "APP-1");
    await reopen("APP-1");
    await expect(reply(final.stamp, "APP-2")).rejects.toThrow();
    expect((await pending())[0].corrections).toBe(2);
    expect((await review()).delivery.can_record).toBe(false);
    expect(customerReply(await review(), "APP-2")).not.toContain("1.4.2");
  });

  it("tracks a standalone customer bug without treating every internal bug as a report", async () => {
    const { issue, issues, tenant, review } = team();
    const bug = (await issue("APP-3")).issue;
    await issues.updateIssue(tenant, bug.key, { expected_version: bug.version, labels: [...bug.labels, "Support"] });
    expect((await review()).delivery.reports.map(r => r.report)).toEqual(["APP-1", "APP-2", "APP-3"]);
  });
});
