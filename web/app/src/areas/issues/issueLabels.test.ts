import { describe, expect, it } from "vitest";
import { resolveIssueMemberName } from "./issueLabels";

const names = new Map([["local-owner", "Derek Bredensteiner"]]);

describe("who a ticket names", () => {
  it("shows a ticket an agent filed as the person's agent", () => {
    expect(resolveIssueMemberName("local-owner", names, "Team member")).toBe("Derek Bredensteiner");
    expect(resolveIssueMemberName("agent:local-owner", names, "Team member")).toBe("Derek Bredensteiner (Agent)");
  });

  it("marks an agent as one even when its person is no longer listed", () => {
    expect(resolveIssueMemberName("agent:0193b7c2-8a1e-7d10-9a4f-2b6c1e0d9f33", names, "Team member")).toBe("Team member (Agent)");
  });
});
