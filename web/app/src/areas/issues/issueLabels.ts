import type {
  BoardKind,
  IssuePriority,
  IssueRelation,
  IssueResolution,
  IssueType,
  LinkedEntityKind,
  SprintState,
  StatusCategory,
  WorkflowPreset,
} from "../../api/issuesClient";
import type { DestinationId } from "../../types/domain";

export const ISSUE_TYPE_LABELS: Record<IssueType, string> = {
  epic: "Epic",
  story: "Story",
  task: "Task",
  bug: "Bug",
  subtask: "Subtask",
  change_request: "Change Request",
};

export const ISSUE_TYPE_SHORT_LABELS: Record<IssueType, string> = {
  epic: "Epic",
  story: "Story",
  task: "Task",
  bug: "Bug",
  subtask: "Subtask",
  change_request: "Change",
};

export const ISSUE_TYPE_OPTIONS: IssueType[] = [
  "task",
  "bug",
  "story",
  "epic",
  "change_request",
  "subtask",
];

export const PRIORITY_LABELS: Record<IssuePriority, string> = {
  highest: "Highest",
  high: "High",
  medium: "Medium",
  low: "Low",
  lowest: "Lowest",
};

export const PRIORITY_OPTIONS: IssuePriority[] = [
  "highest",
  "high",
  "medium",
  "low",
  "lowest",
];

export const RESOLUTION_LABELS: Record<IssueResolution, string> = {
  done: "Done",
  fixed: "Fixed",
  wont_do: "Won't Do",
  duplicate: "Duplicate",
  cannot_reproduce: "Cannot Reproduce",
  superseded: "Superseded",
};

export const RESOLUTION_OPTIONS: IssueResolution[] = [
  "done",
  "fixed",
  "wont_do",
  "duplicate",
  "cannot_reproduce",
  "superseded",
];

export const RELATION_LABELS: Record<IssueRelation, string> = {
  blocks: "Blocks",
  is_blocked_by: "Is blocked by",
  relates_to: "Relates to",
  duplicates: "Duplicates",
  clones: "Clones",
  causes: "Causes",
  caused_by: "Caused by",
};

export const RELATION_OPTIONS: IssueRelation[] = [
  "relates_to",
  "blocks",
  "is_blocked_by",
  "duplicates",
  "causes",
  "caused_by",
  "clones",
];

export const LINKED_ENTITY_LABELS: Record<LinkedEntityKind, string> = {
  part: "Part",
  eco: "ECO",
  ncr: "NCR",
  capa: "CAPA",
  work_order: "Work Order",
  sales_order: "Sales Order",
  purchase_order: "Purchase Order",
  customer: "Customer",
  drawing: "Drawing",
  cad_file: "CAD File",
  journal_entry: "Journal Entry",
  url: "External URL",
};

export const LINKED_ENTITY_OPTIONS: LinkedEntityKind[] = [
  "part",
  "eco",
  "ncr",
  "capa",
  "work_order",
  "sales_order",
  "purchase_order",
  "customer",
  "drawing",
  "cad_file",
  "journal_entry",
  "url",
];

export const BOARD_KIND_LABELS: Record<BoardKind, string> = {
  kanban: "Kanban",
  scrum: "Scrum",
};

export const SPRINT_STATE_LABELS: Record<SprintState, string> = {
  planned: "Planned",
  active: "Active",
  completed: "Completed",
};

export const STATUS_CATEGORY_LABELS: Record<StatusCategory, string> = {
  todo: "To Do",
  in_progress: "In Progress",
  done: "Done",
};

