import React, { useEffect, useState } from "react";
import { AlertTriangle, ArrowUpRight, Plus, ShoppingCart, Sparkles, Trash2 } from "lucide-react";
import { bomcadApi } from "../../api/client";
import { DrawerModal } from "../../components/DrawerModal";
import { formatMoney, parseDecimal, todayIsoDate } from "../../lib/format";
import { formatEnumLabel } from "../../lib/enumLabels";
import { emitNavHints } from "../../lib/navHints";
import { useCapabilities } from "../../state/AppStateContext";
import type { DestinationId } from "../../types/domain";

interface ExpediteQuoteDraft {
  part_id: string;
  vendor_id: string;
  expedited_lead_days: string;
  expedited_unit_price: string;
}

interface ShortageRecommendationItem {
  id: string;
  partId: string;
  strategy: string;
  summary: string;
  vendorOrSource: string;
  recoveryDays: string;
  costDelta: string;
  proposalId?: string;
}

interface UnsourcedShortageItem {
  partId: string;
  shortageQty: string;
  requiredDate: string;
  reason: string;
}

interface ShortageAnalyzerUiResult {
  shortagesAnalyzed: number;
  stagedCount: number;
  excludedQStock: number;
  apsEnabled: boolean;
  recommendations: ShortageRecommendationItem[];
  unsourcedShortages: UnsourcedShortageItem[];
}

function addDaysIso(isoDate: string, days: number): string {
  const base = isoDate && /^\d{4}-\d{2}-\d{2}$/.test(isoDate) ? new Date(`${isoDate}T00:00:00Z`) : new Date();
  base.setUTCDate(base.getUTCDate() + days);
  return base.toISOString().slice(0, 10);
}

export interface MrpShortageAnalyzerModalProps {
  open: boolean;
  onClose: () => void;
  activeTenant: string;
  activeCompany: string;
  defaultPlant: string;
  defaultPlanningDate: string;
  availablePlants: string[];
  livePartIds: string[];
  isLiveServerConnected: boolean;
  onAfterRun: () => Promise<void>;
  navigate: (dest: DestinationId) => void;
  pushToast: (toast: { tone: "ok" | "warn" | "error" | "info"; title: string; detail?: string }) => void;
  reportApiError: (actionLabel: string, err: unknown) => void;
}

