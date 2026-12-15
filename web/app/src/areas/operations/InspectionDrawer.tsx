import { useState, type FormEvent } from "react";
import { formatApiError } from "../../api/client";
import { DrawerModal } from "../../components/DrawerModal";
import { formatEnumLabel } from "../../lib/enumLabels";
import { todayIsoDate } from "../../lib/format";
import type {
  CreateQualityInspectionRequest,
  QualityCertificateDto,
  QualityGaugeDto,
  QualityPlanDto,
  WorkOrderRecord,
} from "../../types/domain";

interface InspectionProps {
  initial: { woId: string; planId?: string };
  orders: WorkOrderRecord[];
  certificates: Record<string, QualityCertificateDto>;
  plans: QualityPlanDto[];
  gauges: QualityGaugeDto[];
  inspector?: string;
  registeringGauge: boolean;
  onRegisterGauge: () => void;
  onSave: (request: CreateQualityInspectionRequest) => Promise<void>;
  onClose: () => void;
}

const fields = {
  display: "grid",
  gridTemplateColumns: "repeat(auto-fit, minmax(min(100%, 170px), 1fr))",
  gap: 12,
};

function emptyReading() {
  return { label: "", nominal: "", plus: "", minus: "", value: "", gauge: "" };
}

function matchingPlans(order: WorkOrderRecord, plans: QualityPlanDto[], certificate?: QualityCertificateDto) {
  const drawing = certificate?.drawing_plan;
  const matching = plans
    .filter((p) => p.part_id === order.item_id && p.revision === order.revision &&
      p.plan_id !== drawing?.plan_id && !p.plan_id.startsWith("IP-DWG-"))
    .sort((a, b) => Number(b.stage === "final_fat") - Number(a.stage === "final_fat"));
  return drawing ? [drawing, ...matching] : matching;
}

