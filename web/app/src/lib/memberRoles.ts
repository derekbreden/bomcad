import { formatEnumLabel } from "./enumLabels";
import { normalizeRoleKey } from "./permissions";

const roleNames: Record<string, string> = {
  admin: "Administrator",
  engineer: "Engineer",
  quality_inspector: "Quality inspector",
  planner: "Planner",
  buyer: "Buyer",
  accountant: "Accountant",
  sales_rep: "Sales representative",
  cashier: "Cashier",
  shop_floor_operator: "Shop floor operator",
  warehouse_operator: "Warehouse operator",
  auditor: "Auditor (read-only)",
};

export const memberRoles = Object.keys(roleNames);

export function canonicalRoleKey(role: string): string {
  const key = normalizeRoleKey(role);
  switch (key) {
    case "admin":
    case "administrator":
    case "owner":
      return "admin";
    case "engineer":
    case "engineering":
      return "engineer";
    case "quality":
    case "quality_inspector":
    case "qa":
      return "quality_inspector";
    case "planner":
    case "manufacturing":
    case "mfg":
      return "planner";
    case "buyer":
    case "purchasing":
    case "procurement":
      return "buyer";
    case "accountant":
    case "finance":
      return "accountant";
    case "sales_rep":
    case "sales":
      return "sales_rep";
    case "cashier":
    case "counter_clerk":
    case "clerk":
      return "cashier";
    case "operator":
    case "shop_floor_operator":
    case "shop_floor":
      return "shop_floor_operator";
    case "warehouse":
    case "warehouse_operator":
    case "warehouse_clerk":
      return "warehouse_operator";
    case "viewer":
    case "auditor":
    case "read_only":
      return "auditor";
    default:
      return key;
  }
}

export function normalizeRoleList(roles: readonly string[]): string[] {
  return [...new Set(roles.map(canonicalRoleKey).filter(Boolean))];
}

export function formatRoleLabel(role: string): string {
  return roleNames[canonicalRoleKey(role)] ?? formatEnumLabel(role);
}

export function memberAccess(localOwner: boolean, roles: readonly string[]): string {
  if (localOwner) return "Administrator · This computer";
  return normalizeRoleList(roles).map(formatRoleLabel).join(", ");
}
