import { useMemo, useState } from "react";
import { ArrowUpDown, CalendarClock, Flame, Printer, Search } from "lucide-react";
import { RowActionMenu, type RowActionItem } from "../../../components/RowActionMenu";
import { formatMoney, formatShortDate, parseDecimal, todayIsoDate } from "../../../lib/format";
import {
  computeJobCosts,
  printWorkOrderTraveler,
  type ShopFilter,
  type ShopSort,
  type ShopWorkOrder,
} from "./shopTypes";

export interface WorkOrderTableProps {
  workOrders: ShopWorkOrder[];
  focusedWoId: string | null;
  costingByWo: Record<string, Record<string, unknown> | undefined>;
  canRelease: boolean;
  canClock: boolean;
  canEditPlanning: boolean;
  onFocusWo: (woId: string) => void;
  onOpenRelease: (wo: ShopWorkOrder) => void;
  onOpenBenchFor: (wo: ShopWorkOrder) => void;
  onOpenDrawer: (wo: ShopWorkOrder) => void;
  onOpenCompleteFg: (wo: ShopWorkOrder) => void;
  onOpenSplit: (wo: ShopWorkOrder) => void;
  onOpenReschedule: (wos: ShopWorkOrder[]) => void;
  onToggleRush: (wos: ShopWorkOrder[], nextRush: boolean) => void;
  onBulkRelease: (wos: ShopWorkOrder[]) => void;
}

const FILTERS: Array<{ key: ShopFilter; label: string }> = [
  { key: "all", label: "All" },
  { key: "running", label: "Running" },
  { key: "paused", label: "Paused" },
  { key: "released", label: "Released" },
  { key: "planned", label: "Planned" },
  { key: "rush", label: "Rush" },
  { key: "missing_parts", label: "Missing parts" },
  { key: "overdue", label: "Overdue" },
];

