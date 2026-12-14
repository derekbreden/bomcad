import React, { useEffect, useMemo, useState } from "react";
import { useQuery } from "@tanstack/react-query";
import { AlertTriangle, CheckCircle2, Play, ShoppingCart } from "lucide-react";
import { bomcadApi } from "../../api/client";
import { DrawerModal } from "../../components/DrawerModal";
import { parseDecimal, todayIsoDate } from "../../lib/format";
import { emitNavHints } from "../../lib/navHints";
import { useCapabilities } from "../../state/AppStateContext";
import type {
  DestinationId,
  WorkOrderAvailabilityReport,
  WorkOrderComponentRecord,
} from "../../types/domain";

export interface WoReleaseModalJob {
  workOrderId: string;
  partId: string;
  targetQty: number;
  dueDate: string;
  plantId: string;
  components: WorkOrderComponentRecord[];
}

export interface WoReleaseModalProps {
  job: WoReleaseModalJob | null;
  activeTenant: string;
  activeCompany: string;
  isLiveServerConnected: boolean;
  liveAuthenticated: boolean;
  onClose: () => void;
  onReleased: (woId: string, overrideUsed: boolean) => Promise<void> | void;
  navigate: (dest: DestinationId) => void;
  pushToast: (toast: { tone: "ok" | "warn" | "error" | "info"; title: string; detail?: string }) => void;
  reportApiError: (actionLabel: string, err: unknown) => void;
}

