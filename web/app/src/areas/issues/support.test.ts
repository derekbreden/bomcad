import { describe, expect, it } from "vitest";
import { sampleIssues } from "./sampleIssues";
import { byUrgency, elapsed, followUp, nextContact, supportLog } from "./support";

const tenant = "sparkline";
describe("Support follow-ups", () => {
  it("puts missed promises and first replies ahead of scheduled work without resetting the clock on edits", async () => {
    const { issues } = sampleIssues("2026-12-15");
    const board = await issues.getBoard(tenant, "SUP");
    const now = Date.now();
    const rows = board.columns.flatMap(c => c.issues.map(i => followUp(i, now))).sort(byUrgency);
    expect(rows.map(r => [r.issue.key, r.label])).toEqual([
      ["SUP-4", "Update the customer"], ["SUP-2", "Send the first reply"],
      ["SUP-1", "Verify delivery"], ["SUP-3", "Waiting for customer"],
    ]);
    const first = rows[0];
    expect(first.late).toBe(true);
    expect(elapsed(first.due!, now)).toBe("45 min");
    expect(elapsed(now - 26 * 3600000, now)).toBe("1d 2h");
    const update = await issues.updateIssue(tenant, first.issue.key, {
      expected_version: first.issue.version, assignee_id: "You",
    });
    expect(followUp(update.issue, now).since).toBe(first.since);
    expect(nextContact(update.issue)?.by).toBe("Sam Bell");
    await expect(issues.updateIssue(tenant, first.issue.key, {
      expected_version: update.issue.version, custom_fields: {},
    })).rejects.toThrow();
    await expect(issues.createIssue(tenant, {
      project_key: "SUP", title: "Forged promise", custom_fields: { support_log: supportLog(first.issue) },
    })).rejects.toThrow();
  });

  it("requires delivery, records asking separately from confirmation, and retires the promise on closure", async () => {
    const { issues } = sampleIssues("2026-12-15");
    const key = "SUP-1";
    const { issue } = await issues.getIssue(tenant, key);
    const ask = { action: "ask" as const, note: "Requested a test page.", expected_version: issue.version };
    await expect(issues.recordContact(tenant, key, ask)).rejects.toThrow();
    const delivered = await issues.transitionIssue(tenant, key, {
      action: "Verify delivery", comment: "Installed 4.8", expected_version: issue.version,
    });
    expect(delivered.comments.every(c => c.internal_only)).toBe(true);
    const release = supportLog(delivered.issue).find(s => s.action === "Record release");
    expect(delivered.comments.find(c => c.id === release?.commentId)?.body).toContain("Portal 4.8");
    expect(nextContact(delivered.issue)?.next_step).toContain("Willow Court");
    expect(followUp(delivered.issue, Date.now()).label).toBe("Ask if it helped");
    await expect(issues.recordContact(tenant, key, ask)).rejects.toThrow();
    const asked = await issues.recordContact(tenant, key, { ...ask, expected_version: delivered.issue.version,
      next_step: "Call back", next_at: new Date(Date.now() + 600000).toISOString() });
    expect(followUp(asked.issue, Date.now()).waiting).toBe(true);
    expect(asked.issue.status).toBe("follow_up");
    const confirmed = await issues.transitionIssue(tenant, key, {
      action: "Confirm resolution", comment: "Confirmed legible print by phone.", expected_version: asked.issue.version,
    });
    expect(nextContact(confirmed.issue)).toBeUndefined();
    await expect(issues.recordContact(tenant, key, { ...ask, expected_version: confirmed.issue.version })).rejects.toThrow();
    const reopened = await issues.transitionIssue(tenant, key, {
      action: "Reopen", comment: "Another printer", expected_version: confirmed.issue.version,
    });
    expect(followUp(reopened.issue, Date.now())).toMatchObject({ waiting: false, closed: false, context: "Reopened" });
    expect(nextContact(reopened.issue)).toBeUndefined();
    expect(supportLog(reopened.issue).filter(s => s.next_step)).toHaveLength(2);
  });

  it("records changes of plan and protects the prior record", async () => {
    const { issues } = sampleIssues("2026-12-15");
    const key = "SUP-2";
    const { issue } = await issues.getIssue(tenant, key);
    const request = { expected_version: issue.version, action: "plan" as const, next_step: "Ring back", next_at: new Date().toISOString() };
    const plan = await issues.recordContact(tenant,key,request);
    const retry = { ...request, expected_version: plan.issue.version };
    for (const invalid of [request, retry, { ...retry, note: "Call", next_at: undefined }, { ...retry, note: "Call", next_step: " " }]) {
      await expect(issues.recordContact(tenant, key, invalid)).rejects.toThrow();
    }
    const moved = await issues.recordContact(tenant, key, { ...retry, note: "Asked to change time", next_step: "Call the office" });
    const withdrawn = await issues.recordContact(tenant, key, {
      action: "withdraw", note: "Already spoke to owner", expected_version: moved.issue.version,
    });
    expect(nextContact(withdrawn.issue)).toBeUndefined();
    expect(supportLog(withdrawn.issue).map(h => h.kind)).toEqual(["plan", "plan", "withdraw"]);
  });
});
