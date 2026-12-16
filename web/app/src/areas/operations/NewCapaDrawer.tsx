import { useState } from "react";
import { useQueryClient } from "@tanstack/react-query";
import { ShieldCheck } from "lucide-react";
import { bomcadApi, formatApiError } from "../../api/client";
import { DrawerModal } from "../../components/DrawerModal";
import { countOf, formatShortDate, todayIsoDate } from "../../lib/format";
import { useAppState } from "../../state/AppStateContext";
import type { EcoRecordDto, QualityNcrDto } from "../../types/domain";
import { blankAction, CapaActions, plannedActions, type ActionDraft } from "./CapaActions";
import { QualityPlantField, readRecordPlant, refreshQualityLinks, useQualityPlants } from "./qualityRecords";

export function NewCapaDrawer({ ncrId, reports, eco, onClose }: {
  ncrId: string;
  reports: QualityNcrDto[];
  eco?: EcoRecordDto;
  onClose: () => void;
}) {
  const { activeTenant, activeTenantObj, authUser, pushToast } = useAppState();
  const activeCompany = activeTenantObj?.companies?.[0] ?? "US01";
  const queryClient = useQueryClient();
  const tenantPlants = useQualityPlants();
  const primaryPlantId = tenantPlants[0]?.id ?? "";
  const [includeChange, setIncludeChange] = useState(true);
  const [error, setError] = useState("");
  const [capaNcrId, setCapaNcrId] = useState(ncrId);
  const [capaPlant, setCapaPlant] = useState("");
  const [capaRootCause, setCapaRootCause] = useState("");
  const [capaContainment, setCapaContainment] = useState("");
  const [capaOwner, setCapaOwner] = useState(authUser?.display_name ?? "");
  const [capaDueDate, setCapaDueDate] = useState(() => todayIsoDate(14));
  const [capaActions, setCapaActions] = useState<ActionDraft[]>(() => [blankAction("corrective")]);
  const [capaPreventiveActions, setCapaPreventiveActions] = useState<ActionDraft[]>(() => [blankAction("preventive")]);
  const correctivePlan = { kind: "corrective", owner: capaOwner, target: capaDueDate, rows: capaActions } as const;
  const preventivePlan = { kind: "preventive", owner: capaOwner, target: capaDueDate, rows: capaPreventiveActions } as const;
  const [submittingCapa, setSubmittingCapa] = useState(false);

  const report = reports.find((n) => n.ncr_id === capaNcrId);
  const reportPlant = readRecordPlant(report);
  const linkedChange = eco?.eco_id || (includeChange && report?.linked_eco_id) || undefined;

  const handleCreateCapa = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!capaRootCause.trim()) {
      pushToast({ tone: "warn", title: "Root cause analysis is required to open a CAPA" });
      return;
    }
    const validCorrective = plannedActions(correctivePlan);
    const validPreventive = plannedActions(preventivePlan);
    const actions = [...validCorrective, ...validPreventive];
    if (!actions.length) {
      pushToast({ tone: "warn", title: "Enter a corrective or preventive action" });
      return;
    }
    if (new Set(actions.map((action) => action.action_id)).size !== actions.length || actions.some((a) => !a.action_id)) {
      pushToast({ tone: "warn", title: "Give each action a different ID" });
      return;
    }
    setSubmittingCapa(true);
    try {
      const resolvedCapaPlant = capaPlant.trim() || reportPlant || primaryPlantId;
      const res = await bomcadApi.createQualityCapa(activeTenant, {
        company: activeCompany,
        opened_at: todayIsoDate(),
        ...(resolvedCapaPlant ? { plant: resolvedCapaPlant } : {}),
        ncr_id: capaNcrId || undefined,
        linked_eco_id: linkedChange,
        root_cause: capaRootCause.trim(),
        containment_action: capaContainment.trim() || undefined,
        corrective_actions: validCorrective,
        preventive_actions: validPreventive,
        owner: capaOwner.trim() || undefined,
        due_date: capaDueDate || undefined,
      });
      await refreshQualityLinks(queryClient, activeTenant);
      onClose();
      pushToast({
        tone: "ok",
        title: linkedChange ? `Linked ${res.capa.capa_id} to ${linkedChange}` : `Opened ${res.capa.capa_id}`,
        detail: `${countOf(actions.length, "action")} · ${capaOwner || "Quality"}`,
      });
    } catch (err) {
      setError(formatApiError(err).message);
    } finally {
      setSubmittingCapa(false);
    }
  };

  return (
    <DrawerModal
      open
      onClose={onClose}
      title="Open corrective and preventive action"
      subtitle={`${eco ? eco.eco_id + " · " + eco.part_id + " · " : ""}Opening date · ${formatShortDate(todayIsoDate(), true)}`}
      width="xl"
      testId="quality-capa-drawer"
      footer={
        <div style={{ display: "flex", gap: 8, justifyContent: "flex-end" }}>
          <button type="button" className="btn" onClick={onClose}>
            Cancel
          </button>
          <button
            type="submit"
            form="quality-capa-form"
            className="btn btn-primary"
            disabled={submittingCapa}
            data-testid="capa-create-submit-btn"
          >
            <ShieldCheck size={13} />
            <span>{submittingCapa ? "Opening…" : linkedChange ? "Open and link CAPA" : "Open CAPA"}</span>
          </button>
        </div>
      }
    >
      <form
        id="quality-capa-form"
        onSubmit={(e) => void handleCreateCapa(e)}
        className="form-grid"
        style={{ gridTemplateColumns: "repeat(auto-fit, minmax(min(100%, 320px), 1fr))" }}
      >
        {error && <div role="alert" className="banner banner-error" style={{ gridColumn: "1 / -1" }}>{error}</div>}
        <div className="field">
          <label htmlFor="capa-ncr">Non-conformance report</label>
          <select
            id="capa-ncr"
            className="select"
            value={capaNcrId}
            disabled={Boolean(eco?.source_ncr_id)}
            onChange={(e) => {
              setCapaNcrId(e.target.value);
              setCapaPlant("");
              setIncludeChange(true);
            }}
          >
            {!eco?.source_ncr_id && <option value="">Standalone CAPA</option>}
            {reports.map((report) => (
              <option key={report.ncr_id} value={report.ncr_id}>
                {report.ncr_id} · {report.part_id}
              </option>
            ))}
          </select>
        </div>
        <QualityPlantField tenantPlants={tenantPlants} id="capa-plant" testId="capa-plant-select" value={capaPlant || reportPlant} onChange={setCapaPlant} />
        {report && (
          <div className="field" style={{ gridColumn: "1 / -1" }}>
            <span>{report.description}</span>
            {!eco && report.linked_eco_id && (
              <label>
                <input type="checkbox" checked={includeChange} onChange={(e) => setIncludeChange(e.target.checked)} />
                {" "}Link to {report.linked_eco_id}
              </label>
            )}
          </div>
        )}
        <div className="field">
          <label htmlFor="capa-owner">CAPA Owner</label>
          <input
            id="capa-owner"
            className="input"
            value={capaOwner}
            onChange={(e) => setCapaOwner(e.target.value)}
          />
        </div>
        <div className="field">
          <label htmlFor="capa-due">Target Due Date</label>
          <input
            id="capa-due"
            type="date"
            className="input mono"
            value={capaDueDate}
            onChange={(e) => setCapaDueDate(e.target.value)}
          />
        </div>
        <div className="field" style={{ gridColumn: "1 / -1" }}>
          <label htmlFor="capa-root-cause">Root Cause Analysis</label>
          <textarea
            id="capa-root-cause"
            className="input"
            rows={2}
            required
            value={capaRootCause}
            onChange={(e) => setCapaRootCause(e.target.value)}
            placeholder="5-Why / Ishikawa root cause findings…"
            data-testid="capa-root-cause-input"
          />
        </div>
        <div className="field" style={{ gridColumn: "1 / -1" }}>
          <label htmlFor="capa-containment">Immediate Containment Action</label>
          <input
            id="capa-containment"
            className="input"
            value={capaContainment}
            onChange={(e) => setCapaContainment(e.target.value)}
            placeholder="Quarantine lot, 100% sort, and hold open work orders"
          />
        </div>
        <CapaActions {...correctivePlan} onChange={setCapaActions} />
        <CapaActions {...preventivePlan} onChange={setCapaPreventiveActions} />
      </form>
    </DrawerModal>
  );
}
