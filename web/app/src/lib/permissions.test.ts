import { describe, expect, it } from "vitest";
import { FULL_CAPABILITIES, type CapabilityMap } from "../types/domain";
import { memberAccess, normalizeRoleList } from "./memberRoles";
import { canRaiseEscalation, departmentsOf, holdsRole, isReadOnlyMember } from "./permissions";

const NONE: CapabilityMap = Object.fromEntries(
  Object.keys(FULL_CAPABILITIES).map((key) => [key, false]),
) as unknown as CapabilityMap;

const only = (caps: Partial<CapabilityMap>): CapabilityMap => ({ ...NONE, ...caps });

describe("role rules", () => {
  it("shows the company roles once under the same names used to assign them", () => {
    expect(memberAccess(true, [])).toBe("Administrator · This computer");
    expect(memberAccess(false, ["sales", "SalesRep", "planner"])).toBe("Sales representative, Planner");
    expect(normalizeRoleList(["viewer", "read_only", "QualityInspector"])).toEqual(["auditor", "quality_inspector"]);
  });

  it("places each member in the queues their role works", () => {
    expect(departmentsOf(FULL_CAPABILITIES)).toEqual([
      "finance",
      "engineering",
      "operations",
      "quality",
      "sales",
    ]);
    expect(departmentsOf(only({ can_write_sales: true, can_write_draft: true }))).toEqual(["sales"]);
    // Signing off an ECO does not put a planner in engineering's queue.
    expect(
      departmentsOf(only({ can_edit_planning_params: true, can_review_eco: true, can_write_draft: true })),
    ).toEqual(["operations"]);
  });

  it("matches explicit roles by name and otherwise by what the role carries", () => {
    const planner = only({ can_edit_planning_params: true, can_write_draft: true });
    expect(holdsRole("Planner", planner, [])).toBe(true);
    expect(holdsRole("accountant", planner, [])).toBe(false);
    expect(holdsRole("sales_rep", planner, ["SalesRep"])).toBe(true);
    expect(holdsRole("accountant", planner, ["SalesRep"])).toBe(false);
  });

  it("reads auditors and roles without write access as read-only", () => {
    expect(isReadOnlyMember(only({ can_read_all: true }), ["auditor"])).toBe(true);
    expect(isReadOnlyMember(only({ can_read_all: true }), [])).toBe(true);
    expect(isReadOnlyMember(only({ can_write_draft: true, can_write_sales: true }), ["sales_rep"])).toBe(false);
    expect(canRaiseEscalation(only({ can_read_all: true }), ["auditor"])).toBe(false);
    expect(canRaiseEscalation(only({ can_write_draft: true, can_write_sales: true }), ["sales_rep"])).toBe(true);
  });
});