export function MrpShortageAnalyzerModal({
  open,
  onClose,
  activeTenant,
  activeCompany,
  defaultPlant,
  defaultPlanningDate,
  availablePlants,
  livePartIds,
  isLiveServerConnected,
  onAfterRun,
  navigate,
  pushToast,
  reportApiError,
}: MrpShortageAnalyzerModalProps) {
  const caps = useCapabilities();
  const canPlan = !isLiveServerConnected || caps.can_edit_planning_params;
  const canCreatePo =
    !isLiveServerConnected || caps.can_create_draft_po || caps.can_manage_procurement;
  const [plant, setPlant] = useState(defaultPlant);
  const [planningDate, setPlanningDate] = useState(defaultPlanningDate || todayIsoDate());
  const [rushPartId, setRushPartId] = useState("");
  const [rushQty, setRushQty] = useState("");
  const [rushDueDate, setRushDueDate] = useState(() => addDaysIso(defaultPlanningDate || todayIsoDate(), 5));
  const [leadTimeDeltaDays, setLeadTimeDeltaDays] = useState("0");
  const [stageProposals, setStageProposals] = useState(true);
  const [expediteQuotes, setExpediteQuotes] = useState<ExpediteQuoteDraft[]>([]);
  const [running, setRunning] = useState(false);
  const [result, setResult] = useState<ShortageAnalyzerUiResult | null>(null);

  useEffect(() => {
    if (!open) return;
    setPlant(defaultPlant);
    setPlanningDate(defaultPlanningDate || todayIsoDate());
    setRushDueDate(addDaysIso(defaultPlanningDate || todayIsoDate(), 5));
  }, [open, defaultPlant, defaultPlanningDate]);

  const handleRun = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!isLiveServerConnected) {
      setResult({
        shortagesAnalyzed: 2,
        stagedCount: stageProposals ? 1 : 0,
        excludedQStock: 0,
        apsEnabled: true,
        recommendations: [
          {
            id: "preview-rec-1",
            partId: rushPartId.trim() || "PRT-CVR-402",
            strategy: "Vendor Expedite",
            summary: "Expedite open purchase order by 3 days to protect shop build schedule.",
            vendorOrSource: "VEND-TK-01",
            recoveryDays: "-3d saved",
            costDelta: "$52.10/u",
            proposalId: stageProposals ? "PROP-PREVIEW-1" : undefined,
          },
        ],
        unsourcedShortages: [],
      });
      pushToast({
        tone: "info",
        title: "Preview shortage analysis complete",
        detail: "Connect to your Bomcad workspace to stage live shortage proposals.",
      });
      return;
    }

    const cleanedQuotes = expediteQuotes
      .filter((q) => q.part_id.trim() && q.vendor_id.trim() && parseDecimal(q.expedited_unit_price) > 0)
      .map((q) => ({
        part_id: q.part_id.trim(),
        vendor_id: q.vendor_id.trim(),
        expedited_lead_days: Math.max(0, Number.parseInt(q.expedited_lead_days, 10) || 1),
        expedited_unit_price: q.expedited_unit_price.trim(),
      }));

    const leadDelta = Math.max(0, Number.parseInt(leadTimeDeltaDays, 10) || 0);
    const rushQtyNum = parseDecimal(rushQty);

    const payload: Record<string, unknown> = {
      company: activeCompany,
      planning_date: planningDate || todayIsoDate(),
      stage_proposals: stageProposals,
      ...(plant.trim() ? { plant: plant.trim() } : {}),
      ...(rushPartId.trim() && rushQtyNum > 0
        ? {
            rush_part_id: rushPartId.trim(),
            rush_qty: String(rushQtyNum),
            ...(rushDueDate.trim() ? { rush_due_date: rushDueDate.trim() } : {}),
          }
        : {}),
      ...(leadDelta > 0 ? { lead_time_delta_days: leadDelta } : {}),
      ...(cleanedQuotes.length > 0 ? { expedite_quotes: cleanedQuotes } : {}),
    };

    setRunning(true);
    try {
      const res = await bomcadApi.runShortageAnalyzer(activeTenant, payload);
      await onAfterRun();

      const report = (
        res.report && typeof res.report === "object" ? res.report : res
      ) as Record<string, unknown>;

      const rawRecs = Array.isArray(report.recommendations)
        ? (report.recommendations as Array<Record<string, unknown>>)
        : Array.isArray(report.shortages)
          ? (report.shortages as Array<Record<string, unknown>>)
          : [];
      const hasStagedArray =
        Array.isArray(report.staged_proposals) || Array.isArray(res.staged_proposals);
      const rawStaged = Array.isArray(report.staged_proposals)
        ? (report.staged_proposals as Array<Record<string, unknown>>)
        : Array.isArray(res.staged_proposals)
          ? (res.staged_proposals as Array<Record<string, unknown>>)
          : [];

      const proposalByIdxOrPart = new Map<string, string>();
      const stagedIds = new Set<string>();
      for (const sp of rawStaged) {
        const pid = String(sp.proposal_id ?? sp.id ?? "");
        const part = String(sp.part_id ?? "");
        if (pid) stagedIds.add(pid);
        if (part && pid) proposalByIdxOrPart.set(part, pid);
      }

      const unwrapMoneyRaw = (val: unknown): { amount: string; currency?: string } | null => {
        if (val === undefined || val === null) return null;
        if (typeof val === "object") {
          const obj = val as Record<string, unknown>;
          if (obj.amount !== undefined && obj.amount !== null) {
            return {
              amount: String(obj.amount),
              currency: typeof obj.currency === "string" ? obj.currency : undefined,
            };
          }
          return null;
        }
        const s = String(val).trim();
        return s.length > 0 ? { amount: s } : null;
      };

      const recommendations: ShortageRecommendationItem[] = rawRecs.map((rec, idx) => {
        const payloadObj =
          rec.payload && typeof rec.payload === "object"
            ? (rec.payload as Record<string, unknown>)
            : undefined;
        const firstPayloadLine =
          Array.isArray(payloadObj?.lines) &&
          payloadObj.lines[0] &&
          typeof payloadObj.lines[0] === "object"
            ? (payloadObj.lines[0] as Record<string, unknown>)
            : undefined;
        const currency = String(payloadObj?.currency ?? rec.currency ?? "USD");

        const partId = String(rec.part_id ?? rec.shortage_part_id ?? rec.component_id ?? "—");
        const strategy = formatEnumLabel(
          String(rec.strategy ?? rec.action_kind ?? rec.kind ?? rec.option_kind ?? "Purchase / Expedite"),
        );
        const summary = String(rec.rationale ?? rec.summary ?? rec.explanation ?? rec.title ?? strategy);
        const vendorOrSource = String(
          payloadObj?.vendor_id ??
            payloadObj?.from_plant ??
            payloadObj?.substitute_part_id ??
            rec.vendor_id ??
            rec.from_plant ??
            rec.source_plant ??
            rec.substitute_part_id ??
            "—",
        );

        const recoveryRaw =
          rec.delivery_recovery_days ??
          rec.recovery_days ??
          rec.days_saved ??
          payloadObj?.delivery_recovery_days;
        const leadRaw =
          payloadObj?.lead_days ??
          rec.lead_days ??
          rec.expedited_lead_days ??
          rec.transit_working_days;
        let recoveryDays = "—";
        if (recoveryRaw !== undefined && recoveryRaw !== null) {
          const recNum = Number(recoveryRaw);
          if (Number.isFinite(recNum) && recNum > 0) {
            recoveryDays =
              leadRaw !== undefined && leadRaw !== null
                ? `${recNum}d saved (${String(leadRaw)}d lead)`
                : `${recNum}d saved`;
          } else if (leadRaw !== undefined && leadRaw !== null) {
            recoveryDays = `${String(leadRaw)}d lead`;
          } else {
            recoveryDays = `${String(recoveryRaw)}d`;
          }
        } else if (leadRaw !== undefined && leadRaw !== null) {
          recoveryDays = `${String(leadRaw)}d lead`;
        }

        const deltaUnwrapped = unwrapMoneyRaw(
          rec.cost_delta ??
            rec.estimated_cost_delta ??
            rec.incremental_cost ??
            payloadObj?.cost_delta,
        );
        const unitUnwrapped = unwrapMoneyRaw(
          firstPayloadLine?.unit_cost ??
            payloadObj?.unit_cost ??
            payloadObj?.transfer_cost_per_unit ??
            rec.unit_price ??
            rec.expedited_unit_price ??
            rec.unit_cost ??
            rec.estimated_cost,
        );
        let costDelta = "—";
        if (deltaUnwrapped) {
          const dNum = parseDecimal(deltaUnwrapped.amount);
          const ccy = deltaUnwrapped.currency ?? currency;
          const deltaLabel = `${dNum > 0 ? "+" : ""}${formatMoney(dNum, ccy)}`;
          if (unitUnwrapped && parseDecimal(unitUnwrapped.amount) > 0) {
            const uCcy = unitUnwrapped.currency ?? ccy;
            costDelta = `${formatMoney(unitUnwrapped.amount, uCcy)}/u (${deltaLabel})`;
          } else {
            costDelta = deltaLabel;
          }
        } else if (unitUnwrapped) {
          costDelta = formatMoney(unitUnwrapped.amount, unitUnwrapped.currency ?? currency);
        }

        const candidatePropId =
          typeof rec.idempotent_proposal_id === "string" && rec.idempotent_proposal_id.trim()
            ? rec.idempotent_proposal_id.trim()
            : typeof rec.proposal_id === "string" && rec.proposal_id.trim()
              ? rec.proposal_id.trim()
              : proposalByIdxOrPart.get(partId);
        const propId =
          stageProposals &&
          candidatePropId &&
          (hasStagedArray ? stagedIds.has(candidatePropId) : true)
            ? candidatePropId
            : undefined;

        return {
          id: String(rec.idempotent_proposal_id ?? rec.id ?? rec.option_id ?? `rec-${idx}`),
          partId,
          strategy,
          summary,
          vendorOrSource,
          recoveryDays,
          costDelta,
          proposalId: propId,
        };
      });

      const rawUnsourced = Array.isArray(report.unsourced_shortages)
        ? (report.unsourced_shortages as Array<Record<string, unknown>>)
        : Array.isArray(res.unsourced_shortages)
          ? (res.unsourced_shortages as Array<Record<string, unknown>>)
          : [];
      const unsourcedShortages: UnsourcedShortageItem[] = rawUnsourced.map((u) => ({
        partId: String(u.part_id ?? u.shortage_part_id ?? "—"),
        shortageQty: String(u.shortage_qty ?? u.needed_qty ?? u.qty ?? "0"),
        requiredDate: String(u.required_date ?? u.earliest_due ?? u.due_date ?? ""),
        reason: String(
          u.reason ??
            "No preferred vendor, price break, approved substitute, or excess plant stock configured.",
        ),
      }));

      const stagedCount = hasStagedArray
        ? rawStaged.length
        : Number(
            report.proposals_created ??
              report.staged_count ??
              res.proposals_created ??
              res.staged_count ??
              (stageProposals ? recommendations.filter((r) => Boolean(r.proposalId)).length : 0),
          );
      const shortagesAnalyzed = Number(
        report.shortages_analyzed ??
          Math.max(
            Array.isArray(report.shortages) ? report.shortages.length : 0,
            recommendations.length + unsourcedShortages.length,
          ),
      );
      const excludedQStock = Number(res.excluded_project_q_stock_positions ?? 0);
      const apsEnabled = Boolean(res.aps_enabled);

      setResult({
        shortagesAnalyzed,
        stagedCount,
        excludedQStock,
        apsEnabled,
        recommendations,
        unsourcedShortages,
      });

      pushToast({
        tone: unsourcedShortages.length > 0 && stagedCount === 0 ? "warn" : "ok",
        title: "Shortage analysis complete",
        detail:
          stagedCount > 0
            ? `Evaluated ${shortagesAnalyzed} shortage(s), staged ${stagedCount} proposal(s)${
                unsourcedShortages.length > 0
                  ? `, and flagged ${unsourcedShortages.length} unsourced shortage(s)`
                  : ""
              }.`
            : unsourcedShortages.length > 0
              ? `Found ${unsourcedShortages.length} unsourced shortage(s) needing manual expedite POs.`
              : `Evaluated ${shortagesAnalyzed} shortage(s) across live plant inventory and open supply.`,
      });
    } catch (err) {
      reportApiError("Shortage Analyzer", err);
    } finally {
      setRunning(false);
    }
  };

  return (
    <DrawerModal
      open={open}
      onClose={onClose}
      title="Shortage & Expedite Analyzer"
      subtitle="Evaluate live multi-plant shortages, optional rush demand, and vendor expedite quotes — with optional proposal staging."
      variant="drawer"
      width="lg"
      testId="planning-shortage-analyzer-modal"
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
            {result && result.stagedCount > 0 && (
              <button
                type="button"
                className="btn"
                data-testid="planning-open-approvals-btn"
                onClick={() => {
                  onClose();
                  navigate("ops.review");
                }}
              >
                <ArrowUpRight size={13} />
                <span>Review Staged Proposals ({result.stagedCount})</span>
              </button>
            )}
          </div>
          <div style={{ display: "flex", gap: 8 }}>
            <button type="button" className="btn" onClick={onClose}>
              Close
            </button>
            <button
              type="submit"
              form="planning-shortage-form"
              className="btn btn-primary"
              data-testid="planning-shortage-submit-btn"
              disabled={running || !canPlan}
              title={!canPlan ? "Requires planning capability" : undefined}
            >
              <Sparkles size={13} />
              <span>{running ? "Analyzing…" : "Run Shortage Analyzer"}</span>
            </button>
          </div>
        </div>
      }
    >
      <div style={{ display: "flex", flexDirection: "column", gap: 16 }}>
        <form
          id="planning-shortage-form"
          onSubmit={(e) => void handleRun(e)}
          style={{ display: "flex", flexDirection: "column", gap: 12 }}
        >
          <div className="form-grid">
            <div className="field">
              <label htmlFor="sa-plant">Plant Scope</label>
              <select
                id="sa-plant"
                className="select mono"
                value={plant}
                onChange={(e) => setPlant(e.target.value)}
              >
                <option value="">All Plants</option>
                {availablePlants.map((p) => (
                  <option key={p} value={p}>
                    {p}
                  </option>
                ))}
              </select>
            </div>
            <div className="field">
              <label htmlFor="sa-date">Planning Date</label>
              <input
                id="sa-date"
                type="date"
                className="input mono"
                value={planningDate}
                onChange={(e) => setPlanningDate(e.target.value)}
              />
            </div>
            <div className="field">
              <label htmlFor="sa-rush-part">Optional Rush Part ID</label>
              <input
                id="sa-rush-part"
                list="sa-part-options"
                className="input mono"
                data-testid="sa-rush-part-input"
                placeholder="Leave blank to scan current MRP"
                value={rushPartId}
                onChange={(e) => setRushPartId(e.target.value)}
              />
              <datalist id="sa-part-options">
                {livePartIds.map((pid) => (
                  <option key={pid} value={pid} />
                ))}
              </datalist>
            </div>
            <div className="field">
              <label htmlFor="sa-rush-qty">Rush Quantity</label>
              <input
                id="sa-rush-qty"
                className="input mono num"
                data-testid="sa-rush-qty-input"
                placeholder="e.g. 25"
                value={rushQty}
                onChange={(e) => setRushQty(e.target.value)}
              />
            </div>
            <div className="field">
              <label htmlFor="sa-rush-due">Rush Due Date</label>
              <input
                id="sa-rush-due"
                type="date"
                className="input mono"
                value={rushDueDate}
                onChange={(e) => setRushDueDate(e.target.value)}
              />
            </div>
            <div className="field">
              <label htmlFor="sa-lead-delta">Supplier Lead-Time Spike (days)</label>
              <input
                id="sa-lead-delta"
                type="number"
                min={0}
                className="input mono num"
                value={leadTimeDeltaDays}
                onChange={(e) => setLeadTimeDeltaDays(e.target.value)}
              />
            </div>
          </div>

          {/* Optional Vendor Expedite Quotes */}
          <div
            style={{
              display: "flex",
              flexDirection: "column",
              gap: 8,
              padding: 10,
              borderRadius: "var(--radius-md)",
              border: "1px solid var(--border-hairline)",
              background: "var(--bg-panel)",
            }}
          >
            <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", gap: 8 }}>
              <span style={{ fontSize: "var(--text-xs)", fontWeight: 650, color: "var(--text-secondary)" }}>
                Vendor Expedite Quotes (optional — explicit supplier quotes only)
              </span>
              <button
                type="button"
                className="btn"
                data-testid="sa-add-expedite-quote-btn"
                onClick={() =>
                  setExpediteQuotes((prev) => [
                    ...prev,
                    {
                      part_id: rushPartId.trim() || livePartIds[0] || "",
                      vendor_id: "",
                      expedited_lead_days: "2",
                      expedited_unit_price: "",
                    },
                  ])
                }
              >
                <Plus size={12} />
                <span>Add Expedite Quote</span>
              </button>
            </div>
            {expediteQuotes.map((q, idx) => (
              <div
                key={idx}
                style={{
                  display: "grid",
                  gridTemplateColumns: "1.2fr 1.2fr 0.7fr 0.9fr auto",
                  gap: 6,
                  alignItems: "end",
                }}
              >
                <div className="field">
                  <label>Part ID</label>
                  <input
                    className="input mono"
                    list="sa-part-options"
                    value={q.part_id}
                    onChange={(e) =>
                      setExpediteQuotes((prev) =>
                        prev.map((item, i) => (i === idx ? { ...item, part_id: e.target.value } : item)),
                      )
                    }
                  />
                </div>
                <div className="field">
                  <label>Vendor ID</label>
                  <input
                    className="input mono"
                    placeholder="VEND-01"
                    value={q.vendor_id}
                    onChange={(e) =>
                      setExpediteQuotes((prev) =>
                        prev.map((item, i) => (i === idx ? { ...item, vendor_id: e.target.value } : item)),
                      )
                    }
                  />
                </div>
                <div className="field">
                  <label>Lead (d)</label>
                  <input
                    type="number"
                    min={0}
                    className="input mono num"
                    value={q.expedited_lead_days}
                    onChange={(e) =>
                      setExpediteQuotes((prev) =>
                        prev.map((item, i) =>
                          i === idx ? { ...item, expedited_lead_days: e.target.value } : item,
                        ),
                      )
                    }
                  />
                </div>
                <div className="field">
                  <label>Unit Price</label>
                  <input
                    className="input mono num"
                    placeholder="0.00"
                    value={q.expedited_unit_price}
                    onChange={(e) =>
                      setExpediteQuotes((prev) =>
                        prev.map((item, i) =>
                          i === idx ? { ...item, expedited_unit_price: e.target.value } : item,
                        ),
                      )
                    }
                  />
                </div>
                <button
                  type="button"
                  className="btn btn-icon btn-ghost"
                  aria-label={`Remove expedite quote ${idx + 1}`}
                  onClick={() => setExpediteQuotes((prev) => prev.filter((_, i) => i !== idx))}
                >
                  <Trash2 size={13} />
                </button>
              </div>
            ))}
          </div>

          <label style={{ display: "inline-flex", alignItems: "center", gap: 8, cursor: "pointer", fontSize: "var(--text-sm)" }}>
            <input
              type="checkbox"
              data-testid="sa-stage-proposals-checkbox"
              checked={stageProposals}
              onChange={(e) => setStageProposals(e.target.checked)}
            />
            <span>Stage actionable shortage recommendations in Pending Review for human approval</span>
          </label>
        </form>

        {result && (
          <div data-testid="planning-shortage-results" style={{ display: "flex", flexDirection: "column", gap: 12 }}>
            <div className="kpi-grid">
              <div className="kpi-card">
                <span className="kpi-label">Shortages Evaluated</span>
                <span className="kpi-value mono num">{result.shortagesAnalyzed}</span>
              </div>
              <div className="kpi-card">
                <span className="kpi-label">Proposals Staged</span>
                <span
                  className="kpi-value mono num"
                  style={{ color: result.stagedCount > 0 ? "var(--accent)" : undefined }}
                >
                  {result.stagedCount}
                </span>
              </div>
              <div className="kpi-card">
                <span className="kpi-label">Unsourced Shortages</span>
                <span
                  className="kpi-value mono num"
                  style={{
                    color:
                      result.unsourcedShortages.length > 0
                        ? "var(--status-red)"
                        : "var(--status-green)",
                  }}
                >
                  {result.unsourcedShortages.length}
                </span>
                <span className="kpi-sub">Needs supplier or expedite PO</span>
              </div>
              <div className="kpi-card">
                <span className="kpi-label">Excluded Q-Stock</span>
                <span className="kpi-value mono num">{result.excludedQStock}</span>
                <span className="kpi-sub">Project stock kept isolated</span>
              </div>
            </div>

            {result.recommendations.length === 0 &&
              result.unsourcedShortages.length === 0 &&
              result.shortagesAnalyzed === 0 && (
                <div className="banner banner-ok" data-testid="sa-no-shortages-banner">
                  No material shortages or expedite actions needed for the selected planning scope.
                </div>
              )}

            {result.recommendations.length === 0 &&
              result.unsourcedShortages.length === 0 &&
              result.shortagesAnalyzed > 0 && (
                <div className="banner banner-warn" data-testid="sa-unactioned-shortages-banner">
                  <div style={{ display: "flex", gap: 8, alignItems: "center" }}>
                    <AlertTriangle size={15} style={{ flexShrink: 0 }} />
                    <span>
                      <strong>{result.shortagesAnalyzed} material shortage(s) detected</strong>, but no
                      automated replenishment option could be staged. Review vendor sourcing in Material
                      Master (MM02) or check MD04 pegging.
                    </span>
                  </div>
                </div>
              )}

            {result.recommendations.length > 0 && (
              <div className="table-wrap" data-testid="sa-recommendations-table">
                <table className="data-table">
                  <thead>
                    <tr>
                      <th>Part</th>
                      <th>Option / Strategy</th>
                      <th>Source / Vendor</th>
                      <th className="align-right">Recovery / Lead</th>
                      <th className="align-right">Cost / Δ</th>
                      <th>Proposal</th>
                    </tr>
                  </thead>
                  <tbody>
                    {result.recommendations.map((rec) => (
                      <tr key={rec.id}>
                        <td className="mono" style={{ fontWeight: 700 }}>
                          {rec.partId}
                        </td>
                        <td>
                          <span className="badge badge-teal">{rec.strategy}</span>
                          <div style={{ fontSize: "var(--text-xs)", color: "var(--text-secondary)", marginTop: 2 }}>
                            {rec.summary}
                          </div>
                        </td>
                        <td className="mono">{rec.vendorOrSource}</td>
                        <td className="align-right mono num" style={{ whiteSpace: "nowrap" }}>
                          {rec.recoveryDays}
                        </td>
                        <td className="align-right mono num" style={{ whiteSpace: "nowrap" }}>
                          {rec.costDelta}
                        </td>
                        <td>
                          {rec.proposalId ? (
                            <span className="badge badge-blue mono">{rec.proposalId}</span>
                          ) : (
                            <span style={{ fontSize: "var(--text-xs)", color: "var(--text-muted)" }}>Analysis only</span>
                          )}
                        </td>
                      </tr>
                    ))}
                  </tbody>
                </table>
              </div>
            )}

            {result.unsourcedShortages.length > 0 && (
              <div style={{ display: "flex", flexDirection: "column", gap: 8 }}>
                <div className="banner banner-error" data-testid="sa-unsourced-shortages-banner">
                  <div style={{ display: "flex", gap: 8, alignItems: "flex-start" }}>
                    <AlertTriangle size={16} style={{ flexShrink: 0, marginTop: 1 }} />
                    <div>
                      <strong>
                        {result.unsourcedShortages.length} unsourced material shortage(s) require action
                      </strong>
                      <div style={{ fontSize: "var(--text-xs)", marginTop: 2 }}>
                        These shortages have no configured preferred vendor price break, approved
                        substitute, or excess stock at another plant. Create an expedite PO directly below.
                      </div>
                    </div>
                  </div>
                </div>
                <div className="table-wrap" data-testid="sa-unsourced-shortages-table">
                  <table className="data-table">
                    <thead>
                      <tr>
                        <th>Part</th>
                        <th className="align-right">Shortage Qty</th>
                        <th>Required Date</th>
                        <th>Reason</th>
                        <th className="align-right">Action</th>
                      </tr>
                    </thead>
                    <tbody>
                      {result.unsourcedShortages.map((u, idx) => (
                        <tr key={`${u.partId}-${u.requiredDate}-${idx}`} data-testid={`sa-unsourced-row-${u.partId}`}>
                          <td className="mono" style={{ fontWeight: 700 }}>
                            {u.partId}
                          </td>
                          <td className="align-right mono num">
                            <span className="badge badge-red">{u.shortageQty}</span>
                          </td>
                          <td className="mono date-cell">{u.requiredDate || "—"}</td>
                          <td style={{ fontSize: "var(--text-xs)", color: "var(--text-secondary)" }}>
                            {u.reason}
                          </td>
                          <td className="align-right" style={{ whiteSpace: "nowrap" }}>
                            {canCreatePo && (
                            <button
                              type="button"
                              className="btn btn-primary"
                              data-testid={`sa-create-expedite-po-${u.partId}`}
                              onClick={() => {
                                emitNavHints({
                                  "bomcad.inventory.tab": "purchasing",
                                  "bomcad.inventory.orderMissingParts": JSON.stringify([
                                    {
                                      part_id: u.partId,
                                      description: u.partId,
                                      shortfall: u.shortageQty,
                                      unit: "ea",
                                      ...(u.requiredDate ? { required_date: u.requiredDate } : {}),
                                    },
                                  ]),
                                });
                                onClose();
                                  navigate("ops.inventory");
                                }}
                              >
                                <ShoppingCart size={12} />
                                <span>Create Expedite PO</span>
                              </button>
                            )}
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
