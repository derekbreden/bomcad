import { describe, expect, it } from "vitest";
import { DESTINATIONS } from "../types/domain";
import { addressOf, resolveRouteTarget } from "./routing";

describe("page addresses", () => {
  it("leads every page's address back to that page", () => {
    for (const dest of DESTINATIONS) {
      expect(resolveRouteTarget(addressOf(dest.id)).destination, addressOf(dest.id)).toBe(dest.id);
    }
  });
});
