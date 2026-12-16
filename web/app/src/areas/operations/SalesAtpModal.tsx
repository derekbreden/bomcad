import { useQueryClient } from "@tanstack/react-query";
import { inBrowserSample } from "../../lib/browserSample";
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
import { bomcadApi, formatApiError } from "../../api/client";
import { checkSampleStock } from "./SalesSampleOrders";
import { useSalesCheck } from "./useSalesCheck";
import { DrawerModal } from "../../components/DrawerModal";
import { formatEnumLabel } from "../../lib/enumLabels";
import { formatShortDate, parseDecimal, todayIsoDate } from "../../lib/format";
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
  onChecked?: (plant: string, date: string) => void;
  salesOrderId?: string;
  salesOrderLine?: number;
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

function spare(stock?: Record<string, unknown>) {
  return parseDecimal(asText(stock?.transferable ?? stock?.available, "0"));
}

function heldFor(stock: Record<string, unknown>) {
  const earlierOrders = asText(stock.earlier_demand, "");
  const holds = [
    [stock.reserved, "reserved"],
    [stock.production_demand, "for production"],
    [stock.outbound, "for transfers"],
    [earlierOrders, "for earlier sales orders"],
    [stock.safety_stock, parseDecimal(asText(stock.reserve_used, "0")) > 0
      ? `safety stock (${stock.reserve_used} for this order)` : "safety stock"],
  ].filter(([qty]) => parseDecimal(asText(qty, "0")) > 0)
    .map(([qty, use]) => `${qty} ${use}`).join(" · ");
  return holds || (earlierOrders && Number(earlierOrders) === 0 ? "0 for earlier sales orders" : "—");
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

function describeLegKind(leg: Record<string, unknown>) {
  const kind = (leg.kind ?? {}) as Record<string, unknown>;
  switch (kind.kind) {
    case "local_unrestricted":
      return { label: "On hand", detail: "", badge: "badge-green" };
    case "local_scheduled_receipt":
      return { label: "Scheduled receipt", detail: asText(kind.receipt_id, ""), badge: "badge-blue" };
    case "cross_plant_transfer":
    case "cross_plant_scheduled_receipt": {
      const transit = Number(kind.transit_working_days);
      const customs = Number(kind.customs_days);
      return {
        label: kind.receipt_id ? `Transfer after ${kind.receipt_id}` : "Stock transfer",
        detail: `${transit} working day${transit === 1 ? "" : "s"} in transit${customs ? `, ${customs} day${customs === 1 ? "" : "s"} in customs` : ""}`,
        badge: "badge-blue",
      };
    }
    case "finite_ctp_make":
      return {
        label: "Potential build",
        detail: `${kind.bottleneck_work_center ? `${kind.bottleneck_work_center} · ` : ""}${kind.finite_start_date} – ${kind.mfg_completion_date}`,
        badge: "badge-amber",
      };
    default:
      return { label: "Other supply", detail: "", badge: "badge-neutral" };
  }
}

export function SalesAtpModal(props: SalesAtpModalProps) {
  if (!props.open) return null;
  const key = JSON.stringify([props.tenant, props.company, props.initial]);
  return <SalesAvailability key={key} {...props} />;
}

function SalesAvailability({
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
  const client = useQueryClient();
  const sample = inBrowserSample
    ? client.getQueryData<Record<string, SalesAtpResponse>>(["sales-sample-stock", tenant])
    : undefined;
  const demo = sample?.["30"];
  const example = demo && (!initial || initial.salesOrderId === demo.sales_order_id) ? demo : undefined;
  const [showSapCodes] = useShowSapCodes();
  const canStageSto =
    caps.can_write_sales || caps.can_write_draft || caps.can_edit_planning_params || caps.is_admin;
  const defaultPlant = plants[0]?.data?.plant_id ?? plants[0]?.id ?? "MAIN";
  const [partId, setPartId] = useState(initial?.partId || example?.part_id || items[0]?.data?.id || items[0]?.id || "");
  const [requestedPlant, setRequestedPlant] = useState(initial?.requestedPlant || example?.requested_plant || defaultPlant);
  const [qtyRequested, setQtyRequested] = useState(initial?.qtyRequested || example?.qty_requested || "1");
  const [requestedDate, setRequestedDate] = useState(initial?.requestedDate || example?.requested_date || todayIsoDate());
  const salesOrderId = initial?.partId === partId ? initial?.salesOrderId : undefined;
  const salesOrderLine = salesOrderId ? initial?.salesOrderLine : undefined;
  const [allowSplit, setAllowSplit] = useState(true);
  const [allowCtp, setAllowCtp] = useState(false);
  const request = useMemo(() => {
    const qty = Number(qtyRequested);
    if ((!isLiveServerConnected && !sample) || !partId.trim() || !Number.isFinite(qty) || qty <= 0 || !requestedDate) return null;
    return {
      company,
      part_id: partId.trim(),
      requested_plant: requestedPlant.trim() || undefined,
      qty_requested: qty,
      requested_date: requestedDate,
      allow_split: allowSplit,
      allow_ctp: allowCtp,
      sales_order_id: salesOrderId?.trim() || undefined,
      sales_order_line: salesOrderLine,
    };
  }, [company, isLiveServerConnected, sample, partId, requestedPlant, qtyRequested, requestedDate, allowSplit, allowCtp, salesOrderId, salesOrderLine]);
  const check = useSalesCheck(tenant, request, sample
    ? async (_tenant, body) => example ? sample[body.allow_ctp ? "capacity" : String(body.qty_requested)]
      : checkSampleStock(client, tenant, body)
    : bomcadApi.evaluateSalesAtp, allowCtp ? "capacity" : "stock");
  const { result, checking: evaluating } = check;
  const shortage = parseDecimal(result?.shortage_qty);
  const localStock = result?.plant_stocks?.find((stock) => stock.plant === result.requested_plant);
  const onHand = asText(localStock?.on_hand, result?.local_available);
  const earlierDemand = parseDecimal(asText(localStock?.earlier_demand, "0"));
  const reserveUsed = parseDecimal(asText(localStock?.reserve_used, "0"));
  const coveredBy = result?.legs?.map((leg) => asText(leg.available_date, "")).sort().at(-1);
  const onSchedule = result?.can_promise_on_time && !result.ctp_date;

  const [stoFromPlant, setStoFromPlant] = useState("");
  const [stoQty, setStoQty] = useState("");
  const [stoDueDate, setStoDueDate] = useState("");
  const [stoReason, setStoReason] = useState("");
  const [stagingSto, setStagingSto] = useState(false);
  const [staged, setStaged] = useState<{ proposal: StageRescueStoResponse; result: SalesAtpResponse } | null>(null);
  const stagedSto = staged?.result === result ? staged?.proposal : null;

  const alternativeStockPlants = useMemo(() =>
    result?.plant_stocks?.filter((ps) => ps.plant !== result.requested_plant && spare(ps) > 0) ?? [],
  [result]);
  const source = alternativeStockPlants.find((ps) => ps.plant === stoFromPlant);
  const earliest = asText(source?.earliest_arrival, "");
  const replenish = parseDecimal(asText(localStock?.replenishment_qty, "0"));
  const needed = Math.max(0, parseDecimal(result?.qty_requested) - parseDecimal(result?.local_available)) + replenish;
  const transferError = source && parseDecimal(stoQty) > spare(source)
    ? `${stoFromPlant} has ${spare(source)} to spare.`
    : stoDueDate && stoDueDate < earliest ? `Earliest arrival is ${formatShortDate(earliest)}.` : "";
  const readyToRequest = source && !transferError && parseDecimal(stoQty) > 0 && stoDueDate;

  useEffect(() => {
    if (!result) return;
    const transfer = result.recommended_rescue_sto;
    const first = alternativeStockPlants.find((ps) => ps.plant === transfer?.from_plant) ?? alternativeStockPlants[0];
    setStoFromPlant(asText(first?.plant, ""));
    setStoQty(String(Math.min(spare(first), transfer ? parseDecimal(transfer.qty) : needed)));
    setStoDueDate(asText(first?.earliest_arrival, transfer?.estimated_arrival_date || result.requested_date));
    setStoReason(`Transfer ${result.part_id} to ${result.requested_plant}${salesOrderId ? ` for ${salesOrderId}` : ""}`);
  }, [result, alternativeStockPlants, salesOrderId, needed]);

  const handleStageRescueSto = async () => {
    if (!result || !readyToRequest) return;
    setStagingSto(true);
    try {
      const res = await bomcadApi.stageRescueStoProposal(tenant, {
        company,
        from_plant: stoFromPlant,
        to_plant: result.requested_plant,
        part_id: result.part_id,
        qty: stoQty,
        due_date: stoDueDate || undefined,
        sales_order_id: salesOrderId?.trim() || undefined,
        reason: stoReason.trim() || undefined,
      });
      setStaged({ proposal: res, result });
      onToast({
        tone: "info",
        title: `Transfer ${res.proposal_id} sent for approval`,
        detail: res.message || `Transfer ${stoQty} of ${result.part_id} from ${stoFromPlant} to ${result.requested_plant} is ready in Approvals.`,
      });
    } catch (err) {
      onError("Request a stock transfer", err);
    } finally {
      setStagingSto(false);
    }
  };

  const checked = initial?.onChecked && result && initial.partId === result.part_id
    && Number(initial.qtyRequested) === Number(result.qty_requested) ? result : null;
  function finish() {
    if (checked) initial?.onChecked?.(checked.requested_plant, checked.requested_date);
    onClose();
  }

  return (
    <DrawerModal
      open={open}
      onClose={finish}
      variant="modal"
      width="xl"
      testId="sales-atp-modal"
      title={
        showSapCodes
          ? "Multi-Plant Availability & Delivery Promise (CO09)"
          : "Multi-Plant Availability & Delivery Promise"
      }
      subtitle={
        initial?.description && initial.partId === partId
          ? `${initial.partId} — ${initial.description}`
          : "Check stock, incoming orders and transfers before you give the customer a date."
      }
      footer={
        <div style={{ display: "flex", justifyContent: "flex-end", gap: 8 }}>
          <button type="button" className={checked ? "btn btn-primary" : "btn"} onClick={finish}>
            {checked ? `Use ${formatShortDate(checked.requested_date, true)} · ${checked.requested_plant}` : "Close"}
          </button>
        </div>
      }
    >
      <div style={{ display: "flex", flexDirection: "column", gap: "var(--gap-md)" }}>

        <form
          onSubmit={(e) => {
            e.preventDefault();
            if (allowCtp) setAllowCtp(false);
            else check.run();
          }}
          className="card"
        >
          <div className="card-body" style={{ display: "flex", flexDirection: "column", gap: 10 }}>
            {example ? (
              <div className="form-grid">
                <div className="field"><strong>{partId} · {requestedPlant}</strong>
                  <span>Requested {formatShortDate(requestedDate, true)}</span>
                </div>
                <div className="field">
                  <label htmlFor="atp-qty-input">Quantity to check</label>
                  <select id="atp-qty-input" data-testid="atp-qty-input" className="select" value={qtyRequested}
                    onChange={(e) => { setQtyRequested(e.target.value); setAllowCtp(false); }}>
                    <option value="30">30 · Full order</option>
                    <option value="26">26 · First shipment</option>
                    <option value="14">14 · Available now</option>
                  </select>
                </div>
              </div>
            ) : (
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
                          {p.data.name ? `${pid} · ${p.data.name}` : pid}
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
            )}

            <div
              style={{
                display: "flex",
                alignItems: "center",
                justifyContent: "space-between",
                flexWrap: "wrap",
                gap: 10,
              }}
            >
              {sample && !example && <small>Sample check · stock on hand after existing orders</small>}
              {!sample && <label style={{ display: "inline-flex", alignItems: "center", gap: 6, fontSize: "var(--text-sm)" }}>
                <input type="checkbox" checked={allowSplit} onChange={(e) => setAllowSplit(e.target.checked)} />
                <span>Combine stock from multiple plants</span>
              </label>}
              <button
                type="submit"
                className="btn btn-primary"
                data-testid="atp-evaluate-btn"
                disabled={evaluating || !request}
              >
                <RefreshCw size={13} />
                <span>{evaluating ? "Checking…" : allowCtp && result ? "Show confirmed supply only" : "Check availability"}</span>
              </button>
            </div>
          </div>
        </form>

        {!isLiveServerConnected && !sample && (
          <div className="blocker-banner blocker-banner--warning">
            <span className="blocker-banner-detail">
              Connect to the server to check stock or request a transfer.
            </span>
          </div>
        )}

        {check.error && <div role="alert">{formatApiError(check.error).message}</div>}
        {evaluating && !result && (
          <div className="card">
            <div className="card-body" style={{ fontSize: "var(--text-sm)", color: "var(--text-muted)" }}>
              {allowCtp ? "Checking available production time…" : "Checking stock and incoming orders…"}
            </div>
          </div>
        )}

        {result && (
          <div data-testid="atp-results-panel" style={{ display: "flex", flexDirection: "column", gap: "var(--gap-md)" }}>
            <div
              className={`blocker-banner ${onSchedule ? "blocker-banner--ok" : shortage ? "blocker-banner--error" : "blocker-banner--warning"}`}
              data-testid="atp-verdict-banner"
              role="status"
              style={{ flexWrap: "wrap", alignItems: "center" }}
            >
              {onSchedule ? <CheckCircle2 size={16} /> : <AlertTriangle size={16} />}
              <div style={{ flex: "1 1 16rem" }}>
                <div className="blocker-banner-title" data-testid="atp-promised-date">
                  {shortage > 0
                    ? `Short ${result.shortage_qty} · ${result.promised_qty} of ${result.qty_requested} covered${coveredBy ? ` by ${formatShortDate(coveredBy)}` : ""}`
                    : `${result.promised_qty} ${result.ctp_date ? "by" : "available by"} ${formatShortDate(result.promised_date)}${result.ctp_date ? " if the extra build is scheduled" : ""}`}
                </div>
                <div className="blocker-banner-detail">
                  Requested {formatShortDate(result.requested_date, true)} · {onHand} on hand at {result.requested_plant}
                  {earlierDemand > 0 && ` · ${earlierDemand} needed for earlier ${salesOrderLine ? "deliveries" : "orders"}`}
                  {parseDecimal(onHand) !== parseDecimal(result.local_available) && ` · ${result.local_available} available now`}
                  {reserveUsed > 0 && ` · This order would use ${reserveUsed} of ${asText(localStock?.safety_stock)} units of safety stock`}
                  {result.ctp_date
                    ? ` · Possible build ${formatShortDate(result.ctp_date)} · no work order yet`
                    : allowCtp && !onSchedule && " · No earlier build date available"}
                </div>
              </div>
              {(!sample || example) && !allowCtp && !onSchedule && (
                <button type="button" className="btn" onClick={() => setAllowCtp(true)}>
                  {shortage > 0 ? `Check capacity for ${result.shortage_qty} more` : "Check for an earlier build"}
                </button>
              )}
            </div>

            {!sample && needed > 0 && alternativeStockPlants.length > 0 && (
              <div className="card" data-testid="atp-rescue-sto-card">
                <div className="card-header">
                  <h3 className="card-title" style={{ fontSize: "var(--text-sm)" }}>
                    <Truck size={14} />
                    <span>Request a stock transfer</span>
                  </h3>
                  {result.recommended_rescue_sto && (
                    <span className="badge badge-blue mono">
                      {result.recommended_rescue_sto.from_plant} → {result.recommended_rescue_sto.to_plant}
                      {" · "}{formatShortDate(result.recommended_rescue_sto.estimated_arrival_date)}
                    </span>
                  )}
                </div>
                <div className="card-body" style={{ display: "flex", flexDirection: "column", gap: 10 }}>
                  {replenish > 0 && !stagedSto && (
                    <div>{result.requested_plant} needs the first {replenish} for existing orders and safety stock.</div>
                  )}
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
                          <span>Open in Approvals</span>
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
                            onChange={(e) => {
                              const selected = alternativeStockPlants.find((ps) => ps.plant === e.target.value);
                              setStoFromPlant(e.target.value);
                              setStoQty(String(Math.min(spare(selected), needed)));
                              setStoDueDate(asText(selected?.earliest_arrival, result.requested_date));
                            }}
                          >
                            <option value="">Choose source plant…</option>
                            {alternativeStockPlants.map((ps) => {
                              const p = asText(ps.plant, "");
                              return (
                                <option key={p} value={p}>
                                  {p} ({spare(ps)} to spare)
                                </option>
                              );
                            })}
                          </select>
                        </div>
                        <div className="field">
                          <label htmlFor="sto-qty-input">Transfer Qty</label>
                          <input
                            id="sto-qty-input"
                            type="number"
                            min={0}
                            max={spare(source)}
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
                            min={earliest}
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
                      {transferError && <div role="alert">{transferError}</div>}
                      <div style={{ display: "flex", justifyContent: "flex-end" }}>
                        <button
                          type="button"
                          className="btn btn-primary"
                          data-testid="atp-stage-rescue-sto-btn"
                          disabled={!canStageSto || stagingSto || !readyToRequest}
                          title={!canStageSto ? "Read-only role cannot stage rescue transfers" : undefined}
                          onClick={() => void handleStageRescueSto()}
                        >
                          <Send size={13} />
                          <span>{stagingSto ? "Requesting…" : "Request transfer"}</span>
                        </button>
                      </div>
                    </>
                  )}
                </div>
              </div>
            )}

            <div style={{ display: "grid", gap: "var(--gap-md)" }}>
              <div className="card">
                <div className="card-header">
                  <h3 className="card-title" style={{ fontSize: "var(--text-sm)" }}>
                    <Factory size={13} />
                    <span>Stock by plant</span>
                  </h3>
                  <span className="badge badge-neutral mono">
                    {(result.plant_stocks ?? []).length} plant{(result.plant_stocks ?? []).length === 1 ? "" : "s"}
                  </span>
                </div>
                <div className="table-wrap">
                  <table className="data-table stack-on-phone">
                    <thead>
                      <tr>
                        <th>Plant</th>
                        <th className="align-right">On hand</th>
                        <th>Held for</th>
                        <th className="align-right">Available now</th>
                        <th className="align-right">Incoming</th>
                      </tr>
                    </thead>
                    <tbody>
                      {(result.plant_stocks ?? []).map((ps, idx) => {
                        const plantCode = asText(ps.plant, `P-${idx + 1}`);
                        const isReq = plantCode === result.requested_plant;
                        const incoming = asText(ps.incoming_qty, "");
                        const freeOnArrival = asText(ps.scheduled_receipt_qty, "");
                        return (
                          <tr key={plantCode} style={{ cursor: "default" }}>
                            <td data-label="Plant" className="mono" style={{ fontWeight: isReq ? 700 : 500 }}>
                              {plantCode}{" "}
                              {isReq && <span className="badge badge-teal">Requested</span>}
                            </td>
                            <td data-label="On hand" className="align-right mono num">{asText(ps.on_hand)}</td>
                            <td data-label="Held for">{heldFor(ps)}</td>
                            <td data-label="Available now" className="align-right mono num" style={{ fontWeight: 650 }}>
                              {asText(ps.available, "0")}
                            </td>
                            <td data-label="Incoming" className="align-right mono num">
                              {incoming || "—"}
                              {incoming && freeOnArrival && parseDecimal(incoming) > parseDecimal(freeOnArrival) && (
                                <div style={{ color: "var(--text-muted)", fontSize: "var(--text-xs)" }}>{freeOnArrival} free</div>
                              )}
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
                    <span>Where the parts come from</span>
                  </h3>
                </div>
                {(result.legs ?? []).length === 0 ? (
                  <div className="card-body" style={{ fontSize: "var(--text-xs)", color: "var(--text-muted)" }}>
                    No supply found for this quantity.
                  </div>
                ) : (
                  <div className="table-wrap">
                    <table className="data-table stack-on-phone">
                      <thead>
                        <tr>
                          <th>Source Plant</th>
                          <th>Source</th>
                          <th className="align-right">Qty</th>
                          <th>Available Date</th>
                        </tr>
                      </thead>
                      <tbody>
                        {(result.legs ?? []).map((leg, idx) => {
                          const meta = describeLegKind(leg);
                          return (
                            <tr key={idx} style={{ cursor: "default" }}>
                              <td data-label="Plant" className="mono" style={{ fontWeight: 650 }}>
                                {asText(leg.source_plant)}
                              </td>
                              <td data-label="Source">
                                <span className={`badge ${meta.badge}`}>{meta.label}</span>
                                {meta.detail && (
                                  <div style={{ fontSize: "var(--text-xs)", color: "var(--text-muted)", marginTop: 2 }}>
                                    {meta.detail}
                                  </div>
                                )}
                              </td>
                              <td data-label="Quantity" className="align-right mono num" style={{ fontWeight: 650 }}>
                                {asText(leg.qty, "0")}
                              </td>
                              <td data-label="Available" className="mono date-cell">{formatShortDate(asText(leg.available_date), true)}</td>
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
                    <span>Incoming orders</span>
                  </h3>
                  <span className="badge badge-neutral mono">
                    {(result.scheduled_receipts ?? []).length} incoming
                  </span>
                </div>
                <div className="table-wrap">
                  <table className="data-table stack-on-phone" data-testid="atp-scheduled-receipts-table">
                    <thead>
                      <tr>
                        <th>Receipt / Order</th>
                        <th>Source</th>
                        <th>Plant</th>
                        <th className="align-right">Incoming</th>
                        <th className="align-right">Available on arrival</th>
                        <th>Expected</th>
                      </tr>
                    </thead>
                    <tbody>
                      {(result.scheduled_receipts ?? []).map((rcpt, idx) => (
                        <tr key={idx} style={{ cursor: "default" }}>
                          <td data-label="Order" className="mono" style={{ fontWeight: 650 }}>
                            {asText(rcpt.receipt_id ?? rcpt.id ?? rcpt.order_id)}
                          </td>
                          <td data-label="Source">
                            <span className="badge badge-neutral">
                              {formatReceiptSource(
                                rcpt.source ?? rcpt.source_kind ?? rcpt.kind ?? "Scheduled Receipt",
                              )}
                            </span>
                          </td>
                          <td data-label="Plant" className="mono">{asText(rcpt.plant)}</td>
                          <td data-label="Incoming" className="align-right mono num">{asText(rcpt.open_qty)}</td>
                          <td data-label="Available on arrival" className="align-right mono num" style={{ fontWeight: 650 }}>
                            {asText(rcpt.qty)}
                          </td>
                          <td data-label="Expected" className="mono date-cell">
                            {formatShortDate(asText(rcpt.due_date), true)}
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