export function WoReleaseModal({
  job,
  activeTenant,
  activeCompany,
  isLiveServerConnected,
  liveAuthenticated,
  onClose,
  onReleased,
  navigate,
  pushToast,
  reportApiError,
}: WoReleaseModalProps) {
  const caps = useCapabilities();
  const canReleaseCap = !isLiveServerConnected || caps.can_release_production;
  const canOrderMissingCap =
    !isLiveServerConnected ||
    caps.can_create_draft_po ||
    caps.can_create_requisition ||
    caps.can_manage_procurement;
  const [allowOverride, setAllowOverride] = useState(false);
  const [overrideReason, setOverrideReason] = useState("");
  const [submitting, setSubmitting] = useState(false);

  useEffect(() => {
    if (!job) return;
    setAllowOverride(false);
    setOverrideReason("");
  }, [job]);

  const availabilityQuery = useQuery({
    queryKey: ["wo-availability", activeTenant, job?.workOrderId ?? "", activeCompany],
    queryFn: () => bomcadApi.getWorkOrderAvailability(activeTenant, job!.workOrderId, activeCompany),
    enabled: liveAuthenticated && Boolean(job?.workOrderId),
    retry: false,
  });

  const report = useMemo<WorkOrderAvailabilityReport | null>(() => {
    if (!job) return null;
    if (isLiveServerConnected) {
      return availabilityQuery.data ?? null;
    }
    const components = job.components.map((c) => {
      const req = parseDecimal(c.qty_required);
      const issued = parseDecimal(c.qty_issued ?? "0");
      const remaining = Math.max(0, req - issued);
      return {
        part_id: c.part_id,
        description: c.description || c.part_id,
        unit: c.unit || "ea",
        qty_required: c.qty_required,
        qty_issued: c.qty_issued ?? "0",
        qty_remaining: String(remaining),
        on_hand: String(remaining),
        available: String(remaining),
        shortfall: "0",
        is_available: true,
        status: "available",
        incoming_qty: "0",
      };
    });
    return {
      work_order_id: job.workOrderId,
      company: activeCompany,
      plant_id: job.plantId,
      status: "planned",
      all_available: true,
      missing_count: 0,
      total_components: components.length,
      components,
      missing_parts: [],
    };
  }, [job, isLiveServerConnected, availabilityQuery.data, activeCompany]);

  const missingCount = report?.missing_count ?? 0;
  const hasMissingParts = missingCount > 0;
  const canRelease = Boolean(
    job &&
      canReleaseCap &&
      !submitting &&
      (!isLiveServerConnected || !availabilityQuery.isLoading) &&
      (!hasMissingParts || allowOverride),
  );

  const handleOrderMissingParts = () => {
    if (!report || report.missing_parts.length === 0) return;
    emitNavHints({
      "bomcad.inventory.tab": "purchasing",
      "bomcad.inventory.orderMissingParts": JSON.stringify(
        report.missing_parts.map((mp) => ({
          part_id: mp.part_id,
          description: mp.description,
          shortfall: mp.shortfall,
          unit: mp.unit,
        })),
      ),
    });
    onClose();
    navigate("ops.inventory");
  };

  const handleConfirmRelease = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!job || !canRelease) return;
    setSubmitting(true);
    try {
      if (isLiveServerConnected) {
        const res = await bomcadApi.releaseWorkOrder(activeTenant, job.workOrderId, {
          company: activeCompany,
          release_date: todayIsoDate(),
          allow_missing_parts_override: hasMissingParts ? allowOverride : false,
          override_reason: hasMissingParts && overrideReason.trim() ? overrideReason.trim() : undefined,
        });
        await onReleased(job.workOrderId, Boolean(res.missing_parts_override));
      } else {
        await onReleased(job.workOrderId, hasMissingParts && allowOverride);
      }
      pushToast({
        tone: hasMissingParts ? "warn" : "ok",
        title: `Released Work Order ${job.workOrderId}`,
        detail: hasMissingParts
          ? `Released with missing-parts override (${missingCount} component(s) still short).`
          : `All components verified available — ready for shop-floor kitting and execution.`,
      });
      onClose();
    } catch (err) {
      reportApiError(`Release ${job.workOrderId}`, err);
    } finally {
      setSubmitting(false);
    }
  };

  return (
    <DrawerModal
      open={Boolean(job)}
      onClose={onClose}
      title={job ? `Release & Missing-Parts Check · ${job.workOrderId}` : "Release Work Order"}
      subtitle={
        job
          ? `${job.partId} · Qty ${job.targetQty} EA${job.dueDate ? ` · Due ${job.dueDate}` : ""} · Live material availability gate`
          : undefined
      }
      variant="modal"
      width="lg"
      testId="wo-release-modal"
      footer={
        <div
          style={{
            display: "flex",
            width: "100%",
            justifyContent: "space-between",
            alignItems: "center",
            gap: 8,
            flexWrap: "wrap",
          }}
        >
          <div>
            {hasMissingParts && canOrderMissingCap && (
              <button
                type="button"
                className="btn"
                data-testid="wo-order-missing-parts-btn"
                onClick={handleOrderMissingParts}
              >
                <ShoppingCart size={13} />
                <span>Order Missing Parts ({missingCount})</span>
              </button>
            )}
          </div>
          <div style={{ display: "flex", gap: 8 }}>
            <button type="button" className="btn" onClick={onClose}>
              Cancel
            </button>
            <button
              type="submit"
              form="wo-release-form"
              className="btn btn-primary"
              data-testid="wo-confirm-release-btn"
              disabled={!canRelease}
              title={!canReleaseCap ? "Requires production release capability" : undefined}
            >
              <Play size={13} />
              <span>
                {submitting
                  ? "Releasing…"
                  : hasMissingParts
                    ? "Release with Override"
                    : "Release to Shop Floor"}
              </span>
            </button>
          </div>
        </div>
      }
    >
      {job && (
        <form
          id="wo-release-form"
          onSubmit={(e) => void handleConfirmRelease(e)}
          style={{ display: "flex", flexDirection: "column", gap: 14 }}
        >
          {isLiveServerConnected && availabilityQuery.isLoading ? (
            <div className="banner banner-info">Checking live shelf stock and incoming PO dates for all components…</div>
          ) : isLiveServerConnected && availabilityQuery.error ? (
            <div className="banner banner-error">
              Unable to load live component availability for {job.workOrderId}. Retry or check stock levels before releasing.
            </div>
          ) : report ? (
            <>
              {hasMissingParts ? (
                <div className="banner banner-error" data-testid="wo-release-missing-warning">
                  <div style={{ display: "flex", gap: 8, alignItems: "flex-start" }}>
                    <AlertTriangle size={16} style={{ flexShrink: 0, marginTop: 1 }} />
                    <div>
                      <strong>
                        {missingCount} component(s) short of available stock
                      </strong>
                      <div style={{ fontSize: "var(--text-xs)", marginTop: 2 }}>
                        Missing:{" "}
                        <span className="mono">
                          {report.missing_parts
                            .map((p) => `${p.part_id} (-${p.shortfall} ${p.unit})`)
                            .join(", ")}
                        </span>
                        . Order the missing parts or confirm an override below to release anyway.
                      </div>
                    </div>
                  </div>
                </div>
              ) : (
                <div className="banner banner-ok" data-testid="wo-release-ready-banner">
                  <div style={{ display: "flex", gap: 8, alignItems: "center" }}>
                    <CheckCircle2 size={15} />
                    <span>
                      <strong>All {report.total_components} component(s) available.</strong> Ready to release to the shop floor.
                    </span>
                  </div>
                </div>
              )}

              {report.components.length === 0 ? (
                <div style={{ fontSize: "var(--text-sm)", color: "var(--text-secondary)" }}>
                  No BOM components attached to this work order — ready to release immediately.
                </div>
              ) : (
                <div className="table-wrap" data-testid="wo-release-availability-table">
                  <table className="data-table">
                    <thead>
                      <tr>
                        <th>Component</th>
                        <th className="align-right">Required</th>
                        <th className="align-right">On Hand</th>
                        <th className="align-right">Available</th>
                        <th className="align-right">Shortfall</th>
                        <th>Next Incoming PO</th>
                      </tr>
                    </thead>
                    <tbody>
                      {report.components.map((comp) => {
                        const shortNum = parseDecimal(comp.shortfall);
                        return (
                          <tr key={comp.part_id}>
                            <td>
                              <div className="mono" style={{ fontWeight: 700 }}>
                                {comp.part_id}
                              </div>
                              {comp.description && comp.description !== comp.part_id && (
                                <div style={{ fontSize: "var(--text-xs)", color: "var(--text-secondary)" }}>
                                  {comp.description}
                                </div>
                              )}
                            </td>
                            <td className="align-right mono num">
                              {comp.qty_required} {comp.unit}
                            </td>
                            <td className="align-right mono num">{comp.on_hand}</td>
                            <td className="align-right mono num" style={{ fontWeight: 650 }}>
                              {comp.available}
                            </td>
                            <td className="align-right">
                              {shortNum > 0 ? (
                                <span className="badge badge-red mono num">
                                  -{comp.shortfall} {comp.unit}
                                </span>
                              ) : (
                                <span className="badge badge-green">Ready</span>
                              )}
                            </td>
                            <td>
                              {comp.next_po_date || comp.next_po_id ? (
                                <div className="mono" style={{ fontSize: "var(--text-xs)" }}>
                                  <strong>{comp.next_po_date || "Scheduled"}</strong>
                                  {comp.next_po_id ? (
                                    <span style={{ color: "var(--text-muted)", marginLeft: 5 }}>
                                      ({comp.next_po_id} · +{comp.incoming_qty})
                                    </span>
                                  ) : null}
                                </div>
                              ) : (
                                <span style={{ fontSize: "var(--text-xs)", color: "var(--text-muted)" }}>
                                  None scheduled
                                </span>
                              )}
                            </td>
                          </tr>
                        );
                      })}
                    </tbody>
                  </table>
                </div>
              )}

              {hasMissingParts && (
                <div
                  style={{
                    padding: 12,
                    borderRadius: "var(--radius-md)",
                    border: "1px solid var(--border-hairline)",
                    background: "var(--bg-panel)",
                    display: "flex",
                    flexDirection: "column",
                    gap: 10,
                  }}
                >
                  <label
                    style={{
                      display: "inline-flex",
                      alignItems: "center",
                      gap: 8,
                      cursor: "pointer",
                      fontSize: "var(--text-sm)",
                    }}
                  >
                    <input
                      type="checkbox"
                      data-testid="wo-release-override-checkbox"
                      checked={allowOverride}
                      onChange={(e) => setAllowOverride(e.target.checked)}
                    />
                    <span>
                      <strong>Override Missing Parts &amp; Release Anyway</strong> — start setup/machining while missing stock is on order
                    </span>
                  </label>
                  {allowOverride && (
                    <div className="field">
                      <label htmlFor="wo-override-reason">Override Reason (optional audit note)</label>
                      <input
                        id="wo-override-reason"
                        className="input"
                        data-testid="wo-release-override-reason"
                        placeholder="e.g. Fasteners arriving tomorrow morning; starting CNC machining today"
                        value={overrideReason}
                        onChange={(e) => setOverrideReason(e.target.value)}
                      />
                    </div>
                  )}
                </div>
              )}
            </>
          ) : null}
        </form>
      )}
    </DrawerModal>
  );
}
