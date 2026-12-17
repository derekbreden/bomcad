import { describe, expect, it } from "vitest";
import { actorName, agentOf, asAgent } from "./actors";

const people = new Map([["local-owner", "Derek Bredensteiner"]]);
const personName = (id: string) => people.get(id);

describe("who did something", () => {
  it("names a person by their name", () => {
    expect(actorName("local-owner", personName)).toBe("Derek Bredensteiner");
  });

  it("names a person's agent as the person, marked as their agent", () => {
    expect(agentOf("agent:local-owner")).toBe("local-owner");
    expect(actorName("agent:local-owner", personName)).toBe("Derek Bredensteiner (Agent)");
    expect(asAgent("Team member")).toBe("Team member (Agent)");
  });

  it("leaves unknown people to the caller's fallback", () => {
    expect(actorName("someone-else", personName)).toBeUndefined();
    expect(actorName("agent:someone-else", personName)).toBeUndefined();
  });
});
