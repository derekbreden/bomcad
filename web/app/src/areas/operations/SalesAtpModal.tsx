import { useEffect, useMemo, useState } from "react";
import {
  AlertTriangle,
  ArrowRight,
  Calendar,
  CheckCircle2,
  Factory,
  Layers,
  RefreshCw,
  Send,
  Truck,
} from "lucide-react";
import { bomcadApi } from "../../api/client";
import { DrawerModal } from "../../components/DrawerModal";
import { formatEnumLabel } from "../../lib/enumLabels";
import { parseDecimal, todayIsoDate } from "../../lib/format";
import { useShowSapCodes } from "../../lib/preferences";
import { useCapabilities } from "../../state/AppStateContext";
import type {
  ItemRecord,
  PlantRecord,
  SalesAtpResponse,
  StageRescueStoResponse,
} from "../../types/domain";

export interface SalesAtpInitialContext {
  partId: string;
  description?: string;
  requestedPlant: string;
  qtyRequested: string;
  requestedDate?: string;
  salesOrderId?: string;
}

export interface SalesAtpModalProps {
  open: boolean;
  onClose: () => void;
  tenant: string;
  company: string;
  isLiveServerConnected: boolean;
  initial: SalesAtpInitialContext | null;
  items: Array<{ id: string; version: number; data: ItemRecord }>;
  plants: Array<{ id: string; version: number; data: PlantRecord }>;
  onOpenApprovals: (proposalId: string) => void;
  onToast: (toast: { tone: "ok" | "warn" | "error" | "info"; title: string; detail?: string }) => void;
  onError: (context: string, err: unknown) => void;
}

function asText(val: unknown, fallback = "—"): string {
  if (val === null || val === undefined) return fallback;
  if (typeof val === "string") return val.trim() || fallback;
  if (typeof val === "number" || typeof val === "boolean") return String(val);
  return fallback;
}

function formatReceiptSource(raw: unknown): string {
  const text = asText(raw, "Scheduled Receipt");
  switch (text.toLowerCase()) {
    case "purchase_order":
      return "Purchase Order";
    case "work_order":
      return "Work Order";
    case "stock_transfer_order":
      return "Stock Transfer (STO)";
    default:
      return formatEnumLabel(text);
  }
}

function describeLegKind(leg: Record<string, unknown>): { label: string; detail: string; badge: string } {
  const kind = leg.kind;
  if (typeof kind === "string") {
    return { label: formatEnumLabel(kind), detail: "", badge: "badge-teal" };
  }
  if (kind && typeof kind === "object") {
    const obj = kind as Record<string, unknown>;
    if ("LocalStock" in obj || obj.type === "local_stock") {
      return { label: "Local Stock", detail: "Immediate ship from requesting plant", badge: "badge-green" };
    }
    if ("CrossPlantTransfer" in obj) {
      const inner = (obj.CrossPlantTransfer ?? {}) as Record<string, unknown>;
      const td = inner.transit_working_days ?? 0;
      const cd = inner.customs_days ?? 0;
      return {
        label: "Cross-Plant Transfer (STO)",
        detail: `${String(td)} transit working day(s)${Number(cd) > 0 ? ` + ${String(cd)} customs day(s)` : ""}`,
        badge: "badge-blue",
      };
    }
    if ("CrossPlantScheduledReceipt" in obj) {
      const inner = (obj.CrossPlantScheduledReceipt ?? {}) as Record<string, unknown>;
      const td = inner.transit_working_days ?? 0;
      return {
        label: "Cross-Plant Receipt + STO",
        detail: `Incoming receipt + ${String(td)} transit day(s)`,
        badge: "badge-blue",
      };
    }
    if ("LocalScheduledReceipt" in obj || "ScheduledReceipt" in obj) {
      const inner = ((obj.LocalScheduledReceipt ?? obj.ScheduledReceipt) ?? {}) as Record<string, unknown>;
      return {
        label: "Scheduled Receipt",
        detail: inner.receipt_id ? `Ref ${String(inner.receipt_id)}` : "Open PO / Work Order",
        badge: "badge-amber",
      };
    }
    if ("FiniteCtpMake" in obj) {
      const inner = (obj.FiniteCtpMake ?? {}) as Record<string, unknown>;
      return {
        label: "Finite-Capacity CTP Make",
        detail: inner.mfg_completion_date
          ? `Shop completion ${String(inner.mfg_completion_date)}`
          : "Capacity-constrained build",
        badge: "badge-orange",
      };
    }
    const firstKey = Object.keys(obj)[0];
    if (firstKey) {
      return {
        label: firstKey.replace(/([A-Z])/g, " $1").trim(),
        detail: "",
        badge: "badge-neutral",
      };
    }
  }
  return { label: "Supply Leg", detail: "", badge: "badge-neutral" };
}

