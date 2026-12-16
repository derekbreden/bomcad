import { describe, expect, it } from "vitest";
import type { IssueResolution, IssueSprint } from "../../api/issuesClient";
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
    expect(customerReply(held, "APP-1")).toBe("");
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
});
