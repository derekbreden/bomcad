import { useCallback, useEffect, useMemo, useRef, useState, type CSSProperties, type ReactNode } from "react";
import { useInfiniteQuery, useQuery, useQueryClient } from "@tanstack/react-query";
import { ArrowDown, ArrowRightLeft, ArrowUp, Check, CheckSquare, ChevronDown, GripVertical, HelpCircle, Plus, Search, Settings2 } from "lucide-react";
import {
  type BoardColumn, type BoardView, type IssueFilterParams, type IssuePriority,
  type IssueProject, type IssueRecord, type IssueSprint, type IssueType, type LinkedEntityKind,
  type ProjectMetrics, type PurchaseBudget, type StatusCategory, type WorkflowPreset,
} from "../../api/issuesClient";
import { useQueryErrorToast } from "../../api/useQueryErrorToast";
import { requestedStart } from "../../lib/studios";
import { inBrowserSample } from "../../lib/browserSample";
import { projectMembers, workBoard } from "./work";
import { issueHash } from "./ticketAddress";
import { usePageAddress } from "../../lib/usePageAddress";
import { blockerText, needsBlockerCleared, startsHere } from "./ticketActions";
import { countOf, todayIsoDate } from "../../lib/format";
import { ticketMatch } from "./ticketSearch";
import { consumeNavHint, useNavHintListener } from "../../lib/navHints";
import { useAppState, useCapabilities } from "../../state/AppStateContext";
import { outsideSprint } from "./release";
import { ReleasePanel } from "./ReleaseReview";
import { SupportDesk } from "./SupportDesk";
import { PurchaseCard } from "./PurchaseDecision";
import { budgetFor, purchase } from "./purchase";
import { PurchaseBudgets, usePurchaseBudgets } from "./PurchaseBudgets";
import { IssueDetailDrawer } from "./IssueDetailDrawer";
import { CompleteSprintModal, CreateIssueModal, CreateProjectModal, CreateSprintModal, ProjectSettingsModal } from "./IssueModals";
import {
  followsPreset, formatIssueStatusLabel, formatLeadTimeHours, formatShortIssueDate, formatShortSprintName, isIssueOverdue,
  ISSUE_TYPE_LABELS, ISSUE_TYPE_OPTIONS, ISSUE_TYPE_SHORT_LABELS, LINKED_ENTITY_LABELS,
  parseStructuredQueryHints, PRIORITY_LABELS, PRIORITY_OPTIONS, priorityTone, resolveIssueMemberName,
  RESOLUTION_LABELS, STATUS_CATEGORY_LABELS, statusCategoryColor,
} from "./issueLabels";

type IssuesTab = "follow-ups" | "board" | "budgets" | "release" | "backlog" | "list" | "metrics";
type ListSortKey = "key" | "title" | "priority" | "status" | "due" | "points";

const LIST_LINKED_ENTITY_KINDS: LinkedEntityKind[] = [
  "part", "eco", "ncr", "capa", "work_order", "service_visit", "sales_order", "purchase_order",
];
const QUERY_EXAMPLES = [
  "priority >= high AND status != done",
  "blocked = true",
  "assignee = unassigned",
  "linked_entity = eco:ECO-2026-0001",
  "type = bug ORDER BY due ASC",
];
const STATUS_CATEGORIES: StatusCategory[] = ["todo", "in_progress", "done"];
const PRIORITY_RANK: Record<IssuePriority, number> = { highest: 5, high: 4, medium: 3, low: 2, lowest: 1 };

const S: Record<string, CSSProperties> = {
  stack: { display: "flex", flexDirection: "column", gap: 14, minWidth: 0 },
  stackSm: { display: "flex", flexDirection: "column", gap: 10, minWidth: 0 },
  row: { display: "flex", alignItems: "center", gap: 8, flexWrap: "wrap", minWidth: 0 },
  between: { display: "flex", alignItems: "center", justifyContent: "space-between", gap: 8, flexWrap: "wrap" },
  dot: { width: 6, height: 6, borderRadius: "50%", flexShrink: 0 },
  sprintBar: { display: "flex", alignItems: "center", justifyContent: "space-between", flexWrap: "wrap", gap: 10, padding: "7px 12px", borderRadius: "var(--radius-md)", border: "1px solid var(--line-default)", background: "var(--bg-subtle)" },
  boardWrap: { position: "relative", minWidth: 0 },
  boardRow: { display: "flex", gap: 10, overflowX: "auto", paddingBottom: 8, alignItems: "flex-start", maxWidth: "100%" },
  // A stage holding issues takes the width; an empty one is a header that takes a drop.
  column: { minWidth: 220, maxWidth: 380, flex: "1 0 220px", background: "var(--bg-subtle)", borderRadius: 8, padding: 10, display: "flex", flexDirection: "column", gap: 8, transition: "border-color 110ms ease" },
  emptyColumn: { flex: "0 0 auto", minWidth: 112, background: "transparent", borderRadius: 8, padding: "8px 10px", display: "flex", flexDirection: "column", gap: 8, transition: "border-color 110ms ease" },
  dropZone: { height: 56, borderRadius: 6, border: "1px dashed var(--line-control)" },
  card: { background: "var(--bg-elevated)", border: "1px solid var(--line-default)", borderRadius: 6, padding: "10px 11px", display: "flex", flexDirection: "column", gap: 6, cursor: "pointer", boxShadow: "var(--shadow-btn)" },
  // Key, type and priority wrap onto a second line rather than run into each other.
  cardHead: { display: "flex", alignItems: "center", flexWrap: "wrap", columnGap: 6, rowGap: 2, minWidth: 0 },
  cardTitle: { fontSize: "var(--fs-sm)", fontWeight: 500, color: "var(--ink-primary)", lineHeight: 1.38, display: "-webkit-box", WebkitLineClamp: 3, WebkitBoxOrient: "vertical", overflow: "hidden" },
  pill: { fontSize: 11, color: "var(--ink-secondary)", background: "var(--bg-subtle)", border: "1px solid var(--line-default)", borderRadius: 4, padding: "1px 6px", whiteSpace: "nowrap" },
  groupBox: { border: "1px solid var(--line-default)", borderRadius: "var(--radius-md)", background: "var(--bg-ground)", overflow: "hidden", transition: "border-color 110ms ease" },
  groupHead: { display: "flex", alignItems: "center", justifyContent: "space-between", flexWrap: "wrap", gap: 12, padding: "9px 14px", background: "var(--bg-subtle)" },
  metricStrip: { display: "grid", gridTemplateColumns: "repeat(auto-fit, minmax(min(123px, 100%), 1fr))", border: "1px solid var(--line-default)", borderRadius: "var(--radius-md)", background: "var(--bg-ground)", overflow: "hidden" },
  barTrack: { height: 4, borderRadius: 999, background: "var(--bg-subtle)", overflow: "hidden" },
  emptyBox: { margin: "56px auto", maxWidth: 480, textAlign: "center", display: "flex", flexDirection: "column", alignItems: "center", gap: 12 },
  emptyIcon: { width: 44, height: 44, borderRadius: 10, border: "1px solid var(--line-default)", background: "var(--bg-subtle)", display: "grid", placeItems: "center", color: "var(--ink-secondary)" },
  helpBox: { padding: "10px 12px", borderRadius: "var(--radius-md)", border: "1px solid var(--line-default)", background: "var(--bg-subtle)", display: "flex", flexDirection: "column", gap: 6, fontSize: "var(--fs-xs)", color: "var(--ink-secondary)" },
  menuPopover: { position: "fixed", zIndex: 80, minWidth: 220, maxWidth: 280, background: "var(--bg-elevated)", border: "1px solid var(--line-default)", borderRadius: "var(--radius-md)", boxShadow: "0 8px 24px rgba(15, 23, 42, 0.14)", padding: 4, display: "flex", flexDirection: "column", gap: 2 },
  menuItem: { display: "flex", alignItems: "center", justifyContent: "space-between", gap: 8, width: "100%", padding: "6px 9px", border: "none", background: "transparent", borderRadius: "var(--radius-sm)", fontSize: "var(--fs-xs)", color: "var(--ink-primary)", cursor: "pointer", textAlign: "left" },
  scrollCue: { position: "absolute", right: 0, top: 0, bottom: 8, width: 44, pointerEvents: "none", background: "linear-gradient(to right, transparent, var(--bg-ground))", display: "flex", alignItems: "flex-start", justifyContent: "flex-end", paddingTop: 10, paddingRight: 4 },
};

const isStructuredIssueQuery = (raw: string) =>
  /^(?:(?:project|blocked|status|category|status_category|type|issue_type|priority|assignee|reporter|sprint|label|component|parent|linked_entity|text)\s*(?:!?=|>=|<=|~)|order\s+by\b)/i.test(raw);
const formatDateRange = (start?: string | null, end?: string | null) => {
  const s = formatShortIssueDate(start);
  const e = formatShortIssueDate(end);
  return s && e ? `${s} – ${e}` : s || e || "";
};
const cleanGoal = (goal?: string | null) => (goal ?? "").trim().replace(/\.+$/, "");

function PriorityLabel({ priority }: { priority: IssuePriority }) {
  const tone = priorityTone(priority);
  const dot = tone === "danger" ? "var(--err-dot)" : tone === "warn" ? "var(--warn-dot)" : "var(--neutral-dot)";
  const ink = tone === "danger" ? "var(--err-ink)" : tone === "warn" ? "var(--warn-ink)" : "var(--ink-muted)";
  return (
    <span style={{ display: "inline-flex", alignItems: "center", gap: 5, fontSize: "var(--fs-xs)", fontWeight: priority === "highest" || priority === "high" ? 500 : 450, color: ink, whiteSpace: "nowrap", lineHeight: 1.2 }}>
      <span style={{ ...S.dot, background: dot }} />
      {PRIORITY_LABELS[priority]}
    </span>
  );
}

function StatusLabel({ statusKey, category, statusNames }: { statusKey: string; category: StatusCategory; statusNames: Map<string, string> }) {
  return (
    <span style={{ display: "inline-flex", alignItems: "center", gap: 6, fontSize: "var(--fs-sm)", color: "var(--ink-secondary)", whiteSpace: "nowrap", lineHeight: 1.2 }}>
      <span style={{ ...S.dot, background: statusCategoryColor(category, statusKey) }} />
      {formatIssueStatusLabel(statusKey, statusNames)}
    </span>
  );
}

function Assignee({ userId, memberNames }: { userId?: string | null; memberNames: Map<string, string> }) {
  const name = resolveIssueMemberName(userId, memberNames);
  return <span title={name} style={{ fontSize: "var(--fs-xs)", color: userId ? "var(--ink-secondary)" : "var(--ink-muted)", overflowWrap: "anywhere" }}>{name}</span>;
}