export function SalesAtpModal({
  open,
  onClose,
  tenant,
  company,
  isLiveServerConnected,
  initial,
  items,
  plants,
  onOpenApprovals,
  onToast,
  onError,
}: SalesAtpModalProps) {
  const caps = useCapabilities();
  const [showSapCodes] = useShowSapCodes();
  const canStageSto =
    caps.can_write_sales || caps.can_write_draft || caps.can_edit_planning_params || caps.is_admin;
  const defaultPlant = plants[0]?.data?.plant_id ?? plants[0]?.id ?? "MAIN";
  const [partId, setPartId] = useState("");
  const [requestedPlant, setRequestedPlant] = useState(defaultPlant);
  const [qtyRequested, setQtyRequested] = useState("1");
  const [requestedDate, setRequestedDate] = useState(todayIsoDate);
  const [salesOrderId, setSalesOrderId] = useState("");
  const [allowSplit, setAllowSplit] = useState(true);
  const [allowCtp, setAllowCtp] = useState(true);

  const [evaluating, setEvaluating] = useState(false);
  const [result, setResult] = useState<SalesAtpResponse | null>(null);

  const [stoFromPlant, setStoFromPlant] = useState("");
  const [stoQty, setStoQty] = useState("");
  const [stoDueDate, setStoDueDate] = useState("");
  const [stoReason, setStoReason] = useState("");
  const [stagingSto, setStagingSto] = useState(false);
  const [stagedSto, setStagedSto] = useState<StageRescueStoResponse | null>(null);

  const runAtpEvaluation = async (params: {
    part: string;
    plant: string;
    qty: string;
    reqDate: string;
    soId: string;
    split: boolean;
    ctp: boolean;
  }) => {
    const cleanPart = params.part.trim();
    if (!cleanPart) return;
    if (!isLiveServerConnected) {
      onToast({
        tone: "info",
        title: "Connect to your live workspace to run Multi-Plant ATP/CTP",
      });
      return;
    }
    setEvaluating(true);
    setStagedSto(null);
    try {
      const res = await bomcadApi.evaluateSalesAtp(tenant, {
        company,
        part_id: cleanPart,
        requested_plant: params.plant.trim() || undefined,
        qty_requested: Math.max(0.01, parseDecimal(params.qty) || 1),
        requested_date: params.reqDate || undefined,
        allow_split: params.split,
        allow_ctp: params.ctp,
        sales_order_id: params.soId.trim() || undefined,
      });
      setResult(res);
      if (res.recommended_rescue_sto) {
        setStoFromPlant(res.recommended_rescue_sto.from_plant);
        setStoQty(res.recommended_rescue_sto.qty);
        setStoDueDate(res.recommended_rescue_sto.estimated_arrival_date || params.reqDate || todayIsoDate());
        setStoReason(
          `ATP rescue transfer for ${cleanPart}${params.soId ? ` (Sales Order ${params.soId})` : ""}`,
        );
      } else {
        const altPlant = (res.plant_stocks ?? []).find(
          (ps) =>
            asText(ps.plant, "") !== res.requested_plant &&
            parseDecimal(String(ps.available ?? "0")) > 0,
        );
        if (altPlant) {
          const altCode = asText(altPlant.plant, "");
          const availAmt = parseDecimal(String(altPlant.available ?? "0"));
          const needAmt = Math.max(
            0,
            parseDecimal(res.qty_requested) - parseDecimal(res.local_available),
          );
          setStoFromPlant(altCode);
          setStoQty(String(Math.min(availAmt, needAmt > 0 ? needAmt : availAmt)));
          setStoDueDate(params.reqDate || todayIsoDate());
          setStoReason(
            `Cross-plant stock transfer from ${altCode} to ${res.requested_plant} for ${cleanPart}`,
          );
        } else {
          setStoFromPlant("");
          setStoQty("");
        }
      }
    } catch (err) {
      onError(`Multi-Plant ATP check for ${cleanPart}`, err);
    } finally {
      setEvaluating(false);
    }
  };

  useEffect(() => {
    if (!open) return;
    const nextPart = initial?.partId || items[0]?.data?.id || items[0]?.id || "";
    const nextPlant = initial?.requestedPlant || defaultPlant;
    const nextQty = initial?.qtyRequested || "1";
    const nextDate = initial?.requestedDate || todayIsoDate();
    const nextSo = initial?.salesOrderId || "";
    setPartId(nextPart);
    setRequestedPlant(nextPlant);
    setQtyRequested(nextQty);
    setRequestedDate(nextDate);
    setSalesOrderId(nextSo);
    setResult(null);
    setStagedSto(null);

    if (isLiveServerConnected && nextPart) {
      void runAtpEvaluation({
        part: nextPart,
        plant: nextPlant,
        qty: nextQty,
        reqDate: nextDate,
        soId: nextSo,
        split: true,
        ctp: true,
      });
    }
  }, [open, initial?.partId, initial?.requestedPlant, initial?.qtyRequested, initial?.requestedDate, initial?.salesOrderId]);

  const alternativeStockPlants = useMemo(() => {
    if (!result) return [];
    return (result.plant_stocks ?? []).filter(
      (ps) =>
        asText(ps.plant, "") !== result.requested_plant &&
        parseDecimal(String(ps.available ?? "0")) > 0,
    );
  }, [result]);

  const handleStageRescueSto = async () => {
    if (!result || !stoFromPlant || parseDecimal(stoQty) <= 0) return;
    setStagingSto(true);
    try {
      const res = await bomcadApi.stageRescueStoProposal(tenant, {
        company,
        from_plant: stoFromPlant,
        to_plant: result.requested_plant,
        part_id: result.part_id,
        qty: stoQty,
        due_date: stoDueDate || undefined,
        sales_order_id: salesOrderId.trim() || undefined,
        reason: stoReason.trim() || undefined,
      });
      setStagedSto(res);
      onToast({
        tone: "info",
        title: `Rescue Transfer Proposal ${res.proposal_id} staged`,
        detail: res.message || `Transfer ${stoQty} of ${result.part_id} from ${stoFromPlant} to ${result.requested_plant} is ready in Pending Review.`,
      });
    } catch (err) {
      onError("Stage rescue transfer proposal", err);
    } finally {
      setStagingSto(false);
    }
  };

  return (
    <DrawerModal
      open={open}
      onClose={onClose}
      variant="modal"
      width="xl"
      testId="sales-atp-modal"
      title={
        showSapCodes
          ? "Multi-Plant Availability & Delivery Promise (CO09)"
          : "Multi-Plant Availability & Delivery Promise"
      }
      subtitle={
        initial?.description
          ? `${initial.partId} — ${initial.description}`
          : "Check local stock, sibling plant transfers, incoming PO/WO receipts, and finite-capacity build dates."
      }
      footer={
        <div style={{ display: "flex", justifyContent: "flex-end", gap: 8 }}>
          <button type="button" className="btn" onClick={onClose}>
            Close
          </button>
        </div>
      }
    >
      <div style={{ display: "flex", flexDirection: "column", gap: "var(--gap-md)" }}>
        {/* ATP Query Bar */}
        <form
          onSubmit={(e) => {
            e.preventDefault();
            void runAtpEvaluation({
              part: partId,
              plant: requestedPlant,
              qty: qtyRequested,
              reqDate: requestedDate,
              soId: salesOrderId,
              split: allowSplit,
              ctp: allowCtp,
            });
          }}
          className="card"
        >
          <div className="card-body" style={{ display: "flex", flexDirection: "column", gap: 10 }}>
            <div className="form-grid">
              <div className="field">
                <label htmlFor="atp-part-input">Part / SKU</label>
                {items.length > 0 ? (
                  <select
                    id="atp-part-input"
                    data-testid="atp-part-select"
                    className="select"
                    value={partId}
                    onChange={(e) => setPartId(e.target.value)}
                  >
                    {!items.some((i) => (i.data.id || i.id) === partId) && partId && (
                      <option value={partId}>{partId}</option>
                    )}
                    {items.map((it) => (
                      <option key={it.id} value={it.data.id || it.id}>
                        {it.data.sku || it.id} — {it.data.name}
                      </option>
                    ))}
                  </select>
                ) : (
                  <input
                    id="atp-part-input"
                    className="input mono"
                    value={partId}
                    onChange={(e) => setPartId(e.target.value)}
                    placeholder="Part ID"
                  />
                )}
              </div>

              <div className="field">
                <label htmlFor="atp-plant-select">Shipping Plant</label>
                {plants.length > 0 ? (
                  <select
                    id="atp-plant-select"
                    data-testid="atp-plant-select"
                    className="select"
                    value={requestedPlant}
                    onChange={(e) => setRequestedPlant(e.target.value)}
                  >
                    {!plants.some((p) => (p.data.plant_id || p.id) === requestedPlant) && requestedPlant && (
                      <option value={requestedPlant}>{requestedPlant}</option>
                    )}
                    {plants.map((p) => {
                      const pid = p.data.plant_id || p.id;
                      return (
                        <option key={pid} value={pid}>
                          {p.data.name ? `${p.data.name} (${pid})` : pid}
                        </option>
                      );
                    })}
                  </select>
                ) : (
                  <input
                    id="atp-plant-select"
                    className="input mono"
                    value={requestedPlant}
                    onChange={(e) => setRequestedPlant(e.target.value)}
                  />
                )}
              </div>

              <div className="field">
                <label htmlFor="atp-qty-input">Quantity Needed</label>
                <input
                  id="atp-qty-input"
                  data-testid="atp-qty-input"
                  type="number"
                  min={0.01}
                  step="any"
                  className="input mono num"
                  value={qtyRequested}
                  onChange={(e) => setQtyRequested(e.target.value)}
                />
              </div>

              <div className="field">
                <label htmlFor="atp-date-input">Requested Ship Date</label>
                <input
                  id="atp-date-input"
                  data-testid="atp-date-input"
                  type="date"
                  className="input mono"
                  value={requestedDate}
                  onChange={(e) => setRequestedDate(e.target.value)}
                />
              </div>
            </div>

            <div
              style={{
                display: "flex",
                alignItems: "center",
                justifyContent: "space-between",
                flexWrap: "wrap",
                gap: 10,
              }}
            >
              <div style={{ display: "flex", gap: 14, flexWrap: "wrap", fontSize: "var(--text-xs)" }}>
                <label style={{ display: "inline-flex", alignItems: "center", gap: 6 }}>
                  <input
                    type="checkbox"
                    checked={allowSplit}
                    onChange={(e) => setAllowSplit(e.target.checked)}
                  />
                  <span>Allow multi-plant split shipments</span>
                </label>
                <label style={{ display: "inline-flex", alignItems: "center", gap: 6 }}>
                  <input
                    type="checkbox"
                    checked={allowCtp}
                    onChange={(e) => setAllowCtp(e.target.checked)}
                  />
                  <span>Include finite-capacity shop build (CTP)</span>
                </label>
              </div>
              <button
                type="submit"
                className="btn btn-primary"
                data-testid="atp-evaluate-btn"
                disabled={evaluating || !partId.trim()}
              >
                <RefreshCw size={13} />
                <span>{evaluating ? "Checking Multi-Plant ATP…" : "Check Multi-Plant ATP"}</span>
              </button>
            </div>
          </div>
        </form>

        {!isLiveServerConnected && (
          <div className="blocker-banner blocker-banner--warning">
            <span className="blocker-banner-detail">
              Connect to your live workspace to check real-time inventory across plants and stage rescue transfers.
            </span>
          </div>
        )}

        {evaluating && !result && (
          <div className="card">
            <div className="card-body" style={{ fontSize: "var(--text-sm)", color: "var(--text-muted)" }}>
              Evaluating stock across plants, scheduled PO/WO receipts, transfer lanes, and finite work-center capacity…
            </div>
          </div>
        )}

        {result && (
          <div data-testid="atp-results-panel" style={{ display: "flex", flexDirection: "column", gap: "var(--gap-md)" }}>
            {/* Delivery Promise Verdict Banner */}
            <div
              className={`blocker-banner ${
                result.can_promise_on_time
                  ? "blocker-banner--ok"
                  : parseDecimal(result.shortage_qty) > 0
                    ? "blocker-banner--error"
                    : "blocker-banner--warning"
              }`}
              data-testid="atp-verdict-banner"
            >
              <div style={{ display: "flex", alignItems: "flex-start", gap: 8, flex: 1 }}>
                {result.can_promise_on_time ? (
                  <CheckCircle2 size={16} style={{ color: "var(--status-green)", marginTop: 2, flexShrink: 0 }} />
                ) : (
                  <AlertTriangle
                    size={16}
                    style={{
                      color:
                        parseDecimal(result.shortage_qty) > 0
                          ? "var(--status-red)"
                          : "var(--status-orange)",
                      marginTop: 2,
                      flexShrink: 0,
                    }}
                  />
                )}
                <div>
                  <div className="blocker-banner-title">
                    {result.can_promise_on_time
                      ? `Can Promise On Time — ${result.promised_qty} ready by ${result.promised_date}`
                      : parseDecimal(result.shortage_qty) > 0
                        ? `Shortfall of ${result.shortage_qty} — Partial Promise (${result.promised_qty} of ${result.qty_requested})`
                        : `Available After Requested Date — Promised ${result.promised_date} (Requested ${result.requested_date})`}
                  </div>
                  {result.explanation && (
                    <div className="blocker-banner-detail">{result.explanation}</div>
                  )}
                </div>
              </div>
              <span className="badge badge-teal">{formatEnumLabel(result.fulfillment_path)}</span>
            </div>

            {/* 4 Key ATP Metrics */}
            <div className="kpi-grid">
              <div className="kpi-card" style={{ cursor: "default" }}>
                <span className="kpi-label">Promised Date</span>
                <span className="kpi-value mono" data-testid="atp-promised-date">
                  {result.promised_date}
                </span>
                <span className="kpi-sub mono">Requested {result.requested_date}</span>
              </div>
              <div className="kpi-card" style={{ cursor: "default" }}>
                <span className="kpi-label">Local Available ({result.requested_plant})</span>
                <span className="kpi-value mono num">{result.local_available}</span>
                <span className="kpi-sub">Immediate ship without transfer</span>
              </div>
              <div className="kpi-card" style={{ cursor: "default" }}>
                <span className="kpi-label">Promised / Shortfall</span>
                <span className="kpi-value mono num">
                  {result.promised_qty}
                  {parseDecimal(result.shortage_qty) > 0 && (
                    <span style={{ color: "var(--status-red)", fontSize: "var(--text-sm)", marginLeft: 6 }}>
                      (-{result.shortage_qty})
                    </span>
                  )}
                </span>
                <span className="kpi-sub mono">Requested {result.qty_requested}</span>
              </div>
              <div className="kpi-card" style={{ cursor: "default" }}>
                <span className="kpi-label">Finite-Capacity CTP Date</span>
                <span className="kpi-value mono" data-testid="atp-ctp-date">
                  {result.ctp_date || "Not needed"}
                </span>
                <span className="kpi-sub">Shop capacity completion date</span>
              </div>
            </div>

            {/* Rescue STO Staging Card */}
            {(result.rescue_sto_recommended ||
              result.recommended_rescue_sto ||
              alternativeStockPlants.length > 0) && (
              <div className="card" data-testid="atp-rescue-sto-card">
                <div className="card-header">
                  <h3 className="card-title" style={{ fontSize: "var(--text-sm)" }}>
                    <Truck size={14} />
                    <span>Stage Rescue Stock Transfer Proposal (STO)</span>
                  </h3>
                  {result.recommended_rescue_sto && (
                    <span className="badge badge-blue mono">
                      Recommended: {result.recommended_rescue_sto.from_plant} → {result.recommended_rescue_sto.to_plant} ({result.recommended_rescue_sto.transit_working_days}d transit)
                    </span>
                  )}
                </div>
                <div className="card-body" style={{ display: "flex", flexDirection: "column", gap: 10 }}>
                  {stagedSto ? (
                    <div
                      className="blocker-banner blocker-banner--ok"
                      data-testid="atp-rescue-sto-staged-banner"
                    >
                      <div>
                        <div className="blocker-banner-title">
                          Rescue Transfer Proposal {stagedSto.proposal_id} staged for Operations review
                        </div>
                        <div className="blocker-banner-detail">{stagedSto.message}</div>
                      </div>
                      <div className="blocker-banner-actions">
                        <button
                          type="button"
                          className="btn btn-primary"
                          data-testid="atp-open-approvals-btn"
                          onClick={() => {
                            onClose();
                            onOpenApprovals(stagedSto.proposal_id);
                          }}
                        >
                          <span>Open in Pending Review</span>
                          <ArrowRight size={13} />
                        </button>
                      </div>
                    </div>
                  ) : (
                    <>
                      <div className="form-grid">
                        <div className="field">
                          <label htmlFor="sto-from-plant">Source Plant</label>
                          <select
                            id="sto-from-plant"
                            className="select"
                            value={stoFromPlant}
                            onChange={(e) => setStoFromPlant(e.target.value)}
                          >
                            <option value="">Choose source plant…</option>
                            {alternativeStockPlants.map((ps) => {
                              const p = asText(ps.plant, "");
                              return (
                                <option key={p} value={p}>
                                  {p} ({asText(ps.available, "0")} available)
                                </option>
                              );
                            })}
                            {result.recommended_rescue_sto &&
                              !alternativeStockPlants.some(
                                (ps) => asText(ps.plant, "") === result.recommended_rescue_sto?.from_plant,
                              ) && (
                                <option value={result.recommended_rescue_sto.from_plant}>
                                  {result.recommended_rescue_sto.from_plant} (Recommended)
                                </option>
                              )}
                          </select>
                        </div>
                        <div className="field">
                          <label htmlFor="sto-qty-input">Transfer Qty</label>
                          <input
                            id="sto-qty-input"
                            type="number"
                            min={0.01}
                            step="any"
                            className="input mono num"
                            value={stoQty}
                            onChange={(e) => setStoQty(e.target.value)}
                          />
                        </div>
                        <div className="field">
                          <label htmlFor="sto-due-input">Target Arrival Date</label>
                          <input
                            id="sto-due-input"
                            type="date"
                            className="input mono"
                            value={stoDueDate}
                            onChange={(e) => setStoDueDate(e.target.value)}
                          />
                        </div>
                        <div className="field">
                          <label htmlFor="sto-reason-input">Transfer Reason</label>
                          <input
                            id="sto-reason-input"
                            className="input"
                            value={stoReason}
                            onChange={(e) => setStoReason(e.target.value)}
                            placeholder="Reason for inter-plant rescue transfer"
                          />
                        </div>
                      </div>
                      <div style={{ display: "flex", justifyContent: "flex-end" }}>
                        <button
                          type="button"
                          className="btn btn-primary"
                          data-testid="atp-stage-rescue-sto-btn"
                          disabled={!canStageSto || stagingSto || !stoFromPlant || parseDecimal(stoQty) <= 0}
                          title={!canStageSto ? "Read-only role cannot stage rescue transfers" : undefined}
                          onClick={() => void handleStageRescueSto()}
                        >
                          <Send size={13} />
                          <span>{stagingSto ? "Staging Proposal…" : "Stage Rescue STO Proposal"}</span>
                        </button>
                      </div>
                    </>
                  )}
                </div>
              </div>
            )}

            {/* Two-Column Breakdown: Plant Stocks & Fulfillment Legs */}
            <div className="grid-2">
              <div className="card">
                <div className="card-header">
                  <h3 className="card-title" style={{ fontSize: "var(--text-sm)" }}>
                    <Factory size={13} />
                    <span>Stock Across Plants</span>
                  </h3>
                  <span className="badge badge-neutral mono">
                    {(result.plant_stocks ?? []).length} plant{(result.plant_stocks ?? []).length === 1 ? "" : "s"}
                  </span>
                </div>
                <div className="table-wrap">
                  <table className="data-table">
                    <thead>
                      <tr>
                        <th>Plant</th>
                        <th className="align-right">Available Now</th>
                        <th className="align-right">Incoming PO/WO</th>
                      </tr>
                    </thead>
                    <tbody>
                      {(result.plant_stocks ?? []).map((ps, idx) => {
                        const plantCode = asText(ps.plant, `P-${idx + 1}`);
                        const isReq = plantCode === result.requested_plant;
                        return (
                          <tr key={plantCode} style={{ cursor: "default" }}>
                            <td className="mono" style={{ fontWeight: isReq ? 700 : 500 }}>
                              {plantCode}{" "}
                              {isReq && <span className="badge badge-teal">Requested</span>}
                            </td>
                            <td className="align-right mono num" style={{ fontWeight: 650 }}>
                              {asText(ps.available, "0")}
                            </td>
                            <td className="align-right mono num">
                              {asText(ps.scheduled_receipt_qty, "0")}
                            </td>
                          </tr>
                        );
                      })}
                    </tbody>
                  </table>
                </div>
              </div>

              <div className="card">
                <div className="card-header">
                  <h3 className="card-title" style={{ fontSize: "var(--text-sm)" }}>
                    <Layers size={13} />
                    <span>Fulfillment Supply Legs</span>
                  </h3>
                  <span className="badge badge-teal mono">{(result.legs ?? []).length} legs</span>
                </div>
                {(result.legs ?? []).length === 0 ? (
                  <div className="card-body" style={{ fontSize: "var(--text-xs)", color: "var(--text-muted)" }}>
                    No supply legs available for this quantity.
                  </div>
                ) : (
                  <div className="table-wrap">
                    <table className="data-table">
                      <thead>
                        <tr>
                          <th>Source Plant</th>
                          <th>Fulfillment Leg</th>
                          <th className="align-right">Qty</th>
                          <th>Available Date</th>
                        </tr>
                      </thead>
                      <tbody>
                        {(result.legs ?? []).map((leg, idx) => {
                          const meta = describeLegKind(leg);
                          return (
                            <tr key={idx} style={{ cursor: "default" }}>
                              <td className="mono" style={{ fontWeight: 650 }}>
                                {asText(leg.source_plant)}
                              </td>
                              <td>
                                <span className={`badge ${meta.badge}`}>{meta.label}</span>
                                {meta.detail && (
                                  <div style={{ fontSize: "var(--text-xs)", color: "var(--text-muted)", marginTop: 2 }}>
                                    {meta.detail}
                                  </div>
                                )}
                              </td>
                              <td className="align-right mono num" style={{ fontWeight: 650 }}>
                                {asText(leg.qty, "0")}
                              </td>
                              <td className="mono date-cell">{asText(leg.available_date)}</td>
                            </tr>
                          );
                        })}
                      </tbody>
                    </table>
                  </div>
                )}
              </div>
            </div>

            {/* Scheduled PO / WO Receipts */}
            {(result.scheduled_receipts ?? []).length > 0 && (
              <div className="card">
                <div className="card-header">
                  <h3 className="card-title" style={{ fontSize: "var(--text-sm)" }}>
                    <Calendar size={13} />
                    <span>Scheduled PO &amp; Work Order Receipts</span>
                  </h3>
                  <span className="badge badge-neutral mono">
                    {(result.scheduled_receipts ?? []).length} incoming
                  </span>
                </div>
                <div className="table-wrap">
                  <table className="data-table" data-testid="atp-scheduled-receipts-table">
                    <thead>
                      <tr>
                        <th>Receipt / Order</th>
                        <th>Source</th>
                        <th>Plant</th>
                        <th className="align-right">Open Qty</th>
                        <th>Expected Date</th>
                      </tr>
                    </thead>
                    <tbody>
                      {(result.scheduled_receipts ?? []).map((rcpt, idx) => (
                        <tr key={idx} style={{ cursor: "default" }}>
                          <td className="mono" style={{ fontWeight: 650 }}>
                            {asText(rcpt.receipt_id ?? rcpt.id ?? rcpt.order_id)}
                          </td>
                          <td>
                            <span className="badge badge-neutral">
                              {formatReceiptSource(
                                rcpt.source ?? rcpt.source_kind ?? rcpt.kind ?? "Scheduled Receipt",
                              )}
                            </span>
                          </td>
                          <td className="mono">{asText(rcpt.plant)}</td>
                          <td className="align-right mono num" style={{ fontWeight: 650 }}>
                            {asText(rcpt.qty)}
                          </td>
                          <td className="mono date-cell">
                            {asText(rcpt.due_date ?? rcpt.available_date ?? rcpt.date)}
                          </td>
                        </tr>
                      ))}
                    </tbody>
                  </table>
                </div>
              </div>
            )}
          </div>
        )}
      </div>
    </DrawerModal>
  );
}