export function InspectionDrawer({
  initial, orders, certificates, plans, gauges, inspector, registeringGauge, onRegisterGauge, onSave, onClose,
}: InspectionProps) {
  const [woId, setWoId] = useState(initial.woId);
  const [planId, setPlanId] = useState(initial.planId);
  const [date, setDate] = useState(todayIsoDate);
  const [serial, setSerial] = useState("");
  const [readings, setReadings] = useState<Record<string, ReturnType<typeof emptyReading>>>({});
  const [customIds, setCustomIds] = useState(["B1"]);
  const [error, setError] = useState("");
  const [saving, setSaving] = useState(false);
  const order = orders.find((wo) => wo.id === woId);
  const certificate = certificates[woId];
  const options = order ? matchingPlans(order, plans, certificate) : [];
  const allowCustom = !certificate?.drawing_plan && !options.some((p) => p.stage === "final_fat");
  const plan = planId ? options.find((p) => p.plan_id === planId) : allowCustom ? undefined : options[0];
  const available = gauges.filter((g) =>
    g.status !== "out_of_service" && g.calibrated_on <= date && g.calibration_due >= date);
  const ids = plan ? plan.characteristics.map((ch) => ch.id) : customIds;
  const ready = order && certificate && (!planId || plan) && date && ids.length > 0 && ids.every((id) => {
    const r = readings[id];
    return r?.value && available.some((g) => g.gauge_id === r.gauge) &&
      (plan || (r.label.trim() && r.nominal && r.plus && r.minus));
  });

  function choosePlan(id?: string) {
    setPlanId(id);
    setReadings({});
    setCustomIds(["B1"]);
    setError("");
  }

  async function record(event: FormEvent) {
    event.preventDefault();
    if (!order || !ready || saving) return;
    setSaving(true);
    setError("");
    try {
      await onSave({
        company: order.company,
        plant: order.plant_id,
        work_order_id: order.id,
        part_id: order.item_id,
        plan_id: plan?.plan_id ?? "PLAN-ADHOC",
        inspected_at: date,
        serial_no: serial.trim() || undefined,
        measurements: ids.map((id, i) => {
          const r = readings[id];
          const ch = plan?.characteristics[i];
          return {
            characteristic_id: id,
            measured_value: r.value,
            gauge_id: r.gauge,
            unit: ch?.limits?.unit ?? ch?.unit ?? "mm",
            ...(!plan && { label: r.label.trim(), nominal_mm: r.nominal, tol_plus_mm: r.plus, tol_minus_mm: r.minus }),
          };
        }),
      });
    } catch (err) {
      setError(formatApiError(err).message);
    } finally {
      setSaving(false);
    }
  }

  return (
    <DrawerModal
      open={!registeringGauge} onClose={onClose} title="Record inspection" width="lg"
      subtitle={inspector ? `Inspected by ${inspector}` : undefined}
      testId="quality-inspection-drawer"
      footer={
        <div style={{ display: "flex", gap: 10, alignItems: "center", flexWrap: "wrap", width: "100%" }}>
          {error && <div role="alert" className="banner banner-error" style={{ width: "100%" }}>{error}</div>}
          <button type="button" className="btn" style={{ marginLeft: "auto" }} onClick={onClose}>Cancel</button>
          <button type="submit" form="quality-inspection-form" className="btn btn-primary" disabled={!ready || saving}>
            {saving ? "Recording…" : "Record inspection"}
          </button>
        </div>
      }
    >
      <form id="quality-inspection-form" onSubmit={record} style={{ display: "grid", gap: 16 }}>
        <div className="field">
          <label htmlFor="insp-wo">Work order and part</label>
          <select id="insp-wo" className="input" value={woId} required onChange={(e) => {
            setWoId(e.target.value);
            setSerial("");
            choosePlan();
          }}>
            {orders.map((wo) => <option key={wo.id} value={wo.id}>{wo.id} · {wo.item_id} Rev {wo.revision}</option>)}
          </select>
        </div>
        {options.length > 0 && (
          <div className="field">
            <label htmlFor="insp-plan">Inspection plan</label>
            <select id="insp-plan" className="input" value={plan?.plan_id ?? ""} onChange={(e) => choosePlan(e.target.value)}>
              {allowCustom && <option value="">Enter final dimensions</option>}
              {options.map((p) => (
                <option key={p.plan_id} value={p.plan_id}>
                  {p.plan_id === certificate?.drawing_plan?.plan_id ? "Drawing · " : ""}
                  {p.plan_id} · {p.stage === "final_fat" ? "Final" : formatEnumLabel(p.stage ?? "final")}
                </option>
              ))}
            </select>
          </div>
        )}
        <div style={fields}>
          <div className="field">
            <label htmlFor="insp-date">Inspection date</label>
            <input id="insp-date" type="date" className="input" max={todayIsoDate()} required value={date} onChange={(e) => setDate(e.target.value)} />
          </div>
          <div className="field">
            <label htmlFor="insp-serial">Serial number (optional)</label>
            <input id="insp-serial" className="input" value={serial} onChange={(e) => setSerial(e.target.value)} />
          </div>
        </div>
        <div style={{ display: "flex", gap: 10, alignItems: "center", flexWrap: "wrap" }}>
          {!available.length && <span role="status">No gauge has a valid calibration for this date.</span>}
          <button type="button" className="btn" onClick={onRegisterGauge}>Register gauge</button>
        </div>
        {!certificate || (planId && !plan) ? (
          <div role="alert">Couldn’t load the inspection requirements for this order. Reopen the inspection.</div>
        ) : ids.map((id, index) => {
          const ch = plan?.characteristics[index];
          const r = readings[id] ?? emptyReading();
          const update = (key: keyof typeof r, value: string) =>
            setReadings((current) => ({ ...current, [id]: { ...r, [key]: value } }));
          const limits = ch?.limits;
          const outside = limits && r.value && (Number(r.value) < Number(limits.minimum) || Number(r.value) > Number(limits.maximum));
          return (
            <fieldset key={id} style={{ minWidth: 0, display: "grid", gap: 10, margin: 0, padding: 12, border: "1px solid var(--border)" }}>
              <legend style={{ overflowWrap: "anywhere" }}><strong>{ch?.drawing_zone ?? id}{ch && ` · ${ch.label}`}</strong></legend>
              {(limits || ch?.measurement_method) && (
                <div style={{ display: "flex", gap: "4px 16px", flexWrap: "wrap", overflowWrap: "anywhere" }}>
                  {limits && <span>Limits {limits.minimum} to {limits.maximum} {limits.unit}</span>}
                  {ch?.measurement_method && <span>{ch.measurement_method}</span>}
                </div>
              )}
              {!ch && (
                <>
                  <div className="field">
                    <label htmlFor={`feature-${id}`}>Feature {id}</label>
                    <input className="input" id={`feature-${id}`} required value={r.label} onChange={(e) => update("label", e.target.value)} />
                  </div>
                  <div style={fields}>
                    {(["nominal", "minus", "plus"] as const).map((key) => (
                      <div className="field" key={key}>
                        <label htmlFor={`${key}-${id}`}>{key === "nominal" ? "Nominal" : key === "minus" ? "− tolerance" : "+ tolerance"} (mm)</label>
                        <input className="input" id={`${key}-${id}`} type="number" step="any" min={key === "nominal" ? undefined : 0}
                          required value={r[key]} onChange={(e) => update(key, e.target.value)} />
                      </div>
                    ))}
                  </div>
                </>
              )}
              <div style={fields}>
                <div className="field">
                  <label htmlFor={`measured-${id}`}>Reading ({limits?.unit ?? ch?.unit ?? "mm"})</label>
                  <input id={`measured-${id}`} type="number" inputMode="decimal" step="any" required className="input mono"
                    aria-label={`Reading for ${id} (${limits?.unit ?? ch?.unit ?? "mm"})`}
                    value={r.value} onChange={(e) => update("value", e.target.value)} />
                  {outside && <span role="status" style={{ color: "var(--status-red)" }}>Outside limits</span>}
                </div>
                <div className="field">
                  <label htmlFor={`gauge-${id}`}>Gauge</label>
                  <select id={`gauge-${id}`} className="input" aria-label={`Gauge for ${id}`} required
                    value={available.some((g) => g.gauge_id === r.gauge) ? r.gauge : ""} onChange={(e) => update("gauge", e.target.value)}>
                    <option value="">Select gauge…</option>
                    {available.map((g) => <option key={g.gauge_id} value={g.gauge_id}>{g.gauge_id} · {g.name} · {g.serial_no}</option>)}
                  </select>
                </div>
              </div>
            </fieldset>
          );
        })}
        {certificate && !plan && (
          <div style={{ display: "flex", gap: 10 }}>
            <button type="button" className="btn" onClick={() => setCustomIds([...ids, `B${ids.length + 1}`])}>Add feature</button>
            {ids.length > 1 && <button type="button" className="btn" onClick={() => {
              setReadings({ ...readings, [ids[ids.length - 1]]: emptyReading() });
              setCustomIds(ids.slice(0, -1));
            }}>Remove last feature</button>}
          </div>
        )}
      </form>
    </DrawerModal>
  );
}