export const WORKFLOW_PRESET_SPECS: Array<{
  value: WorkflowPreset;
  label: string;
  summary: string;
  columns: string[];
}> = [
  {
    value: "standard",
    label: "Standard",
    summary: "General product, manufacturing, and cross-functional work",
    columns: ["Backlog", "To Do", "In Progress", "In Review", "Blocked", "Done", "Cancelled"],
  },
  {
    value: "engineering_quality",
    label: "Engineering & Quality",
    summary: "Design investigations, verification, and MRB / CCB sign-off",
    columns: ["Triage", "Investigating", "In Design", "Verification", "MRB / CCB Review", "Closed"],
  },
  {
    value: "customer_escalation",
    label: "Customer Escalation",
    summary: "Order blockers, field issues, and customer follow-ups",
    columns: ["New", "Triaged", "In Progress", "Waiting on Customer", "Resolved", "Closed"],
  },
];

export function formatIssueStatusLabel(statusKey: string, statusNames?: Map<string, string>): string {
  const mapped = statusNames?.get(statusKey);
  if (mapped) return mapped;
  return statusKey
    .split(/[_\s-]+/)
    .filter(Boolean)
    .map((part) => (part.toLowerCase() === "mrb" || part.toLowerCase() === "ccb" ? part.toUpperCase() : part[0].toUpperCase() + part.slice(1)))
    .join(" ");
}

export function priorityTone(priority: IssuePriority): "danger" | "warn" | "neutral" | "muted" {
  if (priority === "highest") return "danger";
  if (priority === "high") return "warn";
  if (priority === "medium") return "neutral";
  return "muted";
}

export function statusCategoryColor(category: StatusCategory, statusKey?: string): string {
  const key = (statusKey ?? "").toLowerCase();
  if (key === "rejected" || key === "cancelled" || key === "canceled" || key === "wont_do") {
    return "var(--ink-faint, var(--text-muted))";
  }
  if (category === "done") return "var(--success, #16a34a)";
  if (category === "in_progress") return "#3b82f6";
  return "var(--text-muted)";
}

export function formatShortIssueDate(iso?: string | null): string {
  if (!iso) return "";
  const datePart = iso.slice(0, 10);
  const parts = datePart.split("-").map(Number);
  if (parts.length !== 3 || parts.some((n) => !Number.isFinite(n))) return iso;
  const d = new Date(Date.UTC(parts[0], parts[1] - 1, parts[2]));
  return d.toLocaleDateString("en-US", {
    month: "short",
    day: "numeric",
    timeZone: "UTC",
  });
}

export function isIssueOverdue(dueDate?: string | null, category?: StatusCategory): boolean {
  if (!dueDate || category === "done") return false;
  const today = new Date().toISOString().slice(0, 10);
  return dueDate.slice(0, 10) < today;
}

export function formatDurationMinutes(minutes?: number | null): string {
  if (!minutes || minutes <= 0) return "0h";
  const hrs = Math.floor(minutes / 60);
  const mins = minutes % 60;
  if (hrs === 0) return `${mins}m`;
  if (mins === 0) return `${hrs}h`;
  return `${hrs}h ${mins}m`;
}

export function parseDurationToMinutes(raw: string): number | null {
  const s = raw.trim().toLowerCase();
  if (!s) return null;
  if (/^\d+$/.test(s)) return Number.parseInt(s, 10);
  const hm = s.match(/^(?:(\d+(?:\.\d+)?)\s*h(?:r|rs|our|ours)?)?\s*(?:(\d+)\s*m(?:in|ins|inute|inutes)?)?$/);
  if (hm && (hm[1] || hm[2])) {
    const hours = hm[1] ? Number.parseFloat(hm[1]) : 0;
    const mins = hm[2] ? Number.parseInt(hm[2], 10) : 0;
    const total = Math.round(hours * 60 + mins);
    return Number.isFinite(total) && total >= 0 ? total : null;
  }
  const days = s.match(/^(\d+(?:\.\d+)?)\s*d(?:ay|ays)?$/);
  if (days) {
    const total = Math.round(Number.parseFloat(days[1]) * 8 * 60);
    return Number.isFinite(total) && total >= 0 ? total : null;
  }
  return null;
}