function DistributionColumn({ title, rows, total }: { title: string; rows: Array<{ key: string; label: string; count: number; color?: string }>; total: number }) {
  return (
    <div className="card">
      <div className="card-header"><h3 className="card-title">{title}</h3></div>
      <div className="card-body" style={S.stackSm}>
        {rows.map((row) => {
          const pct = total > 0 ? Math.min(100, Math.round((row.count / total) * 100)) : 0;
          return (
            <div key={row.key} style={{ display: "flex", flexDirection: "column", gap: 4 }}>
              <div style={S.between}>
                <span style={{ fontSize: "var(--fs-sm)", color: "var(--ink-secondary)" }}>{row.label}</span>
                <span className="num" style={{ fontSize: "var(--fs-xs)", color: "var(--ink-muted)" }}>{row.count}</span>
              </div>
              <div style={S.barTrack}>
                <div style={{ width: `${pct}%`, height: "100%", borderRadius: 999, background: row.color ?? "var(--ink-muted)", transition: "width 140ms ease" }} />
              </div>
            </div>
          );
        })}
      </div>
    </div>
  );
}

function Decision({ issue }: { issue: IssueRecord }) {
  if (issue.blocked_by?.length) {
    return <div className="work-hold" style={{ whiteSpace: "normal", overflowWrap: "anywhere" }}>{blockerText(issue)}</div>;
  }
  const result = issue.resolution;
  if (!result || result === "done") return null;
  const declined = result === "declined" || result === "wont_do";
  return <div className={declined ? "cell-muted" : "work-state"}>{RESOLUTION_LABELS[result]}</div>;
}

function BoardTab({
  narrow, totals, project, board, budgets, sprints, selectedSprintId, onSelectSprintId, memberNames, canWrite,
  onSelectIssue, onDropIssue, onStartSprint, onOpenCreateSprint, onOpenCompleteSprint, startingSprintId,
}: {
  narrow: boolean; budgets?: PurchaseBudget[]; totals: ReactNode; project: IssueProject; board: BoardView | undefined; sprints: IssueSprint[]; selectedSprintId: string;
  onSelectSprintId: (id: string) => void; memberNames: Map<string, string>; canWrite: boolean;
  onSelectIssue: (key: string) => void; onDropIssue: (issue: IssueRecord, targetStatus: string) => void;
  onStartSprint: (sprint: IssueSprint) => void; onOpenCreateSprint: () => void;
  onOpenCompleteSprint: (sprint: IssueSprint) => void; startingSprintId: string | null;
}) {
  const [draggingKey, setDraggingKey] = useState<string | null>(null);
  const [dragOverStatus, setDragOverStatus] = useState<string | null>(null);
  const [overflowRight, setOverflowRight] = useState(false);
  const draggingIssueRef = useRef<IssueRecord | null>(null);
  const boardRowRef = useRef<HTMLDivElement | null>(null);

  const [sprintOpen, setSprintOpen] = useState(false);
  const [selectedOwner, setSelectedOwner] = useState<string>();
  const [waitingOnly, setWaitingOnly] = useState(false);
  const allColumns = board?.columns ?? [];
  const owners = new Map<string, number>();
  for (const column of allColumns) {
    for (const issue of column.issues) {
      const id = issue.assignee_id ?? "";
      owners.set(id, (owners.get(id) ?? 0) + 1);
    }
  }
  const ownerOptions = [...owners].map(([id, count]) => ({ id, count, name: resolveIssueMemberName(id, memberNames) }))
    .sort((a, b) => Number(!a.id) - Number(!b.id) || a.name.localeCompare(b.name));
  const ownerIndex = ownerOptions.findIndex(({ id }) => id === selectedOwner);
  const waiting = allColumns.reduce((n, col) => n + col.issues.filter((i) => i.blocked_by?.length).length, 0);
  const byOwner = owners.size > 1 && ownerIndex >= 0;
  const byWaiting = waitingOnly && waiting > 0;
  const filtered = byOwner || byWaiting;
  const columns = filtered ? allColumns.map((column) => ({
    ...column,
    issues: column.issues.filter((issue) => (!byOwner || (issue.assignee_id ?? "") === selectedOwner) &&
      (!byWaiting || issue.blocked_by?.length)),
  })) : allColumns;

  const updateScrollCue = useCallback(() => {
    const el = boardRowRef.current;
    if (!el) return;
    setOverflowRight(el.scrollWidth - el.clientWidth - el.scrollLeft > 4);
  }, []);

  useEffect(() => {
    updateScrollCue();
    const el = boardRowRef.current;
    if (!el || typeof ResizeObserver === "undefined") return;
    const obs = new ResizeObserver(updateScrollCue);
    obs.observe(el);
    return () => obs.disconnect();
  }, [columns.length, updateScrollCue]);

  const issueByKey = useMemo(() => {
    const map = new Map<string, IssueRecord>();
    for (const col of columns) for (const item of col.issues) map.set(item.key, item);
    return map;
  }, [columns]);
  const activeSprint = board?.active_sprint ?? sprints.find((s) => s.state === "active") ?? null;
  const displayedSprint = sprints.find((s) => s.id === selectedSprintId) ?? activeSprint;
  const plannedSprints = board?.planned_sprints ?? sprints.filter((s) => s.state === "planned");

  const handleDrop = (col: BoardColumn, e: React.DragEvent<HTMLDivElement>) => {
    e.preventDefault();
    setDragOverStatus(null);
    setDraggingKey(null);
    if (!canWrite) return;
    const rawKey = e.dataTransfer.getData("text/plain") || draggingIssueRef.current?.key || "";
    const issue = issueByKey.get(rawKey) ?? draggingIssueRef.current;
    draggingIssueRef.current = null;
    if (issue && issue.status !== col.status.key) onDropIssue(issue, col.status.key);
  };

  return (
    <div style={{ display: "flex", flexDirection: "column", gap: narrow ? 8 : 12, minWidth: 0 }}>
      {narrow && (project.board_kind === "scrum" && displayedSprint
        ? <button type="button" className="ticket-sprint-summary" aria-expanded={sprintOpen}
            onClick={() => setSprintOpen(!sprintOpen)}>
            <strong>{formatShortSprintName(displayedSprint.name)}</strong>{totals}<ChevronDown size={15} />
          </button>
        : totals)}
      {project.board_kind === "scrum" && (!narrow || !displayedSprint || sprintOpen) && (
        <div style={S.sprintBar}>
          {displayedSprint ? (
            <>
              <div style={{ display: "flex", alignItems: "center", flexWrap: "wrap", columnGap: 8, rowGap: 2, minWidth: 0, flex: "1 1 240px" }}>
                <span className="status-signal run" style={{ fontWeight: 600, color: "var(--ink-primary)", minWidth: 0 }}>
                  <span className="dot" />{displayedSprint.name}
                </span>
                {displayedSprint.goal && (
                  <span title={displayedSprint.goal} style={{ fontSize: "var(--fs-xs)", color: "var(--ink-secondary)", overflowWrap: "anywhere", minWidth: 0, flex: "1 1 200px" }}>
                    {cleanGoal(displayedSprint.goal)}
                  </span>
                )}
                {formatDateRange(displayedSprint.start_date, displayedSprint.end_date) && (
                  <span className="num" style={{ fontSize: "var(--fs-xs)", color: "var(--ink-muted)", whiteSpace: "nowrap", flexShrink: 0 }}>
                    {formatDateRange(displayedSprint.start_date, displayedSprint.end_date)}
                  </span>
                )}
              </div>
              <div style={S.row}>
                {sprints.length > 1 && (
                  <select className="select inline-select" aria-label="Filter board by sprint" style={{ width: "auto", maxWidth: 148 }} value={selectedSprintId} onChange={(e) => onSelectSprintId(e.target.value)}>
                    <option value="">Active sprint</option>
                    {sprints.filter((s) => s.state !== "active").map((s) => <option key={s.id} value={s.id}>{formatShortSprintName(s.name)} ({s.state})</option>)}
                  </select>
                )}
                {canWrite && displayedSprint.state === "active" && (
                  <button type="button" className="btn btn-xs" data-testid="issues-board-complete-sprint-btn" onClick={() => onOpenCompleteSprint(displayedSprint)}>Complete sprint</button>
                )}
              </div>
            </>
          ) : (
            <>
              <div style={S.row}>
                <span className="status-signal neutral"><span className="dot hollow" />No active sprint</span>
                {plannedSprints.length > 0 && <span style={{ fontSize: "var(--fs-xs)", color: "var(--ink-muted)" }}>{plannedSprints.length} planned ready to start</span>}
              </div>
              {canWrite && (
                <div style={S.row}>
                  {plannedSprints.length > 0 && (
                    <button type="button" className="btn btn-xs btn-primary" data-testid="issues-board-start-sprint-btn" disabled={startingSprintId === plannedSprints[0].id} onClick={() => onStartSprint(plannedSprints[0])}>Start sprint</button>
                  )}
                  <button type="button" className="btn btn-xs" data-testid="issues-board-create-sprint-btn" onClick={onOpenCreateSprint}><Plus size={12} />Create sprint</button>
                </div>
              )}
            </>
          )}
        </div>
      )}

      {(owners.size > 1 || waiting > 0) && (
        <div role="group" aria-label="Filter board" className="ticket-filters" style={S.row}>
          {!narrow && owners.size <= 6 ? (
            <>
              <button type="button" className={filtered ? "filter-chip" : "filter-chip active"} aria-pressed={!filtered} onClick={() => { setSelectedOwner(undefined); setWaitingOnly(false); }}>Everyone</button>
              {ownerOptions.map(({ id, name, count }) => (
                <button type="button" key={id} className={selectedOwner === id ? "filter-chip active" : "filter-chip"} aria-pressed={selectedOwner === id} onClick={() => { setWaitingOnly(false); setSelectedOwner(selectedOwner === id ? undefined : id); }}>
                  {name} <span className="num">{count}</span>
                </button>
              ))}
            </>
          ) : (
            <select className="select inline-select" aria-label="Assignee" value={ownerIndex} onChange={(e) => { setWaitingOnly(false); setSelectedOwner(ownerOptions[Number(e.target.value)]?.id); }}>
              <option value={-1}>Everyone</option>
              {ownerOptions.map(({ id, name, count }, index) => <option key={id} value={index}>{name} ({count})</option>)}
            </select>
          )}
          {waiting > 0 && (
            <button type="button" className={byWaiting ? "filter-chip active" : "filter-chip"} aria-pressed={byWaiting}
              onClick={() => { setSelectedOwner(undefined); setWaitingOnly(!byWaiting); }}>
              Blocked <span className="num">{waiting}</span>
            </button>
          )}
        </div>
      )}
      <div style={S.boardWrap}>
        <div ref={boardRowRef} onScroll={updateScrollCue} style={S.boardRow} className="work-board">
          {columns.map((col) => {
            const atWipLimit = !filtered && col.status.wip_limit != null && !col.wip_exceeded && col.issues.length === col.status.wip_limit;
            const empty = col.issues.length === 0;
            const countLabel = !filtered && col.status.wip_limit != null && !empty ? `${col.issues.length} / ${col.status.wip_limit}` : String(col.issues.length);

            return (
              <div
                key={col.status.key}
                data-testid={`board-column-${col.status.key}`}
                onDragOver={(e) => { if (!canWrite) return; e.preventDefault(); if (dragOverStatus !== col.status.key) setDragOverStatus(col.status.key); }}
                onDragLeave={(e) => { if (!e.currentTarget.contains(e.relatedTarget as Node | null)) setDragOverStatus((cur) => (cur === col.status.key ? null : cur)); }}
                onDrop={(e) => handleDrop(col, e)}
                style={{ ...(empty ? S.emptyColumn : S.column), border: dragOverStatus === col.status.key ? "1px solid var(--accent)" : "1px solid var(--line-subtle)" }}
              >
                <div style={{ ...S.between, padding: "2px 2px 4px", flexWrap: "nowrap" }}>
                  <div style={{ display: "flex", alignItems: "center", gap: 7, minWidth: 0 }}>
                    <span style={{ width: 7, height: 7, borderRadius: "50%", background: statusCategoryColor(col.status.category, col.status.key), flexShrink: 0 }} />
                    <span title={col.status.name} style={{ fontSize: "var(--fs-sm)", fontWeight: empty ? 500 : 600, color: empty ? "var(--ink-secondary)" : "var(--ink-primary)", overflow: "hidden", textOverflow: "ellipsis", whiteSpace: "nowrap" }}>{col.status.name}</span>
                  </div>
                  <div style={{ display: "flex", alignItems: "center", gap: 4, flexShrink: 0 }}>
                    <span
                      className="num"
                      data-testid={`board-column-count-${col.status.key}`}
                      title={!filtered && col.status.wip_limit != null ? `Work-in-progress limit: ${col.issues.length} of ${col.status.wip_limit}` : undefined}
                      style={{
                        fontSize: 11, fontWeight: col.wip_exceeded || atWipLimit ? 600 : 500, whiteSpace: "nowrap",
                        color: col.wip_exceeded ? "var(--err-ink)" : atWipLimit ? "var(--warn-ink)" : "var(--ink-muted)",
                        background: col.wip_exceeded ? "var(--status-red-bg)" : atWipLimit ? "var(--status-amber-bg, rgba(217, 119, 6, 0.12))" : "transparent",
                        padding: col.wip_exceeded || atWipLimit ? "1px 6px" : "0 2px", borderRadius: 999,
                      }}
                    >
                      {countLabel}
                    </span>
                  </div>
                </div>

                {empty ? (
                  draggingKey && <div style={S.dropZone} />
                ) : (
                  col.issues.map((issue) => {
                    const offer = purchase(issue);
                    const overdue = isIssueOverdue(issue.due_date, issue.status_category);
                    return (
                      <div
                        key={issue.key} role="button" tabIndex={0} draggable={canWrite}
                        data-testid={`issue-card-${issue.key}`}
                        onDragStart={(e) => {
                          if (!canWrite) return;
                          draggingIssueRef.current = issue;
                          setDraggingKey(issue.key);
                          e.dataTransfer.setData("text/plain", issue.key);
                          e.dataTransfer.effectAllowed = "move";
                        }}
                        onDragEnd={() => { draggingIssueRef.current = null; setDraggingKey(null); setDragOverStatus(null); }}
                        onClick={() => onSelectIssue(issue.key)}
                        onKeyDown={(e) => { if (e.key === "Enter" || e.key === " ") { e.preventDefault(); onSelectIssue(issue.key); } }}
                        style={{ ...S.card, opacity: draggingKey === issue.key ? 0.55 : 1 }}
                      >
                        <div style={S.cardHead}>
                          <span className="mono" style={{ fontSize: "var(--fs-xs)", fontWeight: 550, color: "var(--ink-muted)", whiteSpace: "nowrap" }}>{issue.key}</span>
                          <span style={{ fontSize: 11, color: "var(--ink-faint)", whiteSpace: "nowrap" }}>{offer ? "Purchase" : ISSUE_TYPE_SHORT_LABELS[issue.issue_type]}</span>
                          <span style={{ marginLeft: "auto" }}><PriorityLabel priority={issue.priority} /></span>
                        </div>
                        <div style={S.cardTitle}>{issue.title}</div>
                        {offer && <PurchaseCard issue={issue} offer={offer} budget={budgetFor(budgets, offer)}
                          lead={resolveIssueMemberName(project.lead_id, memberNames, "project lead")} />}
                        {(!offer || !!issue.blocked_by?.length) && <Decision issue={issue} />}
                        {issue.labels.length > 0 && (
                          <div style={{ display: "flex", alignItems: "center", gap: 4, flexWrap: "wrap" }}>
                            {issue.labels.slice(0, 2).map((lbl) => (
                              <span key={lbl} style={S.pill}>{lbl}</span>
                            ))}
                            {issue.labels.length > 2 && (
                              <span title={issue.labels.slice(2).join(", ")} style={{ fontSize: 10.5, color: "var(--ink-muted)" }}>+{issue.labels.length - 2}</span>
                            )}
                          </div>
                        )}
                        <div style={{ ...S.between, gap: 6, marginTop: 2 }}>
                          <div style={{ display: "flex", alignItems: "center", gap: 6, flexWrap: "wrap", minWidth: 0 }}>
                            {issue.story_points != null && <span className="num" style={{ ...S.pill, color: "var(--ink-muted)", borderColor: "var(--line-subtle)", flexShrink: 0 }}>{issue.story_points} pt</span>}
                            {issue.due_date && (
                              <span className="num" style={{ fontSize: 11, color: overdue ? "var(--err-ink)" : "var(--ink-secondary)", fontWeight: overdue ? 600 : 450, whiteSpace: "nowrap", flexShrink: 0 }}>{formatShortIssueDate(issue.due_date)}</span>
                            )}
                          </div>
                          {(!offer || issue.assignee_id) && <Assignee userId={issue.assignee_id} memberNames={memberNames} />}
                        </div>
                      </div>
                    );
                  })
                )}
              </div>
            );
          })}
        </div>
        {overflowRight && (
          <div style={S.scrollCue} aria-hidden="true">
            <span style={{ fontSize: 11, fontWeight: 600, color: "var(--ink-secondary)", background: "var(--bg-elevated)", border: "1px solid var(--line-default)", borderRadius: 999, padding: "2px 7px", boxShadow: "var(--shadow-btn)" }}>→</span>
          </div>
        )}
      </div>
    </div>
  );
}

