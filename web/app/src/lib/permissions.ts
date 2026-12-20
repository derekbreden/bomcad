import type { CapabilityMap } from "../types/domain";

/** The departments work is routed between: escalations, approvals and attention counts. */
export type Department = "finance" | "engineering" | "operations" | "quality" | "sales";

/** `SalesRep`, `sales-rep` and `sales_rep` are one role. */
export function normalizeRoleKey(raw: string): string {
  return raw
    .trim()
    .replace(/([a-z0-9])([A-Z])/g, "$1_$2")
    .toLowerCase()
    .replace(/[^a-z0-9]+/g, "_")
    .replace(/^_+|_+$/g, "");
}

/** A member who reads everything and changes nothing: an auditor, or a role without write access. */
export function isReadOnlyMember(caps: CapabilityMap, roles: readonly string[]): boolean {
  if (caps.is_admin) return false;
  const normalized = roles.map(normalizeRoleKey).filter(Boolean);
  if (normalized.length > 0 && normalized.every((r) => r === "auditor")) return true;
  return !caps.is_agent && !caps.can_write_draft;
}

/**
 * Whether the signed-in member acts as `required` (a role key such as `accountant` or
 * `quality_inspector`). Members with explicit roles are matched by role; otherwise by the
 * capabilities that role carries.
 */
export function holdsRole(required: string, caps: CapabilityMap, roles: readonly string[]): boolean {
  if (caps.is_admin) return true;
  const want = normalizeRoleKey(required);
  const normalized = roles.map(normalizeRoleKey).filter(Boolean);
  if (normalized.includes("admin")) return true;
  if (normalized.length > 0) return normalized.includes(want);
  switch (want) {
    case "accountant":
      return caps.can_post_journal || caps.can_manage_finance_master;
    case "engineer":
      return caps.can_approve_eco || caps.can_edit_engineering_master;
    case "buyer":
      return caps.can_approve_po || caps.can_manage_procurement;
    case "planner":
      return caps.can_edit_planning_params || caps.can_release_production;
    case "quality_inspector":
      return caps.can_manage_quality;
    case "warehouse_operator":
      return caps.can_post_stock;
    case "shop_floor_operator":
      return caps.can_release_production && caps.can_post_stock;
    case "sales_rep":
      return caps.can_write_sales;
    case "cashier":
      return caps.can_write_sales && caps.can_post_stock && caps.can_collect_payment;
    default:
      return false;
  }
}

/** The departments whose queues the member works. Admins work every queue. */
export function departmentsOf(caps: CapabilityMap): Department[] {
  if (caps.is_admin) return ["finance", "engineering", "operations", "quality", "sales"];
  const out: Department[] = [];
  if (caps.can_manage_finance_master || caps.can_post_journal || caps.can_manage_credit_and_blocks) {
    out.push("finance");
  }
  if (caps.can_edit_engineering_master) out.push("engineering");
  if (
    caps.can_edit_planning_params ||
    caps.can_manage_procurement ||
    caps.can_post_stock ||
    caps.can_release_production
  ) {
    out.push("operations");
  }
  if (caps.can_manage_quality) out.push("quality");
  if (caps.can_write_sales) out.push("sales");
  return out;
}

/** Whether the member may raise an escalation into another department's queue. */
export function canRaiseEscalation(caps: CapabilityMap, roles: readonly string[]): boolean {
  if (caps.is_agent || isReadOnlyMember(caps, roles)) return false;
  return caps.can_write_draft || departmentsOf(caps).length > 0;
}