export interface ParsedQueryHints {
  type?: string;
  priority?: string;
  status?: string;
  linkedEntity?: string;
  orderBy?: { field: string; dir: "asc" | "desc" };
}

const QUERY_OP_SYMBOLS: Record<string, string> = {
  ">=": "≥",
  "<=": "≤",
  "!=": "≠",
  "=": "",
  "~": "~",
};

function formatClauseValue(field: string, rawVal: string, statusNames?: Map<string, string>): string {
  const clean = rawVal.replace(/^['"]|['"]$/g, "").trim();
  const lower = clean.toLowerCase();
  if (field === "priority" && lower in PRIORITY_LABELS) return PRIORITY_LABELS[lower as IssuePriority];
  if (field === "type" && lower in ISSUE_TYPE_LABELS) return ISSUE_TYPE_LABELS[lower as IssueType];
  if (field === "status") return formatIssueStatusLabel(lower, statusNames);
  return clean;
}

export function parseStructuredQueryHints(query: string, statusNames?: Map<string, string>): ParsedQueryHints {
  const hints: ParsedQueryHints = {};
  const clauseRe = /\b(type|priority|status|linked_entity)\s*(>=|<=|!=|=|~)\s*("[^"]+"|'[^']+'|[^\s)]+)/gi;
  let m: RegExpExecArray | null;
  while ((m = clauseRe.exec(query)) !== null) {
    const field = m[1].toLowerCase();
    const op = QUERY_OP_SYMBOLS[m[2]] ?? m[2];
    const val = formatClauseValue(field, m[3], statusNames);
    const formatted = op ? `${op} ${val}` : val;
    if (field === "type") hints.type = formatted;
    else if (field === "priority") hints.priority = formatted;
    else if (field === "status") hints.status = formatted;
    else if (field === "linked_entity") hints.linkedEntity = formatted;
  }
  const orderMatch = query.match(/\bORDER\s+BY\s+([a-z_]+)(?:\s+(ASC|DESC))?/i);
  if (orderMatch) {
    hints.orderBy = {
      field: orderMatch[1].toLowerCase(),
      dir: (orderMatch[2]?.toLowerCase() === "desc" ? "desc" : "asc"),
    };
  }
  return hints;
}

export function formatLeadTimeHours(
  hours: number | null | undefined,
  resolvedCount: number,
): { value: string; sub: string } {
  if (resolvedCount < 3 || hours == null || !Number.isFinite(hours)) {
    return { value: "—", sub: "Needs 3+ resolved" };
  }
  if (hours < 1) {
    return { value: `${Math.max(1, Math.round(hours * 60))} min`, sub: "Created to resolved" };
  }
  if (hours < 48) {
    return { value: `${hours.toFixed(1)}h`, sub: "Created to resolved" };
  }
  return { value: `${(hours / 24).toFixed(1)}d`, sub: "Created to resolved" };
}

export function formatShortSprintName(name: string): string {
  const trimmed = name.trim();
  const sep = trimmed.indexOf(" · ");
  if (sep > 0) return trimmed.slice(0, sep);
  const dash = trimmed.indexOf(" - ");
  if (dash > 0) return trimmed.slice(0, dash);
  return trimmed;
}

export function formatAttachmentBytes(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes <= 0) return "0 B";
  if (bytes >= 1024 * 1024) return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
  if (bytes >= 1024) return `${Math.round(bytes / 1024)} KB`;
  return `${bytes} B`;
}

const UUID_REGEX =
  /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;

export function resolveIssueMemberName(
  userId: string | null | undefined,
  memberNames: Map<string, string>,
  fallback = "Unassigned",
): string {
  const clean = (userId ?? "").trim();
  if (!clean) return fallback;
  const known = memberNames.get(clean) ?? memberNames.get(clean.toLowerCase());
  if (known) return known;
  if (UUID_REGEX.test(clean)) return "Team member";
  return clean;
}

export function memberInitials(name: string): string {
  const cleaned = name.replace(/\s*\([^)]*\)\s*/g, " ").trim();
  const words = cleaned.split(/\s+/).filter(Boolean);
  if (words.length === 0) return "?";
  if (words.length === 1) return words[0].slice(0, 2).toUpperCase();
  return `${words[0][0]}${words[words.length - 1][0]}`.toUpperCase();
}

