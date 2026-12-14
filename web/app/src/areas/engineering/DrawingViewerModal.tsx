import { useEffect, useMemo, useRef, useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import {
  ChevronLeft,
  ChevronRight,
  Crosshair,
  Download,
  MousePointerClick,
  Plus,
  Trash2,
  ZoomIn,
  ZoomOut,
} from "lucide-react";
import { bomcadApi } from "../../api/client";
import { DrawerModal } from "../../components/DrawerModal";
import { formatPdmState } from "../../lib/enumLabels";
import { useAppState, useCapabilities } from "../../state/AppStateContext";
import type { DrawingBalloonDto, QualityPlanDto, TenantFileMeta } from "../../types/domain";

function formatRevDisplay(rev?: string | null): string {
  const cleaned = (rev ?? "").trim();
  return cleaned ? `Rev ${cleaned}` : "—";
}

export interface DrawingViewerModalProps {
  file: TenantFileMeta | null;
  onClose: () => void;
}

export function DrawingViewerModal({ file, onClose }: DrawingViewerModalProps) {
  const queryClient = useQueryClient();
  const { activeTenant, activeTenantObj, liveAuthenticated, pushToast, reportApiError } =
    useAppState();
  const caps = useCapabilities();
  const canEditBalloons = caps.can_edit_engineering_master || caps.can_manage_quality;
  const activeCompany = activeTenantObj?.companies?.[0] ?? "US01";

  const [pdfBlobUrl, setPdfBlobUrl] = useState<string | null>(null);
  const [loadingPdf, setLoadingPdf] = useState(false);
  const [pdfError, setPdfError] = useState<string | null>(null);

  const [page, setPage] = useState(1);
  const [zoomPct, setZoomPct] = useState(100);
  const [placeMode, setPlaceMode] = useState(true);

  // Pending balloon placement / editor state
  const [selectedBalloonId, setSelectedBalloonId] = useState<string | null>(null);
  const [draftX, setDraftX] = useState<number | null>(null);
  const [draftY, setDraftY] = useState<number | null>(null);
  const [draftBalloonNo, setDraftBalloonNo] = useState<string>("");
  const [draftLabel, setDraftLabel] = useState<string>("");
  const [draftPlanId, setDraftPlanId] = useState<string>("");
  const [draftCharId, setDraftCharId] = useState<string>("");
  const [savingBalloon, setSavingBalloon] = useState(false);
  const [deletingId, setDeletingId] = useState<string | null>(null);

  const canvasRef = useRef<HTMLDivElement | null>(null);

  const balloonsQuery = useQuery({
    queryKey: ["drawing-balloons", activeTenant, file?.file_id],
    queryFn: () => bomcadApi.listDrawingBalloons(activeTenant, file!.file_id, activeCompany),
    enabled: Boolean(file) && liveAuthenticated,
    retry: false,
  });

  const plansQuery = useQuery({
    queryKey: ["quality-plans", activeTenant],
    queryFn: () => bomcadApi.listQualityPlans(activeTenant, { company: activeCompany }),
    enabled: Boolean(file) && liveAuthenticated,
    retry: false,
  });

  const balloons: DrawingBalloonDto[] = balloonsQuery.data?.balloons ?? [];
  const plans: QualityPlanDto[] = plansQuery.data?.plans ?? [];
  const pageBalloons = useMemo(
    () => balloons.filter((b) => (b.page || 1) === page).sort((a, b) => a.balloon_no - b.balloon_no),
    [balloons, page],
  );
  const selectedPlan = plans.find((p) => p.plan_id === draftPlanId) ?? null;

  // Fetch authenticated PDF binary into a scoped Blob URL
  useEffect(() => {
    if (!file || !liveAuthenticated) {
      setPdfBlobUrl(null);
      return;
    }
    let cancelled = false;
    let createdUrl: string | null = null;
    setLoadingPdf(true);
    setPdfError(null);
    setPage(1);
    setZoomPct(100);
    setDraftX(null);
    setDraftY(null);
    setSelectedBalloonId(null);

    void (async () => {
      try {
        const buf = await bomcadApi.fetchBinary(
          bomcadApi.getTenantFileUrl(activeTenant, file.file_id),
        );
        if (cancelled) return;
        const blob = new Blob([buf], { type: "application/pdf" });
        createdUrl = URL.createObjectURL(blob);
        setPdfBlobUrl(createdUrl);
      } catch (err) {
        if (!cancelled) {
          setPdfError("Could not load this PDF drawing. Check that the file is a valid PDF.");
          reportApiError(`Load drawing ${file.filename}`, err);
        }
      } finally {
        if (!cancelled) setLoadingPdf(false);
      }
    })();

    return () => {
      cancelled = true;
      if (createdUrl) URL.revokeObjectURL(createdUrl);
    };
  }, [activeTenant, file, liveAuthenticated, reportApiError]);

  const nextBalloonNumber = useMemo(() => {
    const maxNo = balloons.reduce((max, b) => Math.max(max, b.balloon_no || 0), 0);
    return maxNo + 1;
  }, [balloons]);

  const handleCanvasClick = (e: React.MouseEvent<HTMLDivElement>) => {
    if (!placeMode || !canEditBalloons || !canvasRef.current) return;
    const rect = canvasRef.current.getBoundingClientRect();
    if (rect.width <= 0 || rect.height <= 0) return;
    const xPct = Math.max(0, Math.min(100, ((e.clientX - rect.left) / rect.width) * 100));
    const yPct = Math.max(0, Math.min(100, ((e.clientY - rect.top) / rect.height) * 100));
    setSelectedBalloonId(null);
    setDraftX(Number(xPct.toFixed(2)));
    setDraftY(Number(yPct.toFixed(2)));
    setDraftBalloonNo(String(nextBalloonNumber));
    if (!draftLabel) {
      setDraftLabel(`Dim #${nextBalloonNumber}`);
    }
  };

  const handleSaveBalloon = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!file || !canEditBalloons) return;
    const x = draftX ?? 50;
    const y = draftY ?? 50;
    const label = draftLabel.trim();
    if (!label) {
      pushToast({ tone: "warn", title: "Enter a callout label for this inspection balloon" });
      return;
    }
    setSavingBalloon(true);
    try {
      const parsedNo = Number(draftBalloonNo);
      await bomcadApi.upsertDrawingBalloon(activeTenant, file.file_id, {
        company: activeCompany,
        id: selectedBalloonId || undefined,
        balloon_no: Number.isFinite(parsedNo) && parsedNo > 0 ? Math.round(parsedNo) : undefined,
        page,
        x_pct: x,
        y_pct: y,
        label,
        plan_id: draftPlanId || undefined,
        characteristic_id: draftCharId || undefined,
      });
      await queryClient.invalidateQueries({
        queryKey: ["drawing-balloons", activeTenant, file.file_id],
      });
      pushToast({
        tone: "ok",
        title: selectedBalloonId ? "Updated drawing balloon" : `Placed Balloon #${draftBalloonNo || nextBalloonNumber}`,
        detail: `${label} at (${x.toFixed(1)}%, ${y.toFixed(1)}%) on page ${page}.`,
      });
      setSelectedBalloonId(null);
      setDraftX(null);
      setDraftY(null);
      setDraftLabel("");
      setDraftBalloonNo("");
      setDraftCharId("");
    } catch (err) {
      reportApiError("Save drawing balloon", err);
    } finally {
      setSavingBalloon(false);
    }
  };

  const handleDeleteBalloon = async (balloon: DrawingBalloonDto) => {
    if (!file || !canEditBalloons) return;
    setDeletingId(balloon.id);
    try {
      await bomcadApi.deleteDrawingBalloon(activeTenant, file.file_id, balloon.id, activeCompany);
      await queryClient.invalidateQueries({
        queryKey: ["drawing-balloons", activeTenant, file.file_id],
      });
      if (selectedBalloonId === balloon.id) {
        setSelectedBalloonId(null);
        setDraftX(null);
        setDraftY(null);
      }
      pushToast({ tone: "ok", title: `Removed Balloon #${balloon.balloon_no}` });
    } catch (err) {
      reportApiError("Delete drawing balloon", err);
    } finally {
      setDeletingId(null);
    }
  };

  const selectExistingBalloon = (b: DrawingBalloonDto) => {
    setPage(b.page || 1);
    setSelectedBalloonId(b.id);
    setDraftX(b.x_pct);
    setDraftY(b.y_pct);
    setDraftBalloonNo(String(b.balloon_no));
    setDraftLabel(b.label);
    setDraftPlanId(b.plan_id ?? "");
    setDraftCharId(b.characteristic_id ?? "");
  };

  return (
    <DrawerModal
      open={Boolean(file)}
      onClose={onClose}
      title={file ? `2D Drawing & Inspection Balloons · ${file.filename}` : "2D Drawing Viewer"}
      subtitle={
        file
          ? `${file.doc_number ? `Doc ${file.doc_number} · ` : ""}${formatRevDisplay(file.revision)} · ${formatPdmState(file.pdm_state)}`
          : undefined
      }
      variant="modal"
      width="xl"
      testId="drawing-viewer-modal"
      footer={
        <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", width: "100%" }}>
          <span className="mono" style={{ fontSize: "var(--text-xs)", color: "var(--text-secondary)" }}>
            {balloons.length} persisted balloon(s) — import into AS9102 Inspection Plans in Quality &amp; Certs
          </span>
          <div style={{ display: "flex", gap: 8 }}>
            {pdfBlobUrl && file && (
              <a className="btn" href={pdfBlobUrl} download={file.filename}>
                <Download size={13} />
                <span>Download PDF</span>
              </a>
            )}
            <button type="button" className="btn btn-primary" onClick={onClose}>
              Done
            </button>
          </div>
        </div>
      }
    >
      <div style={{ display: "flex", flexDirection: "column", gap: 12 }}>
        {/* Viewer Toolbar */}
        <div
          style={{
            display: "flex",
            justifyContent: "space-between",
            alignItems: "center",
            flexWrap: "wrap",
            gap: 8,
            padding: "6px 10px",
            borderRadius: "var(--radius-sm)",
            border: "1px solid var(--border-hairline)",
            background: "var(--bg-panel)",
          }}
        >
          <div style={{ display: "flex", alignItems: "center", gap: 6 }}>
            <button
              type="button"
              className="btn"
              style={{ padding: "3px 7px" }}
              disabled={page <= 1}
              onClick={() => setPage((p) => Math.max(1, p - 1))}
              aria-label="Previous page"
            >
              <ChevronLeft size={13} />
            </button>
            <span className="mono" style={{ fontSize: "var(--text-xs)" }}>
              Page {page}
            </span>
            <button
              type="button"
              className="btn"
              style={{ padding: "3px 7px" }}
              onClick={() => setPage((p) => p + 1)}
              aria-label="Next page"
            >
              <ChevronRight size={13} />
            </button>

            <span style={{ width: 1, height: 18, background: "var(--border-hairline)", margin: "0 4px" }} />

            <button
              type="button"
              className="btn"
              style={{ padding: "3px 7px" }}
              disabled={zoomPct <= 75}
              onClick={() => setZoomPct((z) => Math.max(75, z - 25))}
              aria-label="Zoom out"
            >
              <ZoomOut size={13} />
            </button>
            <span className="mono" style={{ fontSize: "var(--text-xs)", minWidth: 38, textAlign: "center" }}>
              {zoomPct}%
            </span>
            <button
              type="button"
              className="btn"
              style={{ padding: "3px 7px" }}
              disabled={zoomPct >= 175}
              onClick={() => setZoomPct((z) => Math.min(175, z + 25))}
              aria-label="Zoom in"
            >
              <ZoomIn size={13} />
            </button>
          </div>

          <div className="segmented" role="group" aria-label="Drawing interaction mode">
            <button
              type="button"
              className={placeMode ? "active" : ""}
              onClick={() => setPlaceMode(true)}
              data-testid="drawing-place-balloon-mode-btn"
            >
              <Crosshair size={12} />
              <span>Place Balloons</span>
            </button>
            <button
              type="button"
              className={!placeMode ? "active" : ""}
              onClick={() => setPlaceMode(false)}
            >
              <MousePointerClick size={12} />
              <span>Scroll PDF</span>
            </button>
          </div>
        </div>

        {/* Split Layout: PDF + Balloon Overlay on Left, Balloon Register on Right */}
        <div
          style={{
            display: "grid",
            gridTemplateColumns: "minmax(340px, 1.45fr) minmax(240px, 1fr)",
            gap: 14,
            alignItems: "start",
          }}
        >
          {/* Left: PDF Canvas + Interactive Click-to-Place Overlay */}
          <div
            style={{
              border: "1px solid var(--border-strong)",
              borderRadius: "var(--radius-sm)",
              overflow: "auto",
              height: 460,
              background: "var(--bg-elevated)",
              position: "relative",
            }}
          >
            {loadingPdf ? (
              <div
                style={{
                  height: "100%",
                  display: "flex",
                  alignItems: "center",
                  justifyContent: "center",
                  fontSize: "var(--text-sm)",
                  color: "var(--text-secondary)",
                }}
              >
                Loading authenticated PDF drawing…
              </div>
            ) : pdfError ? (
              <div style={{ padding: 16 }}>
                <div className="banner banner-error">{pdfError}</div>
              </div>
            ) : (
              <div
                ref={canvasRef}
                data-testid="drawing-balloon-canvas"
                onClick={handleCanvasClick}
                style={{
                  position: "relative",
                  width: `${zoomPct}%`,
                  minWidth: "100%",
                  height: Math.round(456 * (zoomPct / 100)),
                  cursor: placeMode ? "crosshair" : "default",
                }}
              >
                {pdfBlobUrl && (
                  <iframe
                    key={`${pdfBlobUrl}#page=${page}`}
                    src={`${pdfBlobUrl}#page=${page}&toolbar=0&navpanes=0`}
                    title={file?.filename ?? "Drawing PDF"}
                    style={{
                      width: "100%",
                      height: "100%",
                      border: "none",
                      display: "block",
                      pointerEvents: placeMode ? "none" : "auto",
                    }}
                  />
                )}

                {/* Transparent click catcher when in Place Balloon mode */}
                {placeMode && (
                  <div
                    style={{
                      position: "absolute",
                      inset: 0,
                      zIndex: 5,
                      background: "transparent",
                    }}
                  />
                )}

                {/* Rendered Persisted Balloons on Current Page */}
                {pageBalloons.map((b) => {
                  const isSel = selectedBalloonId === b.id;
                  return (
                    <button
                      key={b.id}
                      type="button"
                      data-testid={`drawing-balloon-pin-${b.balloon_no}`}
                      title={`#${b.balloon_no}: ${b.label}`}
                      onClick={(ev) => {
                        ev.stopPropagation();
                        selectExistingBalloon(b);
                      }}
                      style={{
                        position: "absolute",
                        left: `${b.x_pct}%`,
                        top: `${b.y_pct}%`,
                        transform: "translate(-50%, -50%)",
                        zIndex: 12,
                        width: 24,
                        height: 24,
                        borderRadius: "50%",
                        border: `2px solid ${isSel ? "#FFB224" : "#FFFFFF"}`,
                        background: isSel ? "#D97706" : "#007A76",
                        color: "#FFFFFF",
                        fontSize: 11,
                        fontWeight: 700,
                        fontFamily: "var(--font-mono)",
                        display: "flex",
                        alignItems: "center",
                        justifyContent: "center",
                        cursor: "pointer",
                        boxShadow: "0 2px 6px rgba(0,0,0,0.35)",
                        padding: 0,
                      }}
                    >
                      {b.balloon_no}
                    </button>
                  );
                })}

                {/* Pending Draft Pin */}
                {draftX !== null && draftY !== null && !selectedBalloonId && (
                  <div
                    style={{
                      position: "absolute",
                      left: `${draftX}%`,
                      top: `${draftY}%`,
                      transform: "translate(-50%, -50%)",
                      zIndex: 14,
                      width: 24,
                      height: 24,
                      borderRadius: "50%",
                      border: "2px dashed #FFFFFF",
                      background: "#E5484D",
                      color: "#FFFFFF",
                      fontSize: 11,
                      fontWeight: 700,
                      fontFamily: "var(--font-mono)",
                      display: "flex",
                      alignItems: "center",
                      justifyContent: "center",
                      pointerEvents: "none",
                      boxShadow: "0 2px 6px rgba(0,0,0,0.35)",
                    }}
                  >
                    {draftBalloonNo || nextBalloonNumber}
                  </div>
                )}
              </div>
            )}
          </div>

          {/* Right: Balloon Form & Persisted Callouts List */}
          <div style={{ display: "flex", flexDirection: "column", gap: 10 }}>
            <form
              onSubmit={(e) => void handleSaveBalloon(e)}
              data-testid="drawing-balloon-form"
              style={{
                border: "1px solid var(--border-hairline)",
                borderRadius: "var(--radius-sm)",
                padding: 10,
                background: "var(--bg-panel)",
                display: "flex",
                flexDirection: "column",
                gap: 8,
              }}
            >
              <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center" }}>
                <strong style={{ fontSize: "var(--text-xs)" }}>
                  {selectedBalloonId ? `Edit Balloon #${draftBalloonNo}` : "Place / Add Inspection Balloon"}
                </strong>
                {draftX !== null && draftY !== null && (
                  <span className="mono" style={{ fontSize: "var(--text-xs)", color: "var(--accent)" }}>
                    ({draftX.toFixed(1)}%, {draftY.toFixed(1)}%)
                  </span>
                )}
              </div>

              <div style={{ display: "grid", gridTemplateColumns: "68px 1fr", gap: 6 }}>
                <label className="form-field">
                  <span>#</span>
                  <input
                    type="number"
                    min={1}
                    className="input mono num"
                    placeholder={String(nextBalloonNumber)}
                    value={draftBalloonNo}
                    onChange={(e) => setDraftBalloonNo(e.target.value)}
                    data-testid="balloon-no-input"
                  />
                </label>
                <label className="form-field">
                  <span>Dimension / Callout Label</span>
                  <input
                    className="input"
                    required
                    placeholder="e.g. Ø25.00 ±0.025 Main Bore"
                    value={draftLabel}
                    onChange={(e) => setDraftLabel(e.target.value)}
                    data-testid="balloon-label-input"
                  />
                </label>
              </div>

              <div style={{ display: "grid", gridTemplateColumns: "1fr 1fr", gap: 6 }}>
                <label className="form-field">
                  <span>Inspection Plan (opt.)</span>
                  <select
                    className="select mono"
                    value={draftPlanId}
                    onChange={(e) => {
                      setDraftPlanId(e.target.value);
                      setDraftCharId("");
                    }}
                  >
                    <option value="">None</option>
                    {plans.map((p) => (
                      <option key={p.plan_id} value={p.plan_id}>
                        {p.plan_id}
                      </option>
                    ))}
                  </select>
                </label>
                <label className="form-field">
                  <span>Characteristic (opt.)</span>
                  {selectedPlan && selectedPlan.characteristics.length > 0 ? (
                    <select
                      className="select mono"
                      value={draftCharId}
                      onChange={(e) => {
                        setDraftCharId(e.target.value);
                        const ch = selectedPlan.characteristics.find((c) => c.id === e.target.value);
                        if (ch && !draftLabel) {
                          setDraftLabel(`${ch.label} (${ch.nominal_mm} +${ch.tol_plus_mm}/-${ch.tol_minus_mm})`);
                        }
                      }}
                    >
                      <option value="">Select…</option>
                      {selectedPlan.characteristics.map((c) => (
                        <option key={c.id} value={c.id}>
                          {c.id} · {c.label}
                        </option>
                      ))}
                    </select>
                  ) : (
                    <input
                      className="input mono"
                      placeholder="e.g. B1"
                      value={draftCharId}
                      onChange={(e) => setDraftCharId(e.target.value)}
                    />
                  )}
                </label>
              </div>

              <div style={{ display: "flex", justifyContent: "flex-end", gap: 6 }}>
                {(selectedBalloonId || draftX !== null) && (
                  <button
                    type="button"
                    className="btn"
                    style={{ padding: "3px 8px", fontSize: "var(--text-xs)" }}
                    onClick={() => {
                      setSelectedBalloonId(null);
                      setDraftX(null);
                      setDraftY(null);
                      setDraftLabel("");
                      setDraftBalloonNo("");
                    }}
                  >
                    Clear
                  </button>
                )}
                <button
                  type="submit"
                  className="btn btn-primary"
                  style={{ padding: "4px 10px", fontSize: "var(--text-xs)" }}
                  disabled={!canEditBalloons || savingBalloon || !draftLabel.trim()}
                  data-testid="balloon-save-btn"
                >
                  <Plus size={12} />
                  <span>{savingBalloon ? "Saving…" : selectedBalloonId ? "Update Balloon" : "Save Balloon"}</span>
                </button>
              </div>
            </form>

            {/* Persisted Balloon Table */}
            <div
              style={{
                border: "1px solid var(--border-hairline)",
                borderRadius: "var(--radius-sm)",
                maxHeight: 230,
                overflowY: "auto",
              }}
            >
              {balloons.length === 0 ? (
                <div style={{ padding: 12, fontSize: "var(--text-xs)", color: "var(--text-secondary)" }}>
                  Click anywhere on the drawing canvas to place your first numbered inspection balloon.
                </div>
              ) : (
                <table className="data-table">
                  <thead>
                    <tr>
                      <th>#</th>
                      <th>Callout</th>
                      <th>Pg</th>
                      <th className="align-right"></th>
                    </tr>
                  </thead>
                  <tbody>
                    {balloons
                      .slice()
                      .sort((a, b) => a.balloon_no - b.balloon_no)
                      .map((b) => (
                        <tr
                          key={b.id}
                          onClick={() => selectExistingBalloon(b)}
                          style={{
                            cursor: "pointer",
                            background: selectedBalloonId === b.id ? "var(--bg-selection)" : undefined,
                          }}
                          data-testid={`balloon-row-${b.balloon_no}`}
                        >
                          <td className="mono" style={{ fontWeight: 700 }}>#{b.balloon_no}</td>
                          <td>
                            <div style={{ fontSize: "var(--text-xs)", fontWeight: 600 }}>{b.label}</div>
                            {(b.plan_id || b.characteristic_id) && (
                              <div className="mono" style={{ fontSize: 10, color: "var(--text-muted)" }}>
                                {[b.plan_id, b.characteristic_id].filter(Boolean).join(" · ")}
                              </div>
                            )}
                          </td>
                          <td className="mono">{b.page}</td>
                          <td className="align-right" onClick={(e) => e.stopPropagation()}>
                            {canEditBalloons && (
                              <button
                                type="button"
                                className="btn-icon btn-ghost"
                                style={{ color: "var(--status-red)", padding: 2 }}
                                disabled={deletingId === b.id}
                                aria-label={`Delete balloon ${b.balloon_no}`}
                                onClick={() => void handleDeleteBalloon(b)}
                                data-testid={`balloon-delete-btn-${b.balloon_no}`}
                              >
                                <Trash2 size={12} />
                              </button>
                            )}
                          </td>
                        </tr>
                      ))}
                  </tbody>
                </table>
              )}
            </div>
          </div>
        </div>
      </div>
    </DrawerModal>
  );
}
