import { useState } from "react";
import { ClipboardCheck, Edit3, Ruler, Send, Upload } from "lucide-react";
import { emitNavHints } from "../../lib/navHints";
import { useAppState, useCapabilities } from "../../state/AppStateContext";
import type { EcoApprovalProgressDto, EcoRecordDto, TenantFileMeta } from "../../types/domain";
import { InspectionPlanDrawer } from "../operations/InspectionPlanDrawer";
import { EcoQualityLink } from "./EcoQualityLink";

const requirementNames: Record<string, string> = {
  cad_model: "3D CAD model",
  drawing_pdf: "2D drawing PDF",
  drawing: "2D drawing PDF",
  capa_record: "linked CAPA",
  ncr_record: "linked NCR",
  inspection_plan: "inspection plan",
  fit_check: "3D fit check",
  bom_redline: "BOM change",
  routing_redline: "routing change",
};

export const formatArtifactLabel = (code: string) => requirementNames[code] ?? code.replace(/_/g, " ");

interface RequirementsProps {
  eco: EcoRecordDto;
  missing: string[];
  reasons?: EcoApprovalProgressDto["missing_required_artifact_reasons"];
  fitFailures: Record<string, unknown>[];
  files: TenantFileMeta[];
  confirming: boolean;
  busy: boolean;
  onCancel: () => void;
  onSubmit: () => void;
  onClose: () => void;
  onEdit?: (focus: "bom" | "routing") => void;
  onUpload?: (type: "cad" | "drawing") => void;
}

export function EcoRequirements({
  eco, missing, reasons, fitFailures, files, confirming, busy, onCancel, onSubmit, onClose, onEdit, onUpload,
}: RequirementsProps) {
  const { navigate } = useAppState();
  const caps = useCapabilities();
  const [newPlan, setNewPlan] = useState(false);
  const quality = !caps.is_agent && (caps.can_manage_quality || caps.is_admin);
  const needsFit = missing.includes("fit_check") || fitFailures.length > 0;
  const needsModel = missing.includes("cad_model") || (needsFit && !eco.after_file_id);
  const needsDrawing = missing.includes("drawing") || missing.includes("drawing_pdf");
  const other = missing.filter((code) => !["cad_model", "drawing", "drawing_pdf", "fit_check"].includes(code));
  const checkFit = () => {
    if (!eco.after_file_id) return;
    emitNavHints({ "bomcad.fit.focusFileId": eco.after_file_id });
    onClose();
    navigate("eng.fit");
  };

  return (
    <div
      className="blocker-banner blocker-banner--warning"
      data-testid={confirming ? "eco-submit-missing-artifacts-confirm" : "eco-approval-needs"}
    >
      <div className="blocker-banner-title">{confirming ? "Start review with these items still open?" : "Approval also needs"}</div>
      <ul className="eco-needs" data-testid="eco-missing-artifacts">
        {other.map((code) => {
          const reason = reasons?.find((item) => item.artifact === code)?.reason;
          if (quality && (code === "capa_record" || code === "ncr_record")) {
            return (
              <li key={code}>
                <EcoQualityLink eco={eco} kind={code === "capa_record" ? "capa" : "ncr"} onStart={onCancel} />
              </li>
            );
          }
          const redline = code === "bom_redline" ? "bom" : code === "routing_redline" ? "routing" : null;
          return (
            <li key={code}>
              <span>{code === "inspection_plan" ? `Inspection plan for ${eco.part_id} · Rev ${eco.to_rev}` : reason || formatArtifactLabel(code)}</span>
              {quality && code === "inspection_plan" && (
                <button className="btn" type="button" onClick={() => { onCancel(); setNewPlan(true); }}>
                  <ClipboardCheck size={12} /> New inspection plan
                </button>
              )}
              {onEdit && redline && (
                <button className="btn" type="button" onClick={() => { onCancel(); onEdit(redline); }}>
                  <Edit3 size={12} /> {redline === "bom" ? "Edit BOM" : "Edit routing"}
                </button>
              )}
            </li>
          );
        })}
        {(needsModel || needsDrawing) && (
          <li>
            <span>{[needsModel && "3D CAD model", needsDrawing && "2D drawing PDF"].filter(Boolean).join(" and ")} · Rev {eco.to_rev}</span>
            {onUpload && (
              <button type="button" className="btn" data-testid={confirming ? "eco-submit-upload-first-btn" : "eco-banner-upload-artifact-btn"}
                onClick={() => onUpload(needsModel ? "cad" : "drawing")}>
                <Upload size={12} /> Upload file
              </button>
            )}
          </li>
        )}
        {needsFit && (
          <li>
            <div className="eco-requirement-text">
              {missing.includes("fit_check") && (
                <span>{reasons?.find((r) => r.artifact === "fit_check")?.reason ?? "Passing 3D fit check"}</span>
              )}
              {fitFailures.map((f, index) => (
                <span key={String(f.rule_id ?? index)} data-testid="eco-fit-rule-failures">
                  Fit rule <strong>{String(f.rule_name ?? f.rule_id ?? "")}</strong>{f.reason ? ` · ${String(f.reason)}` : ""}
                </span>
              ))}
            </div>
            {eco.after_file_id && <button type="button" className="btn" onClick={checkFit}><Ruler size={12} /> Check fit</button>}
          </li>
        )}
      </ul>
      {confirming && (
        <div className="blocker-banner-actions">
          <button type="button" className="btn" disabled={busy} data-testid="eco-submit-confirm-anyway-btn" onClick={onSubmit}>
            <Send size={12} /> Submit anyway
          </button>
          <button type="button" className="btn" onClick={onCancel}>Cancel</button>
        </div>
      )}
      {newPlan && (
        <InspectionPlanDrawer part={eco.part_id} revision={eco.to_rev} ecoId={eco.eco_id} files={files} onClose={() => setNewPlan(false)} />
      )}
    </div>
  );
}