function BacklogGroup({
  title, badge, goal, dateRange, targetSprintId, action, issues, statusNames, memberNames, canWrite,
  movableSprints, onSelectIssue, onMoveSprint, onCreateIssueInGroup,
}: {
  title: string; badge?: "active" | "planned" | "backlog"; goal?: string; dateRange?: string; targetSprintId: string | null; action?: ReactNode;
  issues: IssueRecord[]; statusNames: Map<string, string>; memberNames: Map<string, string>;
  canWrite: boolean; movableSprints: IssueSprint[]; onSelectIssue: (key: string) => void;
  onMoveSprint: (issue: IssueRecord, sprintId: string | null) => void; onCreateIssueInGroup?: () => void;
}) {
  const [dragOver, setDragOver] = useState(false);
  const [moveMenu, setMoveMenu] = useState<{ issue: IssueRecord; top: number; right: number } | null>(null);
  const totalPts = issues.reduce((sum, i) => sum + (i.story_points ?? 0), 0);

  useEffect(() => {
    if (!moveMenu) return;
    const dismiss = () => setMoveMenu(null);
    const onKey = (e: KeyboardEvent) => { if (e.key === "Escape") setMoveMenu(null); };
    window.addEventListener("click", dismiss);
    window.addEventListener("keydown", onKey);
    window.addEventListener("scroll", dismiss, true);
    return () => {
      window.removeEventListener("click", dismiss);
      window.removeEventListener("keydown", onKey);
      window.removeEventListener("scroll", dismiss, true);
    };
  }, [moveMenu]);

  const handleGroupDrop = (e: React.DragEvent<HTMLElement>) => {
    e.preventDefault();
    setDragOver(false);
    if (!canWrite) return;
    const raw = e.dataTransfer.getData("application/x-bomcad-issue");
    if (!raw) return;
    try {
      const parsed = JSON.parse(raw) as IssueRecord;
      if ((parsed.sprint_id ?? null) !== targetSprintId) onMoveSprint(parsed, targetSprintId);
    } catch {
      /* ignore malformed drop payload */
    }
  };

  return (
    <section
      onDragOver={(e) => { if (!canWrite) return; e.preventDefault(); if (!dragOver) setDragOver(true); }}
      onDragLeave={(e) => { if (!e.currentTarget.contains(e.relatedTarget as Node | null)) setDragOver(false); }}
      onDrop={handleGroupDrop}
      style={{ ...S.groupBox, borderColor: dragOver ? "var(--accent)" : "var(--line-default)" }}
    >
      <div style={{ ...S.groupHead, borderBottom: issues.length > 0 ? "1px solid var(--line-subtle)" : "none" }}>
        <div style={{ display: "flex", alignItems: "center", flexWrap: "wrap", columnGap: 8, rowGap: 2, minWidth: 0, flex: "1 1 240px" }}>
          {badge === "active" && <span className="status-signal run" style={{ fontSize: "var(--fs-xs)", fontWeight: 600, flexShrink: 0 }}><span className="dot" />Active</span>}
          {badge === "planned" && <span style={{ fontSize: "var(--fs-xs)", color: "var(--ink-muted)", fontWeight: 550, flexShrink: 0 }}>Planned</span>}
          <span style={{ fontSize: "var(--fs-sm)", fontWeight: 600, color: "var(--ink-primary)", minWidth: 0 }}>{title}</span>
          {goal && <span title={goal} style={{ fontSize: "var(--fs-xs)", color: "var(--ink-muted)", overflowWrap: "anywhere", minWidth: 0, flex: "1 1 200px" }}>{goal}</span>}
          {dateRange && <span className="num" style={{ fontSize: "var(--fs-xs)", color: "var(--ink-secondary)", whiteSpace: "nowrap", flexShrink: 0 }}>{dateRange}</span>}
          <span className="num" style={{ fontSize: "var(--fs-xs)", color: "var(--ink-muted)", whiteSpace: "nowrap", flexShrink: 0 }}>
            {countOf(issues.length, "ticket")}{totalPts > 0 ? ` · ${totalPts} pts` : ""}
          </span>
        </div>
        <div style={S.row}>
          {canWrite && onCreateIssueInGroup && (
            <button type="button" className="btn btn-xs btn-ghost" onClick={onCreateIssueInGroup}><Plus size={12} />Add ticket</button>
          )}
          {action}
        </div>
      </div>
      {issues.length === 0 ? (
        <div style={{ padding: "12px 14px", fontSize: "var(--fs-sm)", color: "var(--ink-muted)" }}>No tickets assigned here yet.</div>
      ) : (
        <div className="table-wrap">
          <table className="data-table data-table--compact stack-on-phone" style={{ width: "100%", tableLayout: "fixed" }}>
            <colgroup>
              {canWrite && <col style={{ width: 24 }} />}
              <col style={{ width: 66 }} />
              <col />
              <col style={{ width: 72 }} />
              <col style={{ width: 76 }} />
              <col style={{ width: 118 }} />
              <col style={{ width: 106 }} />
              <col style={{ width: 38 }} />
              {canWrite && <col style={{ width: 44 }} />}
            </colgroup>
            <thead>
              <tr>
                {canWrite && <th aria-label="Drag" />}
                <th>Key</th>
                <th>Title</th>
                <th>Type</th>
                <th>Priority</th>
                <th>Status</th>
                <th>Assignee</th>
                <th className="r">Pts</th>
                {canWrite && <th className="r">Move</th>}
              </tr>
            </thead>
            <tbody>
              {issues.map((issue) => (
                <tr
                  key={issue.key}
                  draggable={canWrite}
                  onDragStart={(e) => {
                    if (!canWrite) return;
                    e.dataTransfer.setData("application/x-bomcad-issue", JSON.stringify(issue));
                    e.dataTransfer.effectAllowed = "move";
                  }}
                  onClick={() => onSelectIssue(issue.key)}
                >
                  {canWrite && (
                    <td
                      className="hide-on-phone"
                      style={{ paddingRight: 0, color: "var(--ink-faint)", verticalAlign: "middle", cursor: "grab" }}
                      onClick={(e) => e.stopPropagation()}
                    >
                      <GripVertical size={13} />
                    </td>
                  )}
                  <td className="mono nowrap" style={{ color: "var(--ink-muted)", fontSize: "var(--fs-xs)", verticalAlign: "middle" }}>{issue.key}</td>
                  <td className="cell-focal cell-clip" title={issue.title} style={{ verticalAlign: "middle" }}>{issue.title}<Decision issue={issue} /></td>
                  <td className="cell-muted nowrap" data-label="Type" style={{ verticalAlign: "middle" }}>{ISSUE_TYPE_SHORT_LABELS[issue.issue_type]}</td>
                  <td className="nowrap" data-label="Priority" style={{ verticalAlign: "middle" }}><PriorityLabel priority={issue.priority} /></td>
                  <td className="nowrap" data-label="Status" style={{ verticalAlign: "middle" }}><StatusLabel statusKey={issue.status} category={issue.status_category} statusNames={statusNames} /></td>
                  <td data-label="Assignee" style={{ verticalAlign: "middle" }}><Assignee userId={issue.assignee_id} memberNames={memberNames} /></td>
                  <td className="r num nowrap cell-muted" data-label="Points" style={{ verticalAlign: "middle" }}>{issue.story_points ?? "—"}</td>
                  {canWrite && (
                    <td className="r nowrap" style={{ verticalAlign: "middle" }} onClick={(e) => e.stopPropagation()}>
                      <button
                        type="button"
                        className="btn btn-xs btn-ghost"
                        aria-label={`Move ${issue.key} to sprint`}
                        title="Move to sprint or backlog"
                        data-testid={`backlog-move-${issue.key}`}
                        style={{ padding: "2px 6px" }}
                        onClick={(e) => {
                          e.stopPropagation();
                          const rect = e.currentTarget.getBoundingClientRect();
                          setMoveMenu((cur) => (cur?.issue.key === issue.key ? null : { issue, top: Math.max(8, Math.min(rect.bottom + 4, window.innerHeight - 80 - movableSprints.length * 33)), right: Math.max(12, window.innerWidth - rect.right) }));
                        }}
                      >
                        <ArrowRightLeft size={12} />
                      </button>
                    </td>
                  )}
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      )}

      {moveMenu && (
        <div
          role="menu"
          aria-label={`Move ${moveMenu.issue.key}`}
          style={{ ...S.menuPopover, top: moveMenu.top, right: moveMenu.right }}
          onClick={(e) => e.stopPropagation()}
        >
          <div style={{ padding: "4px 9px 2px", fontSize: 11, fontWeight: 600, color: "var(--ink-muted)" }}>Move {moveMenu.issue.key} to</div>
          <button
            type="button"
            role="menuitem"
            style={{ ...S.menuItem, fontWeight: !moveMenu.issue.sprint_id ? 600 : 450 }}
            onClick={() => { if (moveMenu.issue.sprint_id) onMoveSprint(moveMenu.issue, null); setMoveMenu(null); }}
          >
            <span>Backlog</span>
            {!moveMenu.issue.sprint_id && <Check size={12} style={{ color: "var(--accent-ink)" }} />}
          </button>
          {movableSprints.map((sp) => {
            const current = moveMenu.issue.sprint_id === sp.id;
            return (
              <button
                key={sp.id}
                type="button"
                role="menuitem"
                style={{ ...S.menuItem, fontWeight: current ? 600 : 450 }}
                onClick={() => { if (!current) onMoveSprint(moveMenu.issue, sp.id); setMoveMenu(null); }}
              >
                <span style={{ overflow: "hidden", textOverflow: "ellipsis", whiteSpace: "nowrap" }}>{sp.name}</span>
                {current && <Check size={12} style={{ color: "var(--accent-ink)", flexShrink: 0 }} />}
              </button>
            );
          })}
        </div>
      )}
    </section>
  );
}

function MetricsTab({
  metrics, statusNames, loading, onOpenOverdue,
}: {
  metrics: ProjectMetrics | undefined; statusNames: Map<string, string>; loading: boolean; onOpenOverdue: () => void;
}) {
  if (loading && !metrics) return <div style={{ padding: "24px 0", fontSize: "var(--fs-sm)", color: "var(--ink-muted)" }}>Loading project metrics…</div>;
  if (!metrics) return null;
  const leadTime = formatLeadTimeHours(metrics.avg_cycle_hours, metrics.done_issues);
  const cells = [
    { label: "Open", value: String(metrics.open_issues), sub: `${metrics.unassigned_open} unassigned · all sprints & backlog`, danger: false, onClick: undefined },
    { label: "Done", value: String(metrics.done_issues), sub: `of ${metrics.total_issues} in project`, danger: false, onClick: undefined },
    { label: "Overdue", value: String(metrics.overdue_open), sub: metrics.overdue_open > 0 ? "View overdue tickets →" : "None overdue", danger: metrics.overdue_open > 0, onClick: metrics.overdue_open > 0 ? onOpenOverdue : undefined },
    { label: "Avg lead time", value: leadTime.value, sub: leadTime.sub, danger: false, onClick: undefined },
  ];
  return (
    <div style={{ display: "flex", flexDirection: "column", gap: 16 }}>
      <div style={S.metricStrip}>
        {cells.map((cell, idx) => (
          <div
            key={cell.label}
            role={cell.onClick ? "button" : undefined}
            tabIndex={cell.onClick ? 0 : undefined}
            onClick={cell.onClick}
            onKeyDown={cell.onClick ? (e) => { if (e.key === "Enter" || e.key === " ") { e.preventDefault(); cell.onClick!(); } } : undefined}
            style={{ padding: "12px 16px", borderLeft: idx > 0 ? "1px solid var(--line-subtle)" : "none", display: "flex", flexDirection: "column", gap: 3, cursor: cell.onClick ? "pointer" : "default" }}
          >
            <span className="kpi-label">{cell.label}</span>
            <span className="kpi-value" style={{ color: cell.danger ? "var(--err-ink)" : "var(--ink-primary)" }}>{cell.value}</span>
            <span className="kpi-sub" style={cell.onClick ? { color: "var(--accent-ink, var(--accent))" } : undefined}>{cell.sub}</span>
          </div>
        ))}
      </div>
      {metrics.wip_violations.length > 0 && (
        <div className="blocker-banner blocker-banner--warning">
          <div>
            <div className="blocker-banner-title">WIP limit exceeded</div>
            <div className="blocker-banner-detail">Columns over WIP limit: {metrics.wip_violations.map((st) => formatIssueStatusLabel(st, statusNames)).join(", ")}</div>
          </div>
        </div>
      )}
      <div className="grid-3">
        <DistributionColumn
          title="By Status Category"
          total={metrics.total_issues}
          rows={STATUS_CATEGORIES.map((cat) => ({
            key: cat,
            label: STATUS_CATEGORY_LABELS[cat],
            count: metrics.by_category[cat] ?? 0,
            color: cat === "done" ? "var(--success, #16a34a)" : cat === "in_progress" ? "#3b82f6" : "var(--line-strong)",
          }))}
        />
        <DistributionColumn
          title="By Priority"
          total={metrics.total_issues}
          rows={PRIORITY_OPTIONS.map((p) => ({
            key: p,
            label: PRIORITY_LABELS[p],
            count: metrics.by_priority[p] ?? 0,
            color: p === "highest" ? "var(--err-dot)" : p === "high" ? "var(--warn-dot)" : p === "medium" ? "var(--ink-secondary)" : "var(--line-strong)",
          }))}
        />
        <DistributionColumn
          title="By Type"
          total={metrics.total_issues}
          rows={ISSUE_TYPE_OPTIONS.map((t) => ({
            key: t,
            label: ISSUE_TYPE_LABELS[t],
            count: metrics.by_type[t] ?? 0,
            color: "var(--ink-muted)",
          }))}
        />
      </div>
      <section className="card">
        <div className="card-header"><h3 className="card-title">Sprint Velocity</h3></div>
        {metrics.sprint_velocity.length === 0 ? (
          <div className="card-body" style={{ fontSize: "var(--fs-sm)", color: "var(--ink-muted)" }}>No completed sprints yet. Complete the active sprint to track team velocity.</div>
        ) : (
          <div className="table-wrap">
            <table className="data-table">
              <thead><tr><th>Sprint</th><th>Completed</th><th className="r">Tickets done</th><th className="r">Points done</th><th className="r">Rolled over</th></tr></thead>
              <tbody>
                {metrics.sprint_velocity.map((row) => (
                  <tr key={row.sprint_id} style={{ cursor: "default" }}>
                    <td className="cell-focal">{row.sprint_name}</td>
                    <td className="date-cell cell-muted">{formatShortIssueDate(row.completed_at)}</td>
                    <td className="r num">{row.completed_issues}</td>
                    <td className="r num">{row.completed_points}</td>
                    <td className="r num cell-muted">{row.rolled_over_issues} ({row.rolled_over_points} pts)</td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        )}
      </section>
    </div>
  );
}

function firstPreset(start?: string): WorkflowPreset | undefined {
  if (start === "field") return "service";
  if (start === "capex" || start === "support" || start === "software") return start;
}

export function IssuesView() {
  const { activeTenant } = useAppState();
  return <TicketBoard key={activeTenant} />;
}

function TicketBoard() {
  const { activeTenant, activeCompany, authUser, isLiveServerConnected, liveAuthenticated, pushToast, reportApiError } = useAppState();
  const caps = useCapabilities();
  const canWrite = inBrowserSample || !caps.is_agent && caps.can_write_draft;
  const queryClient = useQueryClient();

  const [narrow, setNarrow] = useState(() => window.innerWidth <= 730);
  const [projectTools, setProjectTools] = useState(false);
  useEffect(() => {
    const resize = () => setNarrow(window.innerWidth <= 730);
    window.addEventListener("resize", resize);
    return () => window.removeEventListener("resize", resize);
  }, []);

  const [view, setActiveTab] = useState<IssuesTab>();
  const [selectedProjectKey, setSelectedProjectKey] = useState("");
  const [pendingProjectFromHint, setPendingProjectFromHint] = useState<string | null>(null);
  const [selectedSprintId, setSelectedSprintId] = useState("");
  const [selectedIssueKey, setSelectedIssueKey] = useState<string | null>(null);
  const [firstWorkflow, setFirstWorkflow] = useState(() => {
    if (!inBrowserSample) return firstPreset(requestedStart(new URLSearchParams(window.location.search))?.id);
  });
  const [createProjectOpen, setCreateProjectOpen] = useState<boolean | undefined>(undefined);
  const [projectSettingsOpen, setProjectSettingsOpen] = useState(false);
  const [createIssueOpen, setCreateIssueOpen] = useState(false);
  const [createIssueSprintId, setCreateIssueSprintId] = useState<string | null | undefined>(undefined);
  const [createSprintOpen, setCreateSprintOpen] = useState(false);
  const [completeSprintTarget, setCompleteSprintTarget] = useState<IssueSprint | null>(null);
  const [startingSprintId, setStartingSprintId] = useState<string | null>(null);
  const [searchInput, setSearchInput] = useState("");
  const [queryHelpOpen, setQueryHelpOpen] = useState(false);
  const [filterType, setFilterType] = useState<IssueType | "">("");
  const [filterPriority, setFilterPriority] = useState<IssuePriority | "">("");
  const [filterStatus, setFilterStatus] = useState("");
  const [filterEntityKind, setFilterEntityKind] = useState<LinkedEntityKind | "">("");
  const [filterOverdue, setFilterOverdue] = useState(false);
  const [filterUnassigned, setFilterUnassigned] = useState(false);
  const [allProjects, setAllProjects] = useState(false);
  const [listSort, setListSort] = useState<{ key: ListSortKey; dir: "asc" | "desc" } | null>(null);

  const clearListFilters = () => {
    setSearchInput(""); setFilterType(""); setFilterPriority(""); setFilterStatus("");
    setFilterEntityKind(""); setFilterOverdue(false); setFilterUnassigned(false); setListSort(null);
    setAllProjects(false);
  };

  useNavHintListener(() => {
    const start = consumeNavHint("bomcad.issues.firstProjectStart");
    if (start) setFirstWorkflow(firstPreset(start));
    const project = consumeNavHint("bomcad.issues.focusProjectKey");
    if (project) { setPendingProjectFromHint(project); setSelectedIssueKey(null); setSelectedSprintId(""); setActiveTab(undefined); }
    const search = consumeNavHint("bomcad.issues.search");
    if (search) {
      clearListFilters();
      setSelectedIssueKey(null);
      setAllProjects(true);
      setSearchInput(search);
      setActiveTab("list");
    }
    const focusKey = consumeNavHint("bomcad.issues.focusIssueKey");
    if (!focusKey?.trim()) return;
    const normalized = focusKey.trim().toUpperCase();
    setSelectedIssueKey(normalized);
    const dashIdx = normalized.indexOf("-");
    if (dashIdx > 0) {
      const projectKey = normalized.slice(0, dashIdx);
      if (projectKey !== activeProjectKey) setSelectedSprintId("");
      setPendingProjectFromHint(projectKey);
    }
  });

  const queriesEnabled = (liveAuthenticated && caps.can_read_all || inBrowserSample) && Boolean(activeTenant);
  const projectsQuery = useQuery({ queryKey: ["issues", activeTenant, "projects", authUser?.email, "all"], queryFn: () => workBoard.listProjects(activeTenant, true), enabled: queriesEnabled, retry: false });
  const membersQuery = useQuery({ queryKey: ["tenant-members", activeTenant], queryFn: () => projectMembers(activeTenant), enabled: queriesEnabled, retry: false });

  const projects = projectsQuery.data ?? [];
  useEffect(() => {
    if (!pendingProjectFromHint || !projectsQuery.isSuccess) return;
    if (projects.some((p) => p.key === pendingProjectFromHint)) {
      setSelectedProjectKey(pendingProjectFromHint);
    } else {
      setSelectedIssueKey(null);
      if (projects.length) pushToast({ tone: "warn", title: "This company has no project " + pendingProjectFromHint });
    }
    setPendingProjectFromHint(null);
  }, [pendingProjectFromHint, projects, projectsQuery.isSuccess, pushToast]);

  const activeProject = useMemo<IssueProject | null>(
    () => projects.find((p) => p.key === selectedProjectKey) ?? projects.find((p) => !p.archived) ?? projects[0] ?? null,
    [projects, selectedProjectKey],
  );
  const activeProjectKey = activeProject?.key ?? "";
  const software = !!activeProject && followsPreset(activeProject.workflow, "software");
  const purchases = !!activeProject && followsPreset(activeProject.workflow, "capex");
  const [selectedBudget, setSelectedBudget] = useState("");
  const budgets = usePurchaseBudgets(activeTenant, queriesEnabled && purchases ? activeProjectKey : undefined);
  const support = !!activeProject && followsPreset(activeProject.workflow, "support");
  const activeTab = (!view || view === "release" && !software || view === "budgets" && !purchases || view === "follow-ups" && !support)
    ? support ? "follow-ups" : "board" : view;
  usePageAddress(activeTenant, activeProjectKey && !pendingProjectFromHint
    ? issueHash(activeProjectKey, selectedIssueKey) : undefined);
  const members = membersQuery.data?.members ?? [];

  const memberNames = useMemo(() => {
    const map = new Map<string, string>();
    for (const m of members) {
      const label = (m.display_name || m.email || "").trim();
      if (!label) continue;
      if (m.user_id) { map.set(m.user_id, label); map.set(m.user_id.toLowerCase(), label); }
      if (m.email) { map.set(m.email, label); map.set(m.email.toLowerCase(), label); }
    }
    if (authUser?.email && authUser.display_name) {
      map.set(authUser.email, authUser.display_name);
      map.set(authUser.email.toLowerCase(), authUser.display_name);
    }
    return map;
  }, [members, authUser]);

  const boardQuery = useQuery({
    queryKey: ["issues", activeTenant, "board", activeProjectKey, selectedSprintId],
    queryFn: () => workBoard.getBoard(activeTenant, activeProjectKey, selectedSprintId || undefined),
    refetchInterval: support && !inBrowserSample && activeTab === "follow-ups" ? 60000 : false,
    refetchOnWindowFocus: support ? "always" : true,
    enabled: queriesEnabled && Boolean(activeProjectKey), retry: false,
  });
  const followUps = useQuery({
    queryKey: ["issues", activeTenant, "release-follow-ups", activeProjectKey],
    queryFn: () => workBoard.releaseFollowUps(activeTenant, activeProjectKey),
    enabled: queriesEnabled && software, retry: false, refetchOnWindowFocus: "always", refetchOnMount: "always",
  });
  const repliesDue = followUps.data?.reduce((sum, item) => sum + item.ready + item.corrections, 0);
  const sprintsQuery = useQuery({
    queryKey: ["issues", activeTenant, "sprints", activeProjectKey],
    queryFn: () => workBoard.listSprints(activeTenant, activeProjectKey),
    enabled: queriesEnabled && Boolean(activeProjectKey), retry: false,
  });

  const trimmedSearch = searchInput.trim();
  const asOf = todayIsoDate();
  const structuredMode = trimmedSearch.length > 0 && isStructuredIssueQuery(trimmedSearch);
  const listFilterParams = useMemo<IssueFilterParams>(() => {
    if (activeTab === "backlog") return { project_key: activeProjectKey, limit: 200 };
    const queryHasProject = structuredMode && /\bproject\s*(!?=)/i.test(trimmedSearch);
    return {
      project_key: queryHasProject || allProjects ? undefined : activeProjectKey,
      issue_type: filterType || undefined, priority: filterPriority || undefined,
      status: filterStatus || undefined, linked_entity_kind: filterEntityKind || undefined,
      overdue_only: filterOverdue || undefined, as_of: filterOverdue ? asOf : undefined,
      unassigned_only: filterUnassigned || undefined,
      query: structuredMode ? trimmedSearch : undefined,
      text: !structuredMode && trimmedSearch ? trimmedSearch : undefined, limit: 200,
    };
  }, [activeTab, activeProjectKey, allProjects, asOf, filterType, filterPriority, filterStatus, filterEntityKind, filterOverdue, filterUnassigned, structuredMode, trimmedSearch]);

  const issuesQuery = useInfiniteQuery({
    queryKey: ["issues", activeTenant, "list", authUser?.email, activeTab, listFilterParams],
    initialPageParam: 0,
    queryFn: ({ pageParam }) => workBoard.listIssues(activeTenant, { ...listFilterParams, offset: pageParam }),
    getNextPageParam: ({ offset, items, total }) => items.length && offset + items.length < total ? offset + items.length : undefined,
    select: ({ pages }) => ({
      ...pages[0], items: pages.flatMap((page) => page.items),
      match_sources: Object.assign({}, ...pages.map((page) => page.match_sources)),
    }),
    enabled: queriesEnabled && Boolean(activeProjectKey) && (activeTab === "backlog" || activeTab === "list"), retry: false,
  });
  const metricsQuery = useQuery({
    queryKey: ["issues", activeTenant, "metrics", activeProjectKey, asOf],
    queryFn: () => workBoard.getMetrics(activeTenant, activeProjectKey, asOf),
    enabled: queriesEnabled && Boolean(activeProjectKey) && activeTab === "metrics", retry: false,
  });

  useQueryErrorToast("ticket projects", projectsQuery.error, queriesEnabled);
  useQueryErrorToast("the ticket board", boardQuery.error, queriesEnabled && Boolean(activeProjectKey));
  useQueryErrorToast("sprints", sprintsQuery.error, queriesEnabled && Boolean(activeProjectKey));
  useQueryErrorToast("tickets", issuesQuery.error, queriesEnabled && Boolean(activeProjectKey) && (activeTab === "backlog" || activeTab === "list"));
  useQueryErrorToast("ticket metrics", metricsQuery.error, queriesEnabled && Boolean(activeProjectKey) && activeTab === "metrics");

  const invalidateIssues = useCallback(() => {
    void queryClient.invalidateQueries({ queryKey: ["issues", activeTenant] });
    void queryClient.invalidateQueries({ queryKey: ["issues-detail", activeTenant] });
    void queryClient.invalidateQueries({ queryKey: ["service-jobs", activeTenant] });
  }, [activeTenant, queryClient]);

  const board = boardQuery.data;
  const sprints = sprintsQuery.data ?? [];
  const activeSprint = board?.active_sprint ?? sprints.find((s) => s.state === "active") ?? null;
  const queryExamples = activeSprint ? [`sprint = ${JSON.stringify(activeSprint.name)}`, ...QUERY_EXAMPLES] : QUERY_EXAMPLES;
  const plannedSprints = useMemo(() => sprints.filter((s) => s.state === "planned"), [sprints]);
  const movableSprints = useMemo(() => [...(activeSprint ? [activeSprint] : []), ...plannedSprints], [activeSprint, plannedSprints]);

  const sprintNames = useMemo(() => {
    const map = new Map<string, string>();
    for (const s of sprints) map.set(s.id, s.name);
    if (board?.active_sprint) map.set(board.active_sprint.id, board.active_sprint.name);
    for (const s of board?.planned_sprints ?? []) map.set(s.id, s.name);
    return map;
  }, [sprints, board]);

  const statusNames = useMemo(() => {
    const map = new Map<string, string>();
    for (const st of (board?.project.workflow ?? activeProject?.workflow)?.statuses ?? []) map.set(st.key, st.name);
    return map;
  }, [board, activeProject]);

  const boardCounts = useMemo(() => {
    let open = 0;
    let done = 0;
    for (const col of board?.columns ?? []) {
      if (col.status.category === "done") done += col.issues.length;
      else open += col.issues.length;
    }
    return { open, done };
  }, [board]);

  const handleDropIssue = useCallback(async (issue: IssueRecord, targetStatus: string) => {
    if (!canWrite || !activeProject) return;
    const project = board?.project ?? activeProject;
    const targetName = formatIssueStatusLabel(targetStatus, statusNames);
    const choices = project.workflow.transitions.filter((step) => step.to === targetStatus && startsHere(step, issue));
    if (!choices.length) {
      pushToast({ tone: "warn", title: `${issue.key} cannot move directly to ${targetName}` });
      return;
    }
    const available = choices.filter(step => !needsBlockerCleared(step, issue, project));
    const [step] = available;
    if (!step || available.length !== 1 || step.require_resolution || step.require_comment || step.human_only || step.lead_only || step.outcome) {
      setSelectedIssueKey(issue.key);
      if (step) pushToast({ tone: "info", title: `Choose how to move ${issue.key} to ${targetName}` });
      return;
    }
    try {
      await workBoard.transitionIssue(activeTenant, issue.key, { expected_version: issue.version, action: step.name });
      invalidateIssues();
      pushToast({ tone: "ok", title: `${issue.key} moved to ${targetName}` });
    } catch (err) {
      reportApiError(`Move ${issue.key}`, err);
    }
  }, [activeProject, activeTenant, board, canWrite, invalidateIssues, pushToast, reportApiError, statusNames]);

  const handleStartSprint = useCallback(async (sprint: IssueSprint) => {
    if (!canWrite || !activeProjectKey) return;
    setStartingSprintId(sprint.id);
    try {
      await workBoard.startSprint(activeTenant, activeProjectKey, sprint.id);
      invalidateIssues();
      pushToast({ tone: "ok", title: `Started ${sprint.name}` });
    } catch (err) {
      reportApiError(`Start ${sprint.name}`, err);
    } finally {
      setStartingSprintId(null);
    }
  }, [activeProjectKey, activeTenant, canWrite, invalidateIssues, pushToast, reportApiError]);

  const handleMoveSprint = useCallback(async (issue: IssueRecord, sprintId: string | null) => {
    if (!canWrite) return;
    try {
      await workBoard.updateIssue(activeTenant, issue.key, { expected_version: issue.version, sprint_id: sprintId });
      invalidateIssues();
      const target = movableSprints.find(s => s.id === sprintId);
      if (software && outsideSprint(issue.due_date, target)) {
        setSelectedIssueKey(issue.key);
        pushToast({ tone: "warn", title: issue.key + " is due " + formatShortIssueDate(issue.due_date) + ", outside " + target?.name });
      } else {
        pushToast({ tone: "ok", title: "Moved " + issue.key + " to " + (target?.name ?? "Backlog") });
      }
    } catch (err) {
      reportApiError(`Move ${issue.key}`, err);
    }
  }, [activeTenant, canWrite, invalidateIssues, pushToast, reportApiError, movableSprints, software]);

  const sprintCompletionCounts = useMemo(() => {
    if (!completeSprintTarget) return { open: 0, done: 0 };
    const fromList = (issuesQuery.data?.items ?? []).filter((i) => i.sprint_id === completeSprintTarget.id);
    const source = fromList.length > 0 ? fromList : (board?.columns ?? []).flatMap((c) => c.issues).filter((i) => i.sprint_id === completeSprintTarget.id || board?.active_sprint?.id === completeSprintTarget.id);
    const done = source.filter((i) => i.status_category === "done").length;
    return { open: source.length - done, done };
  }, [completeSprintTarget, issuesQuery.data, board]);

  const hasActiveListFilters = Boolean(trimmedSearch || allProjects || filterType || filterPriority || filterStatus || filterEntityKind || filterOverdue || filterUnassigned);

  const toggleListSort = (key: ListSortKey) => {
    setListSort((cur) => {
      if (!cur || cur.key !== key) return { key, dir: key === "priority" || key === "points" ? "desc" : "asc" };
      return cur.dir === "asc" ? { key, dir: "desc" } : null;
    });
  };

  const allLoadedIssues = issuesQuery.data?.items ?? [];
  const total = issuesQuery.data?.total ?? allLoadedIssues.length;
  const loadMore = issuesQuery.hasNextPage && <button className="btn-link" type="button"
    disabled={issuesQuery.isFetchingNextPage} onClick={() => void issuesQuery.fetchNextPage()}>
    {issuesQuery.isFetchingNextPage ? "Loading…" : "Show more tickets"}
  </button>;
  const sortedListIssues = useMemo(() => {
    if (!listSort) return allLoadedIssues;
    const mul = listSort.dir === "asc" ? 1 : -1;
    return [...allLoadedIssues].sort((a, b) => {
      if (listSort.key === "key") return a.key.localeCompare(b.key, undefined, { numeric: true }) * mul;
      if (listSort.key === "title") return a.title.localeCompare(b.title) * mul;
      if (listSort.key === "priority") return (PRIORITY_RANK[a.priority] - PRIORITY_RANK[b.priority]) * mul;
      if (listSort.key === "status") return formatIssueStatusLabel(a.status, statusNames).localeCompare(formatIssueStatusLabel(b.status, statusNames)) * mul;
      if (listSort.key === "due") return (a.due_date ?? "9999-12-31").localeCompare(b.due_date ?? "9999-12-31") * mul;
      return ((a.story_points ?? -1) - (b.story_points ?? -1)) * mul;
    });
  }, [allLoadedIssues, listSort, statusNames]);

  const queryHints = useMemo(
    () => (structuredMode ? parseStructuredQueryHints(trimmedSearch, statusNames) : {}),
    [structuredMode, trimmedSearch, statusNames],
  );
  const effectiveSort = useMemo<{ key: ListSortKey; dir: "asc" | "desc" } | null>(() => {
    if (listSort) return listSort;
    const f = queryHints.orderBy?.field;
    if (!f || !queryHints.orderBy) return null;
    if (f === "priority" || f === "status" || f === "title" || f === "key") return { key: f, dir: queryHints.orderBy.dir };
    if (f === "due" || f === "due_date") return { key: "due", dir: queryHints.orderBy.dir };
    if (f === "points" || f === "story_points") return { key: "points", dir: queryHints.orderBy.dir };
    return null;
  }, [listSort, queryHints]);

  if ((!inBrowserSample && !isLiveServerConnected) || projects.length === 0) {
    return (
      <div style={S.stack}>
        <div className="view-header"><h1 className="view-title">Ticket board</h1></div>
        {!inBrowserSample && !isLiveServerConnected ? (
          <div style={S.emptyBox}>
            <div style={S.emptyIcon}><CheckSquare size={22} strokeWidth={1.75} /></div>
            <h2 style={{ margin: 0, fontSize: 17, fontWeight: 600, color: "var(--ink-primary)" }}>Connect to your workspace</h2>
            <p style={{ margin: 0, fontSize: "var(--fs-sm)", color: "var(--ink-muted)", lineHeight: 1.5 }}>
              Reconnect to open your ticket board.
            </p>
          </div>
        ) : projectsQuery.isError ? (
          <p role="alert">Couldn’t load projects. <button className="btn-link" onClick={() => void projectsQuery.refetch()}>Try again</button></p>
        ) : projectsQuery.isLoading ? (
          <div style={{ fontSize: "var(--fs-sm)", color: "var(--ink-muted)", padding: "12px 0" }}>Loading projects…</div>
        ) : (
          <div style={S.emptyBox}>
            <div style={S.emptyIcon}><CheckSquare size={22} strokeWidth={1.75} /></div>
            <h2 style={{ margin: 0, fontSize: 17, fontWeight: 600, color: "var(--ink-primary)" }}>No projects yet</h2>
            <p style={{ margin: 0, fontSize: "var(--fs-sm)", color: "var(--ink-muted)", lineHeight: 1.5 }}>
              Start a board for a crew, a release, a purchase or a customer request.
            </p>
            {canWrite ? (
              <button type="button" className="btn btn-primary" data-testid="issues-create-first-project-btn" onClick={() => setCreateProjectOpen(true)}>
                <Plus size={14} />Create first project
              </button>
            ) : (
              <span style={{ fontSize: "var(--fs-xs)", color: "var(--ink-faint)" }}>Read-only access. Ask a workspace editor to create a project.</span>
            )}
          </div>
        )}
        <CreateProjectModal firstWorkflow={firstWorkflow} open={canWrite && projectsQuery.isSuccess && (createProjectOpen ?? Boolean(firstWorkflow))} tenant={activeTenant} company={activeCompany} members={members} onClose={() => setCreateProjectOpen(false)} onCreated={(created) => { setCreateProjectOpen(false); setSelectedProjectKey(created.key); invalidateIssues(); }} />
      </div>
    );
  }

  const backlogIssues = allLoadedIssues.filter((i) => !i.sprint_id && i.status_category !== "done");

  const sortHeader = (label: string, key: ListSortKey, alignRight = false) => {
    const active = effectiveSort?.key === key;
    return (
      <th className={alignRight ? "r" : undefined}>
        <button
          type="button"
          onClick={() => toggleListSort(key)}
          style={{ border: "none", background: "transparent", padding: 0, color: active ? "var(--ink-primary)" : "inherit", font: "inherit", cursor: "pointer", display: "inline-flex", alignItems: "center", gap: 3 }}
        >
          {label}
          {active && effectiveSort && (effectiveSort.dir === "asc" ? <ArrowUp size={11} /> : <ArrowDown size={11} />)}
        </button>
      </th>
    );
  };

  const activeBoardSprint = selectedSprintId ? (sprints.find((s) => s.id === selectedSprintId) ?? activeSprint) : activeSprint;

  const capital = activeProject && followsPreset(activeProject.workflow, "capex");
  const createLabel = capital ? "New purchase request" : "New ticket";
  const totals = activeTab === "board" && board && (
    <span className="num ticket-totals">
      {!narrow && activeBoardSprint ? formatShortSprintName(activeBoardSprint.name) + " · " : ""}
      {boardCounts.open} open{boardCounts.done > 0 ? ` · ${boardCounts.done} done` : ""}{board.total_story_points > 0 && ` · ${board.total_story_points} pts`}
    </span>
  );
  const projectActions = <>
    <button type="button" className="btn" data-testid="issues-new-project-btn"
      onClick={() => { setProjectTools(false); setCreateProjectOpen(true); }}><Plus size={14} />New project</button>
    <button type="button" className="btn" data-testid="issues-project-settings-btn"
      onClick={() => { setProjectTools(false); setProjectSettingsOpen(true); }}><Settings2 size={14} />Project settings</button>
  </>;

  return (
    <div className="work-issues" style={narrow ? S.stackSm : S.stack}>
      <div className="view-header ticket-heading">
        <div className="page-header-left" style={{ alignItems: "center" }}>
          <h1 className="view-title">Ticket board</h1>
          <select className="select inline-select" aria-label="Select ticket project" data-testid="issues-project-select" value={activeProjectKey} onChange={(e) => { setSelectedProjectKey(e.target.value); setSelectedSprintId(""); setActiveTab(undefined); setFilterStatus(""); setAllProjects(false); }}>
            {projects.map((p) => <option key={p.key} value={p.key}>{p.key} · {p.name}{p.archived ? " (archived)" : ""}</option>)}
          </select>
          {!narrow && totals}
        </div>
        {canWrite && (
          <div className="view-actions">
            {!narrow && projectActions}
            <button type="button" className="btn btn-primary" data-testid="issues-new-issue-btn" aria-label={createLabel}
              onClick={() => {
                setProjectTools(false);
                const release = activeTab === "release" ? activeBoardSprint ?? sprints[0] : undefined;
                setCreateIssueSprintId(release?.state === "completed" ? null : release?.id);
                setCreateIssueOpen(true);
              }}>
              <Plus size={14} />{narrow ? "New" : createLabel}
            </button>
            {narrow && <button type="button" className="btn btn-icon" aria-label="Project actions" title="Project actions"
              aria-expanded={projectTools} onClick={() => setProjectTools(!projectTools)}><Settings2 size={16} /></button>}
          </div>
        )}
        {narrow && canWrite && projectTools && <div className="view-actions ticket-project-tools">{projectActions}</div>}
      </div>

      <div className="subtabs" role="tablist" aria-label="Ticket views">
        {([
          ...(support ? [{ id: "follow-ups", label: "Follow-ups", testId: "issues-tab-follow-ups" }] : []),
          { id: "board", label: "Board", testId: "issues-tab-board" },
          ...(purchases ? [{ id: "budgets", label: "Budgets", testId: "issues-tab-budgets" }] : []),
          ...(software ? [{ id: "release", label: "Release", count: repliesDue, testId: "issues-tab-release" }] : []),
          { id: "backlog", label: "Backlog", testId: "issues-tab-backlog", count: board?.backlog_count },
          { id: "list", label: "List & Query", testId: "issues-tab-list" },
          { id: "metrics", label: "Metrics", testId: "issues-tab-metrics" },
        ] as Array<{ id: IssuesTab; label: string; testId: string; count?: number }>).map((tab) => (
          <button key={tab.id} type="button" role="tab" aria-selected={activeTab === tab.id} data-testid={tab.testId} className={`subtab${activeTab === tab.id ? " active" : ""}`} onClick={() => setActiveTab(tab.id)}>
            {tab.label}
            {typeof tab.count === "number" && tab.count > 0 && <span className="tab-count">{tab.count}</span>}
          </button>
        ))}
      </div>

      {activeTab === "board" && activeProject && (
        <BoardTab
          key={activeProjectKey + selectedSprintId} budgets={budgets.data} narrow={narrow} totals={totals} project={activeProject} board={board} sprints={sprints} selectedSprintId={selectedSprintId}
          onSelectSprintId={setSelectedSprintId} memberNames={memberNames} canWrite={canWrite}
          onSelectIssue={setSelectedIssueKey} onDropIssue={handleDropIssue} onStartSprint={handleStartSprint}
          onOpenCreateSprint={() => setCreateSprintOpen(true)} onOpenCompleteSprint={setCompleteSprintTarget}
          startingSprintId={startingSprintId}
        />
      )}

      {activeTab === "follow-ups" && support && <SupportDesk key={activeTenant + "/" + activeProjectKey}
        tickets={board?.columns.flatMap(c => c.issues) ?? []} members={memberNames} onOpen={setSelectedIssueKey}
        onCreate={canWrite ? () => setCreateIssueOpen(true) : undefined}
        error={boardQuery.isError} refreshing={boardQuery.isFetching} refresh={() => void boardQuery.refetch()} />}
      {activeTab === "budgets" && purchases && <PurchaseBudgets key={activeProjectKey}
        tenant={activeTenant} project={activeProjectKey} selected={selectedBudget} choose={setSelectedBudget}
        open={setSelectedIssueKey} canWrite={canWrite} create={() => setCreateIssueOpen(true)} />}

      {activeTab === "release" && activeProject && (activeBoardSprint || sprints.length
        ? <ReleasePanel key={activeProjectKey + (activeBoardSprint ?? sprints[0]).id}
            tenant={activeTenant} project={activeProject} sprint={activeBoardSprint ?? sprints[0]} sprints={sprints}
            members={members} names={memberNames} statusNames={statusNames} canWrite={canWrite}
            openTicket={key => {
              const project = key.split("-")[0];
              if (project !== activeProjectKey) { setSelectedProjectKey(project); setSelectedSprintId(""); setActiveTab(undefined); }
              setSelectedIssueKey(key);
            }}
            selectSprint={setSelectedSprintId} refresh={invalidateIssues}
            outstanding={followUps.data ?? []} checkQueue={() => void followUps.refetch()} />
        : <section className="work-empty">
            <h2>Plan a release</h2>
            <p>Group the work and verification for one release in a sprint.</p>
            {canWrite && <button className="btn btn-primary" onClick={() => setCreateSprintOpen(true)}>Create sprint</button>}
          </section>)}

      {activeTab === "backlog" && activeProject && (
        <div style={S.stack}>
          <div className="filter-bar">
            <span style={{ fontSize: "var(--fs-sm)", color: "var(--ink-muted)" }}>
              {activeSprint ? "1 active sprint" : "No active sprint"} · {countOf(plannedSprints.length, "planned sprint")} · {countOf(backlogIssues.length, "backlog ticket")}
            </span>
            {canWrite && <button type="button" className="btn" data-testid="issues-create-sprint-btn" onClick={() => setCreateSprintOpen(true)}><Plus size={14} />Create sprint</button>}
          </div>
          {activeSprint && (
            <BacklogGroup
              title={activeSprint.name} badge="active" targetSprintId={activeSprint.id}
              goal={cleanGoal(activeSprint.goal) || undefined}
              dateRange={formatDateRange(activeSprint.start_date, activeSprint.end_date) || undefined}
              action={canWrite ? <button type="button" className="btn btn-xs" data-testid={`complete-sprint-btn-${activeSprint.id}`} onClick={() => setCompleteSprintTarget(activeSprint)}>Complete sprint</button> : undefined}
              issues={allLoadedIssues.filter((i) => i.sprint_id === activeSprint.id)}
              statusNames={statusNames} memberNames={memberNames} canWrite={canWrite}
              movableSprints={movableSprints} onSelectIssue={setSelectedIssueKey} onMoveSprint={handleMoveSprint}
              onCreateIssueInGroup={() => { setCreateIssueSprintId(activeSprint.id); setCreateIssueOpen(true); }}
            />
          )}
          {plannedSprints.map((sprint) => (
            <BacklogGroup
              key={sprint.id} title={sprint.name} badge="planned" targetSprintId={sprint.id}
              goal={cleanGoal(sprint.goal) || undefined}
              dateRange={formatDateRange(sprint.start_date, sprint.end_date) || undefined}
              action={canWrite ? (activeSprint
                ? <button type="button" className="btn btn-xs" disabled title="Complete the active sprint before starting another">Start sprint</button>
                : <button type="button" className="btn btn-xs btn-primary" data-testid={`start-sprint-btn-${sprint.id}`} disabled={startingSprintId === sprint.id} onClick={() => handleStartSprint(sprint)}>Start sprint</button>) : undefined}
              issues={allLoadedIssues.filter((i) => i.sprint_id === sprint.id)}
              statusNames={statusNames} memberNames={memberNames} canWrite={canWrite}
              movableSprints={movableSprints} onSelectIssue={setSelectedIssueKey} onMoveSprint={handleMoveSprint}
              onCreateIssueInGroup={() => { setCreateIssueSprintId(sprint.id); setCreateIssueOpen(true); }}
            />
          ))}
          <BacklogGroup
            title="Backlog" badge="backlog" targetSprintId={null} issues={backlogIssues}
            statusNames={statusNames} memberNames={memberNames} canWrite={canWrite}
            movableSprints={movableSprints} onSelectIssue={setSelectedIssueKey} onMoveSprint={handleMoveSprint}
            onCreateIssueInGroup={() => { setCreateIssueSprintId(null); setCreateIssueOpen(true); }}
          />
          {loadMore}
        </div>
      )}

      {activeTab === "list" && activeProject && (
        <div style={{ display: "flex", flexDirection: "column", gap: 12, minWidth: 0 }}>
          <div style={{ display: "flex", flexDirection: "column", gap: 8 }}>
            <div style={{ display: "flex", alignItems: "center", gap: 8 }}>
              <div style={{ position: "relative", flex: 1, minWidth: 0, display: "flex", alignItems: "center" }}>
                <Search size={14} style={{ position: "absolute", left: 10, color: "var(--ink-faint)", pointerEvents: "none" }} />
                <input
                  type="search" className="input" data-testid="issues-query-input" aria-label="Search or filter tickets"
                  placeholder="Search tickets, comments, files and links"
                  value={searchInput} onChange={(e) => setSearchInput(e.target.value)}
                  style={{ width: "100%", paddingLeft: 30 }}
                />
              </div>
              <button type="button" className="btn btn-icon" aria-label="Query syntax help" data-testid="issues-query-help-btn" onClick={() => setQueryHelpOpen((v) => !v)}><HelpCircle size={14} /></button>
            </div>
            {queryHelpOpen && (
              <div style={S.helpBox}>
                <div style={{ fontWeight: 600, color: "var(--ink-primary)" }}>Query syntax examples (click to apply)</div>
                <div style={{ display: "flex", flexWrap: "wrap", gap: 6 }}>
                  {queryExamples.map((example) => (
                    <button key={example} type="button" className="filter-chip mono" style={{ height: 24, fontSize: 11 }} onClick={() => { setSearchInput(example); setQueryHelpOpen(false); }}>{example}</button>
                  ))}
                </div>
              </div>
            )}
            <div className="filter-bar">
              <div className="chip-group">
                {projects.length > 1 && <button type="button" aria-pressed={allProjects}
                  className={allProjects ? "filter-chip active" : "filter-chip"}
                  onClick={() => setAllProjects(!allProjects)}>All projects</button>}
                <select className="select inline-select" style={{ width: "auto" }} aria-label="Filter by type" value={filterType} onChange={(e) => setFilterType(e.target.value as IssueType | "")}>
                  <option value="">{queryHints.type ? `Type: ${queryHints.type}` : "All types"}</option>
                  {ISSUE_TYPE_OPTIONS.map((t) => <option key={t} value={t}>{ISSUE_TYPE_LABELS[t]}</option>)}
                </select>
                <select className="select inline-select" style={{ width: "auto" }} aria-label="Filter by priority" value={filterPriority} onChange={(e) => setFilterPriority(e.target.value as IssuePriority | "")}>
                  <option value="">{queryHints.priority ? `Priority: ${queryHints.priority}` : "All priorities"}</option>
                  {PRIORITY_OPTIONS.map((p) => <option key={p} value={p}>{PRIORITY_LABELS[p]}</option>)}
                </select>
                <select className="select inline-select" style={{ width: "auto" }} aria-label="Filter by status" value={filterStatus} onChange={(e) => setFilterStatus(e.target.value)}>
                  <option value="">{queryHints.status ? `Status: ${queryHints.status}` : "All statuses"}</option>
                  {activeProject.workflow.statuses.map((st) => <option key={st.key} value={st.key}>{st.name}</option>)}
                </select>
                <select className="select inline-select" style={{ width: "auto" }} aria-label="Filter by linked entity" value={filterEntityKind} onChange={(e) => setFilterEntityKind(e.target.value as LinkedEntityKind | "")}>
                  <option value="">{queryHints.linkedEntity ? `Linked: ${queryHints.linkedEntity}` : "All linked entities"}</option>
                  {LIST_LINKED_ENTITY_KINDS.map((kind) => <option key={kind} value={kind}>{LINKED_ENTITY_LABELS[kind]}</option>)}
                </select>
                <button type="button" className={`filter-chip${filterOverdue ? " active" : ""}`} onClick={() => setFilterOverdue((v) => !v)}>Overdue</button>
                <button type="button" className={`filter-chip${filterUnassigned ? " active" : ""}`} onClick={() => setFilterUnassigned((v) => !v)}>Unassigned</button>
                {hasActiveListFilters && <button type="button" className="btn btn-xs btn-ghost" onClick={clearListFilters}>Clear</button>}
              </div>
            </div>
          </div>

          {issuesQuery.isError ? (
            <div className="banner banner-error" role="alert">
              {structuredMode ? "Check the query or try one of the examples." : "Couldn’t load tickets."}
              <button className="btn-link" onClick={() => void issuesQuery.refetch()}>Try again</button>
            </div>
          ) : issuesQuery.isLoading ? <p className="cell-muted">Loading tickets…</p> : <>
          <div className="table-wrap">
            <table className="data-table stack-on-phone" style={{ width: "100%", tableLayout: "fixed" }}>
              <colgroup>
                <col style={{ width: 66 }} />
                <col />
                <col style={{ width: 72 }} />
                <col style={{ width: 76 }} />
                <col style={{ width: 118 }} />
                <col style={{ width: 106 }} />
                <col style={{ width: 110 }} />
                <col style={{ width: 64 }} />
                <col style={{ width: 38 }} />
              </colgroup>
              <thead>
                <tr>
                  {sortHeader("Key", "key")}
                  {sortHeader("Title", "title")}
                  <th>Type</th>
                  {sortHeader("Priority", "priority")}
                  {sortHeader("Status", "status")}
                  <th>Assignee</th>
                  <th>Sprint</th>
                  {sortHeader("Due", "due")}
                  {sortHeader("Pts", "points", true)}
                </tr>
              </thead>
              <tbody>
                {sortedListIssues.length === 0 ? (
                  <tr style={{ cursor: "default" }}><td colSpan={9} style={{ textAlign: "center", color: "var(--ink-muted)", padding: "24px 12px" }}>No tickets match the current filters.</td></tr>
                ) : (
                  sortedListIssues.map((issue) => {
                    const overdue = isIssueOverdue(issue.due_date, issue.status_category);
                    const match = structuredMode ? "" : ticketMatch(issue, issuesQuery.data, trimmedSearch);
                    const fullSprintName = issue.sprint_id ? (sprintNames.get(issue.sprint_id) ?? "Sprint") : "Backlog";
                    const open = () => {
                      if (issue.project_key !== activeProjectKey) {
                        setSelectedProjectKey(issue.project_key);
                        setSelectedSprintId("");
                      }
                      setSelectedIssueKey(issue.key);
                    };
                    return (
                      <tr key={issue.key} onClick={open}>
                        <td className="mono nowrap" style={{ verticalAlign: "middle" }}><button type="button" className="record-link">{issue.key}</button></td>
                        <td className="cell-focal cell-clip" title={issue.title} style={{ verticalAlign: "middle" }}>
                          {issue.title}<Decision issue={issue} />
                          {match && <div className="cell-muted" style={{ fontWeight: 400 }}>{match}</div>}
                        </td>
                        <td className="cell-muted nowrap" data-label="Type" style={{ verticalAlign: "middle" }}>{ISSUE_TYPE_SHORT_LABELS[issue.issue_type]}</td>
                        <td className="nowrap" data-label="Priority" style={{ verticalAlign: "middle" }}><PriorityLabel priority={issue.priority} /></td>
                        <td className="nowrap" data-label="Status" style={{ verticalAlign: "middle" }}><StatusLabel statusKey={issue.status} category={issue.status_category} statusNames={statusNames} /></td>
                        <td data-label="Assignee" style={{ verticalAlign: "middle" }}><Assignee userId={issue.assignee_id} memberNames={memberNames} /></td>
                        <td className="cell-muted cell-clip" data-label="Sprint" title={fullSprintName} style={{ verticalAlign: "middle" }}>{formatShortSprintName(fullSprintName)}</td>
                        <td className="date-cell nowrap" data-label="Due" style={{ color: overdue ? "var(--err-ink)" : "var(--ink-secondary)", fontWeight: overdue ? 600 : 400, verticalAlign: "middle" }}>{issue.due_date ? formatShortIssueDate(issue.due_date) : "—"}</td>
                        <td className="r num nowrap cell-muted" data-label="Points" style={{ verticalAlign: "middle" }}>{issue.story_points ?? "—"}</td>
                      </tr>
                    );
                  })
                )}
              </tbody>
            </table>
          </div>
          <div className="table-footer">
            <span>
              {hasActiveListFilters && sortedListIssues.length === total
                ? `${sortedListIssues.length} matching ${sortedListIssues.length === 1 ? "ticket" : "tickets"}`
                : `Showing ${sortedListIssues.length} of ${countOf(total, "ticket")}`}
            </span>
            {loadMore}
          </div></>}

        </div>
      )}

      {activeTab === "metrics" && (
        <MetricsTab
          metrics={metricsQuery.data}
          statusNames={statusNames}
          loading={metricsQuery.isLoading}
          onOpenOverdue={() => {
            clearListFilters();
            setFilterOverdue(true);
            setActiveTab("list");
          }}
        />
      )}

      <CreateProjectModal open={Boolean(createProjectOpen)} tenant={activeTenant} company={activeCompany} members={members} onClose={() => setCreateProjectOpen(false)} onCreated={(created) => { setCreateProjectOpen(false); setSelectedProjectKey(created.key); invalidateIssues(); }} />
      {activeProject && <ProjectSettingsModal open={projectSettingsOpen} tenant={activeTenant} project={activeProject} members={members} canWrite={canWrite} onClose={() => setProjectSettingsOpen(false)} onUpdated={() => { setProjectSettingsOpen(false); invalidateIssues(); }} />}
      <CreateIssueModal open={createIssueOpen} tenant={activeTenant} projects={projects} defaultProjectKey={activeProjectKey} sprints={sprints} defaultSprintId={createIssueSprintId !== undefined ? createIssueSprintId : (activeBoardSprint?.state === "completed" ? null : activeBoardSprint?.id ?? null)} defaultParentKey={null} members={members} onClose={() => setCreateIssueOpen(false)} onCreated={(detail) => { setCreateIssueOpen(false); setSelectedProjectKey(detail.issue.project_key); if (purchase(detail.issue) || support) setSelectedIssueKey(detail.issue.key); invalidateIssues(); }} />
      {activeProjectKey && <CreateSprintModal open={createSprintOpen} tenant={activeTenant} projectKey={activeProjectKey} onClose={() => setCreateSprintOpen(false)} onCreated={() => { setCreateSprintOpen(false); invalidateIssues(); }} />}
      {activeProjectKey && completeSprintTarget && (
        <CompleteSprintModal open={Boolean(completeSprintTarget)} tenant={activeTenant} projectKey={activeProjectKey} sprint={completeSprintTarget} plannedSprints={plannedSprints} openIssueCount={sprintCompletionCounts.open} doneIssueCount={sprintCompletionCounts.done} onClose={() => setCompleteSprintTarget(null)} onCompleted={() => { setCompleteSprintTarget(null); setSelectedSprintId(""); invalidateIssues(); }} />
      )}
      <IssueDetailDrawer tenant={activeTenant} issueKey={selectedIssueKey} relatedIssues={[...(board?.columns.flatMap((c) => c.issues) ?? []), ...allLoadedIssues]} project={activeProject} sprints={sprints} members={members} canWrite={canWrite} onClose={() => setSelectedIssueKey(null)} onSelectIssue={(next) => {
        const project = next.split("-")[0];
        if (project !== activeProjectKey) { setSelectedProjectKey(project); setSelectedSprintId(""); }
        setSelectedIssueKey(next);
      }} onBudget={id => {
        setSelectedIssueKey(null);
        setSelectedBudget(id);
        setActiveTab("budgets");
      }} onRelease={sprint => {
        setSelectedIssueKey(null);
        setSelectedSprintId(sprint);
        setActiveTab("release");
      }} onMutated={invalidateIssues} />
    </div>
  );
}
