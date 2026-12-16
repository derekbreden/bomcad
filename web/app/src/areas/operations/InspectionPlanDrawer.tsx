import { useMemo, useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { ClipboardCheck, Plus, Trash2 } from "lucide-react";
import { bomcadApi, formatApiError } from "../../api/client";
import { DrawerModal } from "../../components/DrawerModal";
import { countOf } from "../../lib/format";
import { useAppState } from "../../state/AppStateContext";
import type { QualityCharacteristicDto, TenantFileMeta } from "../../types/domain";

export function InspectionPlanDrawer({ part, revision, files: liveTenantFiles, ecoId, onClose }: {
  part: string;
  revision: string;
  files: TenantFileMeta[];
  ecoId?: string;
  onClose: () => void;
}) {
  const { activeTenant, activeTenantObj, liveAuthenticated, isLiveServerConnected, pushToast } = useAppState();
  const activeCompany = activeTenantObj?.companies?.[0] ?? "US01";
  const queryClient = useQueryClient();
  const [planIdInput, setPlanIdInput] = useState("");
  const [planPartId, setPlanPartId] = useState(part);
  const [planRevision, setPlanRevision] = useState(revision);
  const [planStage, setPlanStage] = useState("final");
  const [planImportDrawingFileId, setPlanImportDrawingFileId] = useState("");
  const [planChars, setPlanChars] = useState<QualityCharacteristicDto[]>([]);
  const [submittingPlan, setSubmittingPlan] = useState(false);
  const [planError, setPlanError] = useState("");
  const pdfDrawingFiles = useMemo<TenantFileMeta[]>(
    () =>
      liveTenantFiles.filter((f) => {
        const isPdf =
          f.filename.toLowerCase().endsWith(".pdf") ||
          (f.mime_type || "").toLowerCase().includes("pdf");
        if (!isPdf) return false;
        const kind = (f.linked_entity_kind ?? "").toLowerCase();
        if (ecoId && (f.linked_entity_id !== part || f.revision !== revision)) return false;
        return kind === "item" || kind === "part" || kind === "drawing";
      }),
    [liveTenantFiles, ecoId, part, revision],
  );
  const selectedDrawingBalloonsQuery = useQuery({
    queryKey: ["drawing-balloons", activeTenant, planImportDrawingFileId],
    queryFn: () =>
      bomcadApi.listDrawingBalloons(activeTenant, planImportDrawingFileId, activeCompany),
    enabled: liveAuthenticated && Boolean(planImportDrawingFileId),
    retry: false,
  });
  const handleCreatePlan = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!planIdInput.trim() || !planPartId.trim() || (planChars.length === 0 && !planImportDrawingFileId)) {
      setPlanError("Enter a plan ID and part ID, then choose a drawing or add a feature.");
      return;
    }
    if (!isLiveServerConnected) {
      pushToast({ tone: "info", title: `Preview inspection plan ${planIdInput} staged` });
      onClose();
      return;
    }
    setPlanError("");
    setSubmittingPlan(true);
    try {
      const res = await bomcadApi.createQualityPlan(activeTenant, {
        company: activeCompany,
        plan_id: planIdInput.trim(),
        part_id: planPartId.trim(),
        revision: planRevision.trim() || "A",
        stage: planStage,
        import_from_drawing_file_id: planImportDrawingFileId || undefined,
        characteristics: planChars
          .filter((c) => c.id.trim() && c.label.trim())
          .map((c) => ({
            id: c.id.trim(),
            label: c.label.trim(),
            nominal_mm: String(c.nominal_mm),
            tol_plus_mm: String(c.tol_plus_mm),
            tol_minus_mm: String(c.tol_minus_mm),
          })),
      });
      await Promise.all([
        queryClient.invalidateQueries({ queryKey: ["quality-plans", activeTenant] }),
        queryClient.invalidateQueries({ queryKey: ["quality-inspections", activeTenant] }),
        queryClient.invalidateQueries({ queryKey: ["ecm-eco-detail", activeTenant] }),
      ]);
      const totalChars = res.plan?.characteristics?.length ?? planChars.length;
      pushToast({
        tone: "ok",
        title: `Created inspection plan ${planIdInput.trim()}`,
        detail: `${planPartId.trim()} Rev ${planRevision} · ${countOf(totalChars, "characteristic")}`,
      });
      onClose();
    } catch (err) {
      setPlanError(formatApiError(err).message);
    } finally {
      setSubmittingPlan(false);
    }
  };

  return (
    <DrawerModal
      open
      onClose={onClose}
      title="New inspection plan"
      subtitle={ecoId}
      width="lg"
      testId="quality-plan-drawer"
      footer={
        <div style={{ display: "flex", gap: 8, justifyContent: "flex-end" }}>
          <button type="button" className="btn" onClick={onClose}>
            Cancel
          </button>
          <button
            type="submit"
            form="quality-plan-form"
            className="btn btn-primary"
            disabled={submittingPlan}
          >
            <ClipboardCheck size={13} />
            <span>{submittingPlan ? "Creating…" : "Create Inspection Plan"}</span>
          </button>
        </div>
      }
    >
      <form id="quality-plan-form" onSubmit={(e) => void handleCreatePlan(e)} className="form-grid">
        {planError && <div role="alert" className="banner banner-error" style={{ gridColumn: "1 / -1" }}>{planError}</div>}
        <div className="field">
          <label htmlFor="plan-id">Plan ID</label>
          <input
            id="plan-id"
            className="input mono"
            required
            value={planIdInput}
            onChange={(e) => setPlanIdInput(e.target.value)}
          />
        </div>
        <div className="field">
          <label htmlFor="plan-part">Part ID</label>
          <input
            id="plan-part" readOnly={Boolean(ecoId)}
            className="input mono"
            required
            value={planPartId}
            onChange={(e) => {
              setPlanPartId(e.target.value);
              setPlanImportDrawingFileId("");
            }}
            placeholder="e.g. PRT-MNT-401"
          />
        </div>
        <div className="field">
          <label htmlFor="plan-rev">Revision</label>
          <input
            id="plan-rev" readOnly={Boolean(ecoId)}
            className="input mono"
            required
            value={planRevision}
            onChange={(e) => {
              setPlanRevision(e.target.value);
              setPlanImportDrawingFileId("");
            }}
          />
        </div>
        <div className="field">
          <label htmlFor="plan-stage">Inspection Stage</label>
          <select
            id="plan-stage"
            className="input"
            value={planStage}
            onChange={(e) => setPlanStage(e.target.value)}
          >
            <option value="receiving">Receiving</option>
            <option value="in_process">In-Process</option>
            <option value="final">Final / FAI</option>
          </select>
        </div>

        <div className="field" style={{ gridColumn: "1 / -1" }}>
          <label htmlFor="plan-import-drawing">Import Balloons from Drawing (optional)</label>
          <select
            id="plan-import-drawing"
            className="input mono"
            value={planImportDrawingFileId}
            onChange={(e) => {
              const fid = e.target.value;
              setPlanImportDrawingFileId(fid);
              const fileMeta = pdfDrawingFiles.find((f) => f.file_id === fid);
              if (fileMeta?.linked_entity_id) setPlanPartId(fileMeta.linked_entity_id);
              if (fileMeta?.revision) setPlanRevision(fileMeta.revision);
            }}
            data-testid="plan-import-drawing-select"
          >
            <option value="">None — enter characteristics manually</option>
            {pdfDrawingFiles.map((f) => (
              <option key={f.file_id} value={f.file_id}>
                {f.doc_number ? `${f.doc_number} · ` : ""}
                {f.filename}
                {f.revision ? ` (Rev ${f.revision})` : ""}
                {f.linked_entity_id ? ` — ${f.linked_entity_id}` : ""}
              </option>
            ))}
          </select>
          {planImportDrawingFileId && (
            <div style={{ fontSize: "var(--text-xs)", color: "var(--accent-ink)", marginTop: 4 }}>
              {selectedDrawingBalloonsQuery.isLoading
                ? "Reading the drawing's balloons…"
                : selectedDrawingBalloonsQuery.isError
                  ? "Couldn’t read this drawing."
                  : countOf(selectedDrawingBalloonsQuery.data?.balloons?.length ?? 0, "drawing balloon")}
            </div>
          )}
        </div>

        <div style={{ gridColumn: "1 / -1", display: "flex", flexDirection: "column", gap: 8 }}>
          <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center" }}>
            <strong style={{ fontSize: "var(--text-sm)" }}>Drawing Characteristics (mm)</strong>
            <button
              type="button"
              className="btn"
              onClick={() =>
                setPlanChars((prev) => [
                  ...prev,
                  {
                    id: `B${prev.length + 1}`,
                    label: "",
                    nominal_mm: "",
                    tol_plus_mm: "",
                    tol_minus_mm: "",
                  },
                ])
              }
            >
              <Plus size={12} />
              <span>Add Characteristic</span>
            </button>
          </div>
          {planChars.map((ch, idx) => (
            <div
              key={`char-${idx}`}
              style={{ display: "grid", gridTemplateColumns: "repeat(auto-fit, minmax(110px, 1fr))", gap: 6, alignItems: "center" }}
            >
              <input
                className="input mono"
                value={ch.id}
                onChange={(e) =>
                  setPlanChars((prev) => prev.map((r, i) => (i === idx ? { ...r, id: e.target.value } : r)))
                }
                required placeholder="Balloon ID"
                aria-label="Balloon ID"
              />
              <input
                className="input"
                value={ch.label}
                onChange={(e) =>
                  setPlanChars((prev) => prev.map((r, i) => (i === idx ? { ...r, label: e.target.value } : r)))
                }
                required placeholder="Characteristic label"
                aria-label="Characteristic label"
              />
              <input
                className="input mono num"
                value={String(ch.nominal_mm)}
                onChange={(e) =>
                  setPlanChars((prev) => prev.map((r, i) => (i === idx ? { ...r, nominal_mm: e.target.value } : r)))
                }
                required placeholder="Nominal mm"
                aria-label="Nominal mm"
                title="Nominal (mm)"
              />
              <input
                className="input mono num"
                value={String(ch.tol_plus_mm)}
                onChange={(e) =>
                  setPlanChars((prev) => prev.map((r, i) => (i === idx ? { ...r, tol_plus_mm: e.target.value } : r)))
                }
                required placeholder="Plus tolerance mm"
                aria-label="Plus tolerance mm"
                title="+Tol (mm)"
              />
              <input
                className="input mono num"
                value={String(ch.tol_minus_mm)}
                onChange={(e) =>
                  setPlanChars((prev) => prev.map((r, i) => (i === idx ? { ...r, tol_minus_mm: e.target.value } : r)))
                }
                required placeholder="Minus tolerance mm"
                aria-label="Minus tolerance mm"
                title="-Tol (mm)"
              />
              <button
                type="button"
                className="btn-icon"
                aria-label="Remove characteristic"
                onClick={() => setPlanChars((prev) => prev.filter((_, i) => i !== idx))}
              >
                <Trash2 size={13} />
              </button>
            </div>
          ))}
        </div>
      </form>
    </DrawerModal>
  );
}