export interface BomcadEntityNavigationTarget {
  destination: DestinationId;
  hints?: Record<string, string>;
  externalUrl?: string;
}

export function resolveLinkedEntityRoute(
  kind: LinkedEntityKind,
  entityId: string,
): BomcadEntityNavigationTarget | null {
  const id = entityId.trim();
  if (!id) return null;
  switch (kind) {
    case "part":
    case "cad_file":
    case "drawing":
      return { destination: "eng.parts", hints: { "bomcad.parts.focusPartId": id } };
    case "eco":
      return { destination: "eng.eco", hints: { "bomcad.eco.focusEcoId": id } };
    case "ncr":
      return {
        destination: "ops.quality",
        hints: { "bomcad.quality.tab": "ncrs", "bomcad.quality.focusNcrId": id },
      };
    case "capa":
      return {
        destination: "ops.quality",
        hints: { "bomcad.quality.tab": "capas", "bomcad.quality.focusCapaId": id },
      };
    case "work_order":
      return {
        destination: "ops.mes",
        hints: { "bomcad.mes.focusWorkOrderId": id, "bomcad.mes.viewMode": "table" },
      };
    case "sales_order":
      return {
        destination: "ops.sales",
        hints: { "bomcad.sales.tab": "orders", "bomcad.sales.focusOrderId": id },
      };
    case "customer":
      return {
        destination: "ops.sales",
        hints: { "bomcad.sales.tab": "customers" },
      };
    case "purchase_order":
      return {
        destination: "ops.inventory",
        hints: { "bomcad.inventory.tab": "purchasing", "bomcad.inventory.focusPoId": id },
      };
    case "journal_entry":
      return { destination: "books.reports" };
    case "url":
      if (/^https?:\/\//i.test(id)) {
        return { destination: "ops.issues", externalUrl: id };
      }
      return null;
    default:
      return null;
  }
}

export function formatActivityAction(
  action: string,
  field?: string | null,
  oldValue?: string | null,
  newValue?: string | null,
  memberNames?: Map<string, string>,
): string {
  const mapVal = (raw?: string | null) => {
    if (!raw) return "none";
    if (field === "assignee_id" && memberNames) {
      return resolveIssueMemberName(raw, memberNames, "Unassigned");
    }
    return raw.replace(/_/g, " ");
  };

  if (action === "created") return "created this issue";
  if (action === "transitioned") {
    return `moved status from ${mapVal(oldValue)} to ${mapVal(newValue)}`;
  }
  if (action === "commented") return "posted a comment";
  if (action === "linked") return `added link ${newValue ?? ""}`.trim();
  if (action === "unlinked") return `removed link ${oldValue ?? ""}`.trim();
  if (action === "attached") return `attached ${newValue ?? "a file"}`;
  if (action === "attachment_deleted") return `removed attachment ${oldValue ?? ""}`.trim();
  if (field) {
    const label = field.replace(/_id$/, "").replace(/_/g, " ");
    return `updated ${label} from ${mapVal(oldValue)} to ${mapVal(newValue)}`;
  }
  return action.replace(/_/g, " ");
}

export async function fileToBase64Payload(file: File): Promise<string> {
  return new Promise((resolve, reject) => {
    const reader = new FileReader();
    reader.onload = () => {
      const raw = typeof reader.result === "string" ? reader.result : "";
      const idx = raw.indexOf(";base64,");
      resolve(idx >= 0 ? raw.slice(idx + 8) : raw);
    };
    reader.onerror = () => reject(new Error("Could not read selected file"));
    reader.readAsDataURL(file);
  });
}