export function WorkOrderTable({
  workOrders,
  focusedWoId,
  costingByWo,
  canRelease,
  canClock,
  canEditPlanning,
  onFocusWo,
  onOpenRelease,
  onOpenBenchFor,
  onOpenDrawer,
  onOpenCompleteFg,
  onOpenSplit,
  onOpenReschedule,
  onToggleRush,
  onBulkRelease,
}: WorkOrderTableProps) {
  const [filter, setFilter] = useState<ShopFilter>("all");
  const [search, setSearch] = useState("");
  const [sort, setSort] = useState<ShopSort>("due_asc");
  const [selectedIds, setSelectedIds] = useState<Set<string>>(new Set());

  const today = todayIsoDate();

  const visible = useMemo(() => {
    const query = search.trim().toLowerCase();
    const list = workOrders.filter(wo => {
      if (query) {
        const hay = `${wo.workOrderId} ${wo.partId} ${wo.partName} ${wo.salesOrderId ?? ""} ${wo.customerName ?? ""}`.toLowerCase();
        if (!hay.includes(query)) return false;
      }
      if (filter === "rush") return wo.isRush;
      if (filter === "running") return wo.statusLabel === "Running";
      if (filter === "paused") return wo.statusLabel === "Paused";
      if (filter === "released") return wo.statusLabel === "Released";
      if (filter === "planned") return wo.statusLabel === "Planned";
      if (filter === "overdue") return Boolean(wo.dueDate && wo.dueDate < today && wo.statusLabel !== "Completed");
      if (filter === "missing_parts") {
        return wo.components.some(c => c.available !== undefined && Math.max(0, parseDecimal(c.qty_required) - parseDecimal(c.qty_issued ?? "0")) > c.available);
      }
      return true;
    });

    const rank = (p: ShopWorkOrder["priority"]) => (p === "rush" ? 0 : p === "high" ? 1 : 2);
    return [...list].sort((a, b) => {
      if (sort === "priority") return rank(a.priority) - rank(b.priority) || a.dueDate.localeCompare(b.dueDate);
      if (sort === "due_desc") return b.dueDate.localeCompare(a.dueDate);
      return a.dueDate.localeCompare(b.dueDate);
    });
  }, [workOrders, filter, search, sort, today]);

  const selectedOrders = visible.filter(wo => selectedIds.has(wo.workOrderId));
  const focusedWo = visible.find(wo => wo.workOrderId === focusedWoId) ?? visible[0];
  const focusedCosts = focusedWo ? computeJobCosts(focusedWo, costingByWo[focusedWo.workOrderId]) : null;

  function toggleOne(id: string) {
    setSelectedIds(prev => {
      const next = new Set(prev);
      if (next.has(id)) next.delete(id);
      else next.add(id);
      return next;
    });
  }

  return (
    <div style={{ display: "grid", gap: 14 }} data-testid="wo-cohv-table">
      <div className="shop-filter-bar">
        <div className="shop-filter-pills" role="group" aria-label="Filter work orders">
          {FILTERS.map(item => (
            <button
              key={item.key}
              type="button"
              data-testid={`wo-filter-${item.key}`}
              className={"shop-filter-pill" + (filter === item.key ? " is-active" : "")}
              onClick={() => setFilter(item.key)}
            >
              {item.label}
            </button>
          ))}
        </div>

        <div style={{ display: "flex", flexWrap: "wrap", gap: 8, alignItems: "center" }}>
          <div style={{ position: "relative" }}>
            <Search size={14} style={{ position: "absolute", left: 10, top: "50%", transform: "translateY(-50%)", color: "var(--ink-muted)" }} />
            <input
              type="search"
              className="input"
              style={{ paddingLeft: 30, width: 210 }}
              placeholder="Search WO, part, SO…"
              data-testid="wo-cohv-search"
              value={search}
              onChange={e => setSearch(e.target.value)}
            />
          </div>
          <button
            type="button"
            className="btn"
            data-testid="wo-cohv-sort-btn"
            onClick={() => setSort(prev => (prev === "due_asc" ? "priority" : prev === "priority" ? "due_desc" : "due_asc"))}
          >
            <ArrowUpDown size={14} /> {sort === "priority" ? "Priority" : sort === "due_desc" ? "Due ↓" : "Due ↑"}
          </button>
        </div>
      </div>

      {selectedOrders.length > 0 && (
        <div className="shop-section-box" style={{ display: "flex", flexWrap: "wrap", alignItems: "center", justifyContent: "space-between", padding: "10px 14px" }}>
          <strong style={{ fontSize: 13 }}>{selectedOrders.length} selected</strong>
          <div style={{ display: "flex", flexWrap: "wrap", gap: 8 }}>
            {canRelease && selectedOrders.some(wo => wo.statusLabel === "Planned") && (
              <button type="button" className="btn btn-primary" data-testid="wo-bulk-release-btn" onClick={() => onBulkRelease(selectedOrders)}>
                Release planned
              </button>
            )}
            {(canRelease || canEditPlanning) && (
              <>
                <button type="button" className="btn" data-testid="wo-bulk-rush-btn" onClick={() => onToggleRush(selectedOrders, true)}>
                  <Flame size={14} /> Mark Rush
                </button>
                <button type="button" className="btn" data-testid="wo-bulk-reschedule-btn" onClick={() => onOpenReschedule(selectedOrders)}>
                  <CalendarClock size={14} /> Reschedule
                </button>
              </>
            )}
            <button
              type="button"
              className="btn"
              data-testid="wo-bulk-travelers-btn"
              onClick={() => selectedOrders.forEach(printWorkOrderTraveler)}
            >
              <Printer size={14} /> Print travelers
            </button>
          </div>
        </div>
      )}

      <div className="table-wrap">
        <table className="data-table">
          <thead>
            <tr>
              <th style={{ width: 34 }}><span className="visually-hidden">Select</span></th>
              <th>Work Order</th>
              <th>Part &amp; Revision</th>
              <th>Operations</th>
              <th>Status</th>
              <th>Due</th>
              <th style={{ textAlign: "right" }}>Actions</th>
            </tr>
          </thead>
          <tbody>
            {visible.map(wo => {
              const isSelected = selectedIds.has(wo.workOrderId);
              const menuItems: RowActionItem[] = [
                { label: "Operations & kit", onClick: () => onOpenDrawer(wo) },
                ...(canClock ? [{
                  label: "Receive Finished Goods",
                  testId: `wo-complete-btn-${wo.workOrderId}`,
                  onClick: () => onOpenCompleteFg(wo),
                }] : []),
                ...(canRelease ? [{
                  label: "Split work order",
                  onClick: () => onOpenSplit(wo),
                }] : []),
                { label: "Print traveler", onClick: () => printWorkOrderTraveler(wo) },
              ];

              return (
                <tr
                  key={wo.workOrderId}
                  className={isSelected ? "selected" : undefined}
                  data-testid={`wo-table-row-${wo.workOrderId}`}
                  onClick={() => onFocusWo(wo.workOrderId)}
                >
                  <td onClick={e => e.stopPropagation()}>
                    <input
                      type="checkbox"
                      aria-label={`Select ${wo.workOrderId}`}
                      data-testid={`wo-select-${wo.workOrderId}`}
                      checked={isSelected}
                      onChange={() => toggleOne(wo.workOrderId)}
                    />
                  </td>
                  <td>
                    <div style={{ display: "flex", flexWrap: "wrap", alignItems: "center", gap: 6 }}>
                      <strong>{wo.workOrderId}</strong>
                      {wo.isRush && <span className="rush-mark shop-status-pill" data-tone="err" data-testid={`wo-rush-pill-${wo.workOrderId}`}>Rush</span>}
                      {wo.priority === "high" && !wo.isRush && <span className="shop-status-pill" data-tone="warn">High priority</span>}
                      {wo.external && <span className="shop-status-pill" data-tone="info">{wo.external.system}</span>}
                    </div>
                    {wo.salesOrderId && <div style={{ fontSize: 12, color: "var(--ink-muted)" }}>{wo.salesOrderId}</div>}
                  </td>
                  <td>
                    <div style={{ display: "flex", alignItems: "center", gap: 6, flexWrap: "wrap" }}>
                      <strong>{wo.partId}</strong>
                      <span className="shop-status-pill">Rev {wo.revision}</span>
                    </div>
                    <div style={{ fontSize: 12, color: "var(--ink-muted)" }}>{wo.partName} · Qty {wo.targetQty}</div>
                  </td>
                  <td style={{ fontSize: 12, fontVariantNumeric: "tabular-nums" }}>
                    {wo.operations.map(op => (
                      <div key={op.key}>
                        OP{op.seq} {op.description}: {op.confirmedGood}/{wo.targetQty}
                        {op.releasedToNext > 0 && op.nextSeq ? ` (${op.releasedToNext} → OP${op.nextSeq})` : ""}
                      </div>
                    ))}
                  </td>
                  <td>
                    <span
                      className="shop-status-pill"
                      data-tone={wo.statusLabel === "Running" || wo.statusLabel === "Completed" ? "ok" : wo.statusLabel === "Paused" ? "warn" : wo.statusLabel === "QA Hold" ? "err" : undefined}
                    >
                      {wo.statusLabel}
                    </span>
                  </td>
                  <td style={{ fontVariantNumeric: "tabular-nums" }}>
                    {wo.dueDate ? formatShortDate(wo.dueDate, true) : "—"}
                  </td>
                  <td style={{ textAlign: "right" }} onClick={e => e.stopPropagation()}>
                    <div style={{ display: "inline-flex", flexWrap: "wrap", gap: 6, justifyContent: "flex-end", alignItems: "center" }}>
                      {wo.statusLabel === "Planned" && canRelease && (
                        <button
                          type="button"
                          className="btn btn-primary"
                          data-testid={`wo-release-btn-${wo.workOrderId}`}
                          onClick={() => onOpenRelease(wo)}
                        >
                          Release
                        </button>
                      )}
                      {wo.statusLabel !== "Planned" && canClock && (
                        <button
                          type="button"
                          className="btn"
                          data-testid={`wo-clock-in-btn-${wo.workOrderId}`}
                          onClick={() => onOpenBenchFor(wo)}
                        >
                          Clock
                        </button>
                      )}
                      {(canRelease || canEditPlanning) && (
                        <>
                          <button
                            type="button"
                            className="btn btn-ghost"
                            data-testid={`wo-reschedule-btn-${wo.workOrderId}`}
                            onClick={() => onOpenReschedule([wo])}
                          >
                            Reschedule
                          </button>
                          <button
                            type="button"
                            className="btn btn-ghost"
                            data-testid={`wo-rush-toggle-${wo.workOrderId}`}
                            onClick={() => onToggleRush([wo], !wo.isRush)}
                          >
                            {wo.isRush ? "Unrush" : "Rush"}
                          </button>
                        </>
                      )}
                      <RowActionMenu menuLabel={`Actions for ${wo.workOrderId}`} overflow={menuItems} />
                    </div>
                  </td>
                </tr>
              );
            })}
          </tbody>
        </table>
      </div>

      {focusedWo && focusedCosts && (
        <div className="shop-section-box" data-testid="mes-job-costing-card" style={{ display: "flex", flexWrap: "wrap", justifyContent: "space-between", alignItems: "center" }}>
          <div style={{ display: "flex", flexWrap: "wrap", gap: "6px 14px", alignItems: "center", fontSize: 13 }}>
            <strong>Job costing · {focusedWo.workOrderId}</strong>
            {focusedCosts.started ? (
              <>
                <strong>{formatMoney(focusedCosts.total)}</strong>
                <span>Mat {formatMoney(focusedCosts.material)} · Lab {formatMoney(focusedCosts.labor)}</span>
                {focusedCosts.quoted > 0 && focusedCosts.marginPct !== null && (
                  <span>Gross margin: {focusedCosts.marginPct.toFixed(1)}%</span>
                )}
              </>
            ) : (
              <span style={{ color: "var(--ink-secondary)" }}>Gross margin: — (Not started)</span>
            )}
          </div>
          <button type="button" className="btn btn-ghost" onClick={() => onOpenDrawer(focusedWo)}>
            Inspect operations &amp; costing
          </button>
        </div>
      )}
    </div>
  );
}
