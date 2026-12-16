import { useState } from "react";
import { useQueryClient } from "@tanstack/react-query";
import { AlertOctagon } from "lucide-react";
import { bomcadApi } from "../../api/client";
import { invalidateWorkOrders } from "../../api/invalidateWorkOrders";
import { DrawerModal } from "../../components/DrawerModal";
import { formatEnumLabel } from "../../lib/enumLabels";
import { formatShortDate, parseDecimal, todayIsoDate } from "../../lib/format";
import { useShowSapCodes } from "../../lib/preferences";
import { useAppState } from "../../state/AppStateContext";
import type { CreateQualityNcrRequest, EcoRecordDto, QualityNcrDto } from "../../types/domain";
import { QualityPlantField, useQualityOrders, useQualityPlants } from "./qualityRecords";

export function NewNcrDrawer({ eco, qualityPartOptions = [], onCreated, onClose }: {
  eco?: EcoRecordDto;
  qualityPartOptions?: string[];
  onCreated: (report: QualityNcrDto) => void;
  onClose: () => void;
}) {
  const { activeTenant, activeTenantObj, isLiveServerConnected, pushToast, reportApiError } = useAppState();
  const activeCompany = activeTenantObj?.companies?.[0] ?? "US01";
  const queryClient = useQueryClient();
  const [showSapCodes] = useShowSapCodes();
  const tenantPlants = useQualityPlants();
  const primaryPlantId = tenantPlants[0]?.id ?? "";
  const liveWorkOrders = useQualityOrders().filter((wo) => !eco || wo.item_id === eco.part_id);
  const [ncrWoId, setNcrWoId] = useState("");
  const [ncrPartId, setNcrPartId] = useState(eco?.part_id ?? "");
  const [ncrPlant, setNcrPlant] = useState("");
  const [ncrSeverity, setNcrSeverity] = useState<"minor" | "major" | "critical">("major");
  const [ncrAffectedQty, setNcrAffectedQty] = useState("1");
  const [ncrLotId, setNcrLotId] = useState("");
  const [ncrSerialNo, setNcrSerialNo] = useState("");
  const [ncrUnitCost, setNcrUnitCost] = useState("");
  const [ncrDefectCodes, setNcrDefectCodes] = useState("");
  const [ncrDescription, setNcrDescription] = useState("");
  const [submittingNcr, setSubmittingNcr] = useState(false);

  const handleCreateNcr = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!ncrPartId.trim() || !ncrDescription.trim()) {
      pushToast({ tone: "error", title: "Part ID and non-conformance description are required" });
      return;
    }
    const qtyNum = parseDecimal(ncrAffectedQty);
    if (qtyNum <= 0) {
      pushToast({ tone: "error", title: "Affected quantity must be greater than zero" });
      return;
    }
    if (!isLiveServerConnected) {
      pushToast({ tone: "info", title: `Preview NCR logged for ${ncrPartId}` });
      onClose();
      return;
    }
    const parsedDefectCodes = ncrDefectCodes
      .split(",")
      .map((s) => s.trim())
      .filter((s) => s.length > 0);
    const cleanedUnitCost = ncrUnitCost.trim().replace(/[$,\s]/g, "");
    const resolvedNcrPlant = ncrPlant.trim() || primaryPlantId;
    const payload: CreateQualityNcrRequest = {
      company: activeCompany,
      opened_at: todayIsoDate(),
      ...(resolvedNcrPlant ? { plant: resolvedNcrPlant } : {}),
      work_order_id: ncrWoId.trim() || undefined,
      part_id: ncrPartId.trim(),
      severity: ncrSeverity,
      description: ncrDescription.trim(),
      affected_qty: String(qtyNum),
      ...(ncrLotId.trim() ? { lot_id: ncrLotId.trim() } : {}),
      ...(ncrSerialNo.trim() ? { serial_no: ncrSerialNo.trim() } : {}),
      ...(cleanedUnitCost && !Number.isNaN(Number(cleanedUnitCost))
        ? { unit_cost: cleanedUnitCost }
        : {}),
      ...(parsedDefectCodes.length > 0 ? { defect_codes: parsedDefectCodes } : {}),
    };
    setSubmittingNcr(true);
    try {
      const res = (await bomcadApi.createQualityNcr(activeTenant, payload)) as {
        ncr: QualityNcrDto;
        quarantine_warning?: string | null;
        quarantined_in_stock_ledger?: boolean;
        work_order_quality_hold_placed?: boolean;
      };
      await Promise.all([
        queryClient.invalidateQueries({ queryKey: ["quality-ncrs", activeTenant] }),
        queryClient.invalidateQueries({ queryKey: ["ledger-stock", activeTenant] }),
        invalidateWorkOrders(queryClient, activeTenant),
      ]);
      const ncrData = res.ncr as Record<string, unknown> | undefined;
      const quarantined = Boolean(
        res.quarantined_in_stock_ledger ?? ncrData?.quarantined_in_stock_ledger,
      );
      const woHeld = Boolean(
        res.work_order_quality_hold_placed ?? ncrData?.work_order_quality_hold_placed,
      );
      const quarantineWarning =
        (typeof res.quarantine_warning === "string" && res.quarantine_warning.trim()) ||
        (typeof ncrData?.quarantine_warning === "string" && ncrData.quarantine_warning.trim()) ||
        "";
      const detailParts = [
        `${formatEnumLabel(ncrSeverity)} non-conformance on ${ncrPartId.trim()} (qty ${qtyNum})`,
        quarantined
          ? showSapCodes
            ? "SAP 322 quarantine posted (GL 1340)"
            : "Affected stock quarantined"
          : "",
        woHeld ? `WO ${ncrWoId.trim()} placed on Quality hold` : "",
        quarantineWarning,
      ].filter(Boolean);
      pushToast({
        tone: quarantineWarning ? "warn" : "ok",
        title: `Logged ${res.ncr?.ncr_id ?? ""}`,
        detail: detailParts.join(" · "),
      });
      onCreated(res.ncr);
    } catch (err) {
      reportApiError("Create NCR", err);
    } finally {
      setSubmittingNcr(false);
    }
  };

  return (
    <DrawerModal
      open
      onClose={onClose}
      title="Log non-conformance"
      subtitle={`${eco ? eco.eco_id + " · " : ""}Opening date · ${formatShortDate(todayIsoDate(), true)}${showSapCodes ? " · SAP 322 / GL 1340" : ""}`}
      width="md"
      testId="quality-ncr-drawer"
      footer={
        <div style={{ display: "flex", gap: 8, justifyContent: "flex-end" }}>
          <button type="button" className="btn" onClick={onClose}>
            Cancel
          </button>
          <button
            type="submit"
            form="quality-ncr-form"
            className="btn btn-primary"
            data-testid="ncr-create-submit-btn"
            disabled={submittingNcr}
          >
            <AlertOctagon size={13} />
            <span>{submittingNcr ? "Saving…" : ncrWoId ? `Quarantine and hold ${ncrWoId}` : "Log NCR and quarantine"}</span>
          </button>
        </div>
      }
    >
      <form id="quality-ncr-form" onSubmit={(e) => void handleCreateNcr(e)} className="form-grid">
        <div className="field" style={{ gridColumn: "1 / -1" }}>
          <label htmlFor="ncr-wo">Work order to hold</label>
          <select
            id="ncr-wo"
            className="select"
            data-testid="ncr-wo-input"
            value={ncrWoId}
            onChange={(e) => {
              const order = liveWorkOrders.find((wo) => wo.id === e.target.value);
              setNcrWoId(order?.id ?? "");
              if (order) {
                setNcrPartId(order.item_id);
                setNcrPlant(order.plant_id?.trim() || primaryPlantId);
              }
            }}
          >
            <option value="">Stock only · no work order</option>
            {liveWorkOrders.map((wo) => (
              <option key={wo.id} value={wo.id}>{wo.id} · {wo.item_id}{wo.plant_id ? ` · ${wo.plant_id}` : ""}</option>
            ))}
          </select>
        </div>
        <div className="field">
          <label htmlFor="ncr-part">Part ID</label>
          <input
            id="ncr-part" readOnly={Boolean(eco)}
            list="ncr-parts"
            className="input mono"
            data-testid="ncr-part-input"
            required
            value={ncrPartId}
            onChange={(e) => setNcrPartId(e.target.value)}
          />
          <datalist id="ncr-parts">
            {qualityPartOptions.map((id) => <option key={id} value={id} />)}
          </datalist>
        </div>
        <QualityPlantField tenantPlants={tenantPlants} id="ncr-plant" testId="ncr-plant-select" value={ncrPlant} onChange={setNcrPlant} />
        <div className="field">
          <label htmlFor="ncr-severity">Severity</label>
          <select
            id="ncr-severity"
            className="input"
            data-testid="ncr-severity-select"
            value={ncrSeverity}
            onChange={(e) => setNcrSeverity(e.target.value as typeof ncrSeverity)}
          >
            <option value="minor">Minor</option>
            <option value="major">Major</option>
            <option value="critical">Critical</option>
          </select>
        </div>
        <div className="field">
          <label htmlFor="ncr-qty">Affected Quantity</label>
          <input
            id="ncr-qty"
            type="number"
            min={0.0001}
            step="any"
            className="input mono num"
            data-testid="ncr-affected-qty-input"
            required
            value={ncrAffectedQty}
            onChange={(e) => setNcrAffectedQty(e.target.value)}
          />
        </div>
        <div className="field">
          <label htmlFor="ncr-lot">Lot / Heat # (optional)</label>
          <input
            id="ncr-lot"
            className="input mono"
            data-testid="ncr-lot-input"
            placeholder="e.g. HT-6061-2026A"
            value={ncrLotId}
            onChange={(e) => setNcrLotId(e.target.value)}
          />
        </div>
        <div className="field">
          <label htmlFor="ncr-serial">Serial # (optional)</label>
          <input
            id="ncr-serial"
            className="input mono"
            data-testid="ncr-serial-input"
            placeholder="e.g. SN-0014"
            value={ncrSerialNo}
            onChange={(e) => setNcrSerialNo(e.target.value)}
          />
        </div>
        <div className="field">
          <label htmlFor="ncr-unit-cost">Unit Cost Override (optional)</label>
          <input
            id="ncr-unit-cost"
            className="input mono num"
            data-testid="ncr-unit-cost-input"
            placeholder="Auto from item master"
            value={ncrUnitCost}
            onChange={(e) => setNcrUnitCost(e.target.value)}
          />
        </div>
        <div className="field">
          <label htmlFor="ncr-defect-codes">Defect Codes (comma-separated)</label>
          <input
            id="ncr-defect-codes"
            className="input mono"
            data-testid="ncr-defect-codes-input"
            placeholder="e.g. DIM-OOT, SURF-FINISH"
            value={ncrDefectCodes}
            onChange={(e) => setNcrDefectCodes(e.target.value)}
          />
        </div>
        <div className="field" style={{ gridColumn: "1 / -1" }}>
          <label htmlFor="ncr-desc">Non-Conformance Description</label>
          <textarea
            id="ncr-desc"
            className="input"
            data-testid="ncr-description-input"
            rows={3}
            required
            value={ncrDescription}
            onChange={(e) => setNcrDescription(e.target.value)}
            placeholder="Describe out-of-tolerance feature, surface defect, or material discrepancy…"
          />
        </div>
      </form>
    </DrawerModal>
  );
}
