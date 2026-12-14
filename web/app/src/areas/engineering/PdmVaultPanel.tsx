import { useMemo, useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import {
  Box,
  CheckCircle2,
  Download,
  Eye,
  FileText,
  GitBranch,
  History,
  Lock,
  LockOpen,
  Send,
  Upload,
} from "lucide-react";
import { bomcadApi } from "../../api/client";
import {
  isLocalDirectCadFormat,
  requiresServerCadConversion,
} from "../../components/BomcadViewer3D";
import { DrawerModal } from "../../components/DrawerModal";
import { arrayBufferToBase64 } from "../../lib/format";
import { useAppState } from "../../state/AppStateContext";
import type { PdmLifecycleState, TenantFileMeta } from "../../types/domain";
import { DrawingViewerModal } from "./DrawingViewerModal";

function isCadModelFilename(filename: string): boolean {
  return isLocalDirectCadFormat(filename) || requiresServerCadConversion(filename);
}

function isPdfFile(f: TenantFileMeta): boolean {
  return (
    f.filename.toLowerCase().endsWith(".pdf") ||
    (f.mime_type || "").toLowerCase().includes("pdf")
  );
}

function formatPdmState(state?: string | null): { label: string; badgeClass: string; norm: string } {
  const k = (state ?? "in_work").trim().toLowerCase();
  if (k === "released") return { label: "Released", badgeClass: "badge-green", norm: "released" };
  if (k === "pending_approval" || k === "in_review" || k === "under_review") {
    return { label: "In Review", badgeClass: "badge-blue", norm: "pending_approval" };
  }
  if (k === "obsolete") return { label: "Obsolete", badgeClass: "badge-neutral", norm: "obsolete" };
  return { label: "In Work", badgeClass: "badge-amber", norm: "in_work" };
}

export interface PdmVaultPanelProps {
  files: TenantFileMeta[];
  selectedPartId: string;
  active3dFileId: string | null;
  onLoad3dFile: (file: TenantFileMeta) => void;
  onDownloadFile: (file: TenantFileMeta) => void;
  downloadingFileId: string | null;
}

export function PdmVaultPanel({
  files,
  selectedPartId,
  active3dFileId,
  onLoad3dFile,
  onDownloadFile,
  downloadingFileId,
}: PdmVaultPanelProps) {
  const queryClient = useQueryClient();
  const { activeTenant, activeTenantObj, liveAuthenticated, inspect, pushToast, reportApiError } =
    useAppState();
  const activeCompany = activeTenantObj?.companies?.[0] ?? "US01";

  const [stateFilter, setStateFilter] = useState<string>("all");
  const [partFilterOnly, setPartFilterOnly] = useState(false);
  const [busyFileId, setBusyFileId] = useState<string | null>(null);

  // Upload to PDM modal
  const [uploadOpen, setUploadOpen] = useState(false);
  const [uploadFileObj, setUploadFileObj] = useState<File | null>(null);
  const [uploadDocNumber, setUploadDocNumber] = useState("");
  const [uploadRevision, setUploadRevision] = useState("A");
  const [uploadPdmState, setUploadPdmState] = useState<PdmLifecycleState>("in_work");
  const [uploadEntityKind, setUploadEntityKind] = useState("drawing");
  const [uploadLinkedId, setUploadLinkedId] = useState("");
  const [uploading, setUploading] = useState(false);

  // Check-In modal
  const [checkinTarget, setCheckinTarget] = useState<TenantFileMeta | null>(null);
  const [checkinIncrementRev, setCheckinIncrementRev] = useState(true);
  const [checkinExplicitRev, setCheckinExplicitRev] = useState("");
  const [checkinDocNumber, setCheckinDocNumber] = useState("");
  const [checkinEcoId, setCheckinEcoId] = useState("");
  const [checkinNote, setCheckinNote] = useState("");
  const [checkinNewFile, setCheckinNewFile] = useState<File | null>(null);

  // History modal
  const [historyFile, setHistoryFile] = useState<TenantFileMeta | null>(null);

  // 2D PDF Drawing & Balloon Viewer modal
  const [viewerPdfFile, setViewerPdfFile] = useState<TenantFileMeta | null>(null);

  const historyQuery = useQuery({
    queryKey: ["file-history", activeTenant, historyFile?.file_id],
    queryFn: () => bomcadApi.getFileHistory(activeTenant, historyFile!.file_id, activeCompany),
    enabled: Boolean(historyFile) && liveAuthenticated,
    retry: false,
  });

  const filteredFiles = useMemo(() => {
    return files.filter((f) => {
      if (partFilterOnly && selectedPartId && f.linked_entity_id !== selectedPartId) {
        return false;
      }
      if (stateFilter !== "all") {
        const st = formatPdmState(f.pdm_state).norm;
        if (st !== stateFilter) return false;
      }
      return true;
    });
  }, [files, partFilterOnly, selectedPartId, stateFilter]);

  const refreshFiles = async () => {
    await queryClient.invalidateQueries({ queryKey: ["tenant-files", activeTenant] });
  };

  const handleCheckout = async (file: TenantFileMeta) => {
    setBusyFileId(file.file_id);
    try {
      const res = await bomcadApi.checkoutFile(activeTenant, file.file_id, { company: activeCompany });
      await refreshFiles();
      pushToast({
        tone: "ok",
        title: `Checked out ${file.filename}`,
        detail: res.file.checked_out_by
          ? `Locked for editing by ${res.file.checked_out_by}.`
          : "File locked for revision editing.",
      });
    } catch (err) {
      reportApiError(`Check out ${file.filename}`, err);
    } finally {
      setBusyFileId(null);
    }
  };

  const openCheckinModal = (file: TenantFileMeta) => {
    setCheckinTarget(file);
    setCheckinIncrementRev(true);
    setCheckinExplicitRev("");
    setCheckinDocNumber(file.doc_number ?? "");
    setCheckinEcoId(file.eco_id ?? "");
    setCheckinNote("");
    setCheckinNewFile(null);
  };

  const handleConfirmCheckin = async () => {
    if (!checkinTarget) return;
    setBusyFileId(checkinTarget.file_id);
    try {
      let replacement: { filename?: string; mime_type?: string; content_base64?: string } = {};
      if (checkinNewFile) {
        const buf = await checkinNewFile.arrayBuffer();
        replacement = {
          filename: checkinNewFile.name,
          mime_type:
            checkinNewFile.type ||
            (checkinNewFile.name.toLowerCase().endsWith(".pdf")
              ? "application/pdf"
              : "application/octet-stream"),
          content_base64: arrayBufferToBase64(buf),
        };
      }
      const res = await bomcadApi.checkinFile(activeTenant, checkinTarget.file_id, {
        company: activeCompany,
        increment_revision: checkinExplicitRev.trim() ? false : checkinIncrementRev,
        revision: checkinExplicitRev.trim() || undefined,
        doc_number: checkinDocNumber.trim() || undefined,
        eco_id: checkinEcoId.trim() || undefined,
        note: checkinNote.trim() || undefined,
        ...replacement,
      });
      await refreshFiles();
      setCheckinTarget(null);
      pushToast({
        tone: "ok",
        title: `Checked in ${res.file.filename}`,
        detail: `Now at Rev ${res.file.revision || "—"} (${formatPdmState(res.file.pdm_state).label}).`,
      });
    } catch (err) {
      reportApiError(`Check in ${checkinTarget.filename}`, err);
    } finally {
      setBusyFileId(null);
    }
  };

  const handleTransition = async (file: TenantFileMeta, toState: PdmLifecycleState) => {
    setBusyFileId(file.file_id);
    try {
      const res = await bomcadApi.transitionFilePdm(activeTenant, file.file_id, {
        company: activeCompany,
        to_state: toState,
      });
      await refreshFiles();
      pushToast({
        tone: "ok",
        title: `${file.filename} → ${formatPdmState(res.pdm_state).label}`,
        detail: `PDM state updated from ${formatPdmState(res.previous_state).label}.`,
      });
    } catch (err) {
      reportApiError(`Transition ${file.filename}`, err);
    } finally {
      setBusyFileId(null);
    }
  };

  const handleReviseFile = async (file: TenantFileMeta) => {
    setBusyFileId(file.file_id);
    try {
      const res = await bomcadApi.reviseTenantFile(activeTenant, file.file_id, {
        company: activeCompany,
      });
      await refreshFiles();
      pushToast({
        tone: "ok",
        title: `Created Rev ${res.file.revision || "Next"} for ${res.file.filename}`,
        detail: `New editable In Work revision (${res.file.file_id}) — released Rev ${file.revision || "—"} remains immutable.`,
      });
    } catch (err) {
      reportApiError(`Revise ${file.filename}`, err);
    } finally {
      setBusyFileId(null);
    }
  };

  const handlePdmUploadSubmit = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!uploadFileObj) {
      pushToast({ tone: "warn", title: "Choose a file to upload into the PDM vault" });
      return;
    }
    setUploading(true);
    try {
      const buf = await uploadFileObj.arrayBuffer();
      const lower = uploadFileObj.name.toLowerCase();
      const uploaded = await bomcadApi.uploadFile(activeTenant, {
        company: activeCompany,
        filename: uploadFileObj.name,
        mime_type:
          uploadFileObj.type || (lower.endsWith(".pdf") ? "application/pdf" : "application/octet-stream"),
        content_base64: arrayBufferToBase64(buf),
        linked_entity_kind: uploadEntityKind || undefined,
        linked_entity_id: (uploadLinkedId.trim() || selectedPartId || undefined) as string | undefined,
        doc_number: uploadDocNumber.trim() || undefined,
        revision: uploadRevision.trim() || undefined,
        pdm_state: uploadPdmState,
      });
      await refreshFiles();
      setUploadOpen(false);
      setUploadFileObj(null);
      setUploadDocNumber("");
      pushToast({
        tone: "ok",
        title: `Added ${uploaded.filename} to PDM Vault`,
        detail: `${uploaded.doc_number ? `Doc ${uploaded.doc_number} · ` : ""}Rev ${uploaded.revision || "A"} · ${formatPdmState(uploaded.pdm_state).label}`,
      });
    } catch (err) {
      reportApiError("PDM Vault upload", err);
    } finally {
      setUploading(false);
    }
  };

  return (
    <>
      <div className="card" data-testid="pdm-vault-card">
        <div className="card-header" style={{ flexWrap: "wrap", gap: 8 }}>
          <h2 className="card-title">
            <FileText size={14} />
            <span>PDM Vault &amp; Controlled Drawings</span>
          </h2>
          <div style={{ display: "flex", gap: 6, flexWrap: "wrap", alignItems: "center" }}>
            <div className="segmented" role="group" aria-label="Filter PDM files by state">
              {(
                [
                  { id: "all", label: `All (${files.length})` },
                  { id: "in_work", label: "In Work" },
                  { id: "pending_approval", label: "Pending" },
                  { id: "released", label: "Released" },
                  { id: "obsolete", label: "Obsolete" },
                ] as const
              ).map((tab) => (
                <button
                  key={tab.id}
                  type="button"
                  className={stateFilter === tab.id ? "active" : ""}
                  onClick={() => setStateFilter(tab.id)}
                  data-testid={`pdm-filter-${tab.id}`}
                >
                  {tab.label}
                </button>
              ))}
            </div>
            {selectedPartId && (
              <label style={{ display: "inline-flex", alignItems: "center", gap: 5, fontSize: "var(--text-xs)", cursor: "pointer" }}>
                <input
                  type="checkbox"
                  checked={partFilterOnly}
                  onChange={(e) => setPartFilterOnly(e.target.checked)}
                />
                <span>Only {selectedPartId}</span>
              </label>
            )}
            <button
              type="button"
              className="btn btn-primary"
              data-testid="pdm-upload-open-btn"
              onClick={() => {
                setUploadLinkedId(selectedPartId);
                setUploadDocNumber(selectedPartId ? `DRW-${selectedPartId}` : "");
                setUploadOpen(true);
              }}
            >
              <Upload size={12} />
              <span>Upload Controlled File</span>
            </button>
          </div>
        </div>

        {filteredFiles.length === 0 ? (
          <div className="card-body" style={{ fontSize: "var(--text-sm)", color: "var(--text-secondary)" }}>
            {files.length === 0
              ? "No CAD models or controlled 2D drawings in the PDM vault yet. Click Upload Controlled File to check in a STEP model or 2D PDF drawing."
              : "No files match the active PDM state filter."}
          </div>
        ) : (
          <div className="table-wrap">
            <table className="data-table">
              <thead>
                <tr>
                  <th>Doc # &amp; File</th>
                  <th>Rev</th>
                  <th>PDM State</th>
                  <th>Check-Out Lock</th>
                  <th className="align-right">Vault &amp; Drawing Actions</th>
                </tr>
              </thead>
              <tbody>
                {filteredFiles.map((f) => {
                  const st = formatPdmState(f.pdm_state);
                  const is3d = isCadModelFilename(f.filename);
                  const isPdf = isPdfFile(f);
                  const isBusy = busyFileId === f.file_id;
                  const isCheckedOut = Boolean(f.checked_out_by);
                  const isActive3d = active3dFileId === f.file_id;

                  return (
                    <tr
                      key={f.file_id}
                      data-testid={`pdm-file-row-${f.file_id}`}
                      onClick={() =>
                        inspect({
                          id: f.file_id,
                          kind: "PDM Vault File",
                          area: "engineering",
                          title: f.doc_number ? `${f.doc_number} · ${f.filename}` : f.filename,
                          status: {
                            label: st.label,
                            tone:
                              st.norm === "released"
                                ? "green"
                                : st.norm === "pending_approval"
                                  ? "blue"
                                  : st.norm === "obsolete"
                                    ? "neutral"
                                    : "amber",
                          },
                          deepLink: `bomcad://${activeTenant}/engineering/parts/pdm/${f.file_id}`,
                          sections: [
                            {
                              title: "Controlled Document Metadata",
                              items: [
                                { label: "Document #", value: f.doc_number || "—", mono: true },
                                { label: "Revision", value: f.revision || "—", mono: true },
                                { label: "PDM State", value: st.label },
                                {
                                  label: "Checked Out By",
                                  value: f.checked_out_by || "Available (Unlocked)",
                                  tone: isCheckedOut ? "orange" : "green",
                                },
                                { label: "Linked Entity", value: f.linked_entity_id || "—", mono: true },
                                { label: "SHA-256", value: `${f.sha256.slice(0, 16)}…`, mono: true },
                                ...(f.eco_id ? [{ label: "Linked ECO", value: f.eco_id, mono: true }] : []),
                              ],
                            },
                          ],
                        })
                      }
                    >
                      <td>
                        <div style={{ display: "flex", alignItems: "center", gap: 6, flexWrap: "wrap" }}>
                          {f.doc_number && (
                            <span className="mono" style={{ fontWeight: 700, color: "var(--accent)" }}>
                              {f.doc_number}
                            </span>
                          )}
                          <span className="mono" style={{ fontWeight: 600 }}>
                            {f.filename}
                          </span>
                          {f.linked_entity_id && (
                            <span className="badge badge-neutral mono">{f.linked_entity_id}</span>
                          )}
                        </div>
                        <div className="mono" style={{ fontSize: "var(--text-xs)", color: "var(--text-muted)" }}>
                          sha256:{f.sha256.slice(0, 12)} · {(f.size_bytes / 1024).toFixed(1)} KB
                          {f.eco_id ? ` · ${f.eco_id}` : ""}
                        </div>
                      </td>
                      <td>
                        <span className="badge badge-neutral mono">Rev {f.revision || "—"}</span>
                      </td>
                      <td>
                        <span className={`badge ${st.badgeClass}`} data-testid={`pdm-state-badge-${f.file_id}`}>
                          {st.label}
                        </span>
                      </td>
                      <td>
                        {isCheckedOut ? (
                          <span className="badge badge-orange" data-testid={`pdm-checked-out-${f.file_id}`}>
                            <Lock size={11} />
                            <span>{f.checked_out_by}</span>
                          </span>
                        ) : (
                          <span style={{ fontSize: "var(--text-xs)", color: "var(--text-muted)" }}>
                            Available
                          </span>
                        )}
                      </td>
                      <td className="align-right" onClick={(e) => e.stopPropagation()}>
                        <div style={{ display: "inline-flex", gap: 4, flexWrap: "wrap", justifyContent: "flex-end" }}>
                          {is3d && (
                            <button
                              type="button"
                              className={`btn ${isActive3d ? "btn-primary" : ""}`}
                              style={{ padding: "3px 7px", fontSize: "var(--text-xs)" }}
                              onClick={() => onLoad3dFile(f)}
                            >
                              <Box size={11} />
                              <span>{isActive3d ? "Viewing 3D" : "3D"}</span>
                            </button>
                          )}
                          {isPdf && (
                            <button
                              type="button"
                              className="btn btn-primary"
                              style={{ padding: "3px 7px", fontSize: "var(--text-xs)" }}
                              data-testid={`pdm-balloon-pdf-btn-${f.file_id}`}
                              onClick={() => setViewerPdfFile(f)}
                            >
                              <Eye size={11} />
                              <span>View &amp; Balloon PDF</span>
                            </button>
                          )}
                          {!isCheckedOut && st.norm !== "released" && st.norm !== "obsolete" && (
                            <button
                              type="button"
                              className="btn"
                              style={{ padding: "3px 7px", fontSize: "var(--text-xs)" }}
                              disabled={isBusy}
                              data-testid={`pdm-checkout-btn-${f.file_id}`}
                              onClick={() => void handleCheckout(f)}
                            >
                              <Lock size={11} />
                              <span>Check Out</span>
                            </button>
                          )}
                          {isCheckedOut && st.norm !== "released" && (
                            <button
                              type="button"
                              className="btn btn-primary"
                              style={{ padding: "3px 7px", fontSize: "var(--text-xs)" }}
                              disabled={isBusy}
                              data-testid={`pdm-checkin-btn-${f.file_id}`}
                              onClick={() => openCheckinModal(f)}
                            >
                              <LockOpen size={11} />
                              <span>Check In</span>
                            </button>
                          )}
                          {st.norm === "in_work" && (
                            <button
                              type="button"
                              className="btn"
                              style={{ padding: "3px 7px", fontSize: "var(--text-xs)" }}
                              disabled={isBusy}
                              data-testid={`pdm-transition-pending_approval-${f.file_id}`}
                              onClick={() => void handleTransition(f, "pending_approval")}
                            >
                              <Send size={11} />
                              <span>Submit for Review</span>
                            </button>
                          )}
                          {st.norm === "pending_approval" && (
                            <button
                              type="button"
                              className="btn btn-primary"
                              style={{ padding: "3px 7px", fontSize: "var(--text-xs)" }}
                              disabled={isBusy || isCheckedOut}
                              title={
                                isCheckedOut
                                  ? "Check in file before releasing"
                                  : "Release controlled revision"
                              }
                              data-testid={`pdm-transition-released-${f.file_id}`}
                              onClick={() => void handleTransition(f, "released")}
                            >
                              <CheckCircle2 size={11} />
                              <span>Release</span>
                            </button>
                          )}
                          {st.norm === "released" && (
                            <>
                              <button
                                type="button"
                                className="btn btn-primary"
                                style={{ padding: "3px 7px", fontSize: "var(--text-xs)" }}
                                disabled={isBusy}
                                data-testid={`pdm-revise-btn-${f.file_id}`}
                                onClick={() => void handleReviseFile(f)}
                              >
                                <GitBranch size={11} />
                                <span>Revise to Next Rev</span>
                              </button>
                              <button
                                type="button"
                                className="btn"
                                style={{ padding: "3px 7px", fontSize: "var(--text-xs)" }}
                                disabled={isBusy}
                                data-testid={`pdm-transition-obsolete-${f.file_id}`}
                                onClick={() => void handleTransition(f, "obsolete")}
                              >
                                <span>Obsolete</span>
                              </button>
                            </>
                          )}
                          {st.norm === "obsolete" && (
                            <button
                              type="button"
                              className="btn"
                              style={{ padding: "3px 7px", fontSize: "var(--text-xs)" }}
                              disabled={isBusy}
                              data-testid={`pdm-revise-btn-${f.file_id}`}
                              onClick={() => void handleReviseFile(f)}
                            >
                              <GitBranch size={11} />
                              <span>Revise to Next Rev</span>
                            </button>
                          )}
                          <button
                            type="button"
                            className="btn"
                            style={{ padding: "3px 7px", fontSize: "var(--text-xs)" }}
                            data-testid={`pdm-history-btn-${f.file_id}`}
                            onClick={() => setHistoryFile(f)}
                            title="Revision history"
                          >
                            <History size={11} />
                            <span>History</span>
                          </button>
                          <button
                            type="button"
                            className="btn"
                            style={{ padding: "3px 7px", fontSize: "var(--text-xs)" }}
                            disabled={downloadingFileId === f.file_id}
                            onClick={() => onDownloadFile(f)}
                            title="Download file"
                          >
                            <Download size={11} />
                          </button>
                        </div>
                      </td>
                    </tr>
                  );
                })}
              </tbody>
            </table>
          </div>
        )}
      </div>

      {/* Upload Controlled PDM File Modal */}
      <DrawerModal
        open={uploadOpen}
        onClose={() => setUploadOpen(false)}
        title="Upload Controlled Drawing or CAD File"
        subtitle="Store a versioned PDF drawing or 3D CAD file in the PDM vault with document number, revision, and lifecycle state."
        variant="modal"
        width="md"
        testId="pdm-upload-modal"
        footer={
          <div style={{ display: "flex", justifyContent: "flex-end", gap: 8 }}>
            <button type="button" className="btn" onClick={() => setUploadOpen(false)}>
              Cancel
            </button>
            <button
              type="submit"
              form="pdm-upload-form"
              className="btn btn-primary"
              disabled={uploading || !uploadFileObj}
              data-testid="pdm-upload-submit-btn"
            >
              <Upload size={13} />
              <span>{uploading ? "Uploading…" : "Upload to Vault"}</span>
            </button>
          </div>
        }
      >
        <form
          id="pdm-upload-form"
          onSubmit={(e) => void handlePdmUploadSubmit(e)}
          style={{ display: "flex", flexDirection: "column", gap: 12 }}
        >
          <label className="form-field">
            <span>Select File (.pdf, .step, .stl, .glb, .3mf, .mesh)</span>
            <input
              type="file"
              className="input"
              accept=".pdf,.step,.stp,.stl,.glb,.3mf,.mesh,.dxf"
              onChange={(e) => setUploadFileObj(e.target.files?.[0] ?? null)}
              data-testid="pdm-upload-file-input"
            />
          </label>
          <div style={{ display: "grid", gridTemplateColumns: "1fr 90px 1fr", gap: 8 }}>
            <label className="form-field">
              <span>Document Number</span>
              <input
                className="input mono"
                placeholder="DRW-1001"
                value={uploadDocNumber}
                onChange={(e) => setUploadDocNumber(e.target.value)}
                data-testid="pdm-upload-doc-input"
              />
            </label>
            <label className="form-field">
              <span>Revision</span>
              <input
                className="input mono"
                value={uploadRevision}
                onChange={(e) => setUploadRevision(e.target.value)}
                data-testid="pdm-upload-rev-input"
              />
            </label>
            <label className="form-field">
              <span>Initial PDM State</span>
              <select
                className="select"
                value={uploadPdmState}
                onChange={(e) => setUploadPdmState(e.target.value as PdmLifecycleState)}
              >
                <option value="in_work">In Work</option>
                <option value="pending_approval">Pending Approval</option>
                <option value="released">Released</option>
              </select>
            </label>
          </div>
          <div style={{ display: "grid", gridTemplateColumns: "1fr 1fr", gap: 8 }}>
            <label className="form-field">
              <span>Document Category</span>
              <select
                className="select"
                value={uploadEntityKind}
                onChange={(e) => setUploadEntityKind(e.target.value)}
              >
                <option value="drawing">2D Engineering Drawing</option>
                <option value="cad_model">3D CAD Model</option>
                <option value="item">Linked Part Specification</option>
              </select>
            </label>
            <label className="form-field">
              <span>Linked Part ID</span>
              <input
                className="input mono"
                placeholder="e.g. PRT-MNT-401"
                value={uploadLinkedId}
                onChange={(e) => setUploadLinkedId(e.target.value)}
              />
            </label>
          </div>
        </form>
      </DrawerModal>

      {/* Check-In Modal */}
      <DrawerModal
        open={Boolean(checkinTarget)}
        onClose={() => setCheckinTarget(null)}
        title={checkinTarget ? `Check In · ${checkinTarget.filename}` : "Check In File"}
        subtitle="Release your edit lock and optionally increment the revision or upload an updated file."
        variant="modal"
        width="sm"
        testId="pdm-checkin-modal"
        footer={
          <div style={{ display: "flex", justifyContent: "flex-end", gap: 8 }}>
            <button type="button" className="btn" onClick={() => setCheckinTarget(null)}>
              Cancel
            </button>
            <button
              type="button"
              className="btn btn-primary"
              disabled={!checkinTarget || busyFileId === checkinTarget.file_id}
              onClick={() => void handleConfirmCheckin()}
              data-testid="pdm-checkin-confirm-btn"
            >
              <LockOpen size={13} />
              <span>Check In</span>
            </button>
          </div>
        }
      >
        <div style={{ display: "flex", flexDirection: "column", gap: 10 }}>
          <label style={{ display: "inline-flex", alignItems: "center", gap: 6, fontSize: "var(--text-sm)", cursor: "pointer" }}>
            <input
              type="checkbox"
              checked={checkinIncrementRev}
              onChange={(e) => setCheckinIncrementRev(e.target.checked)}
              data-testid="pdm-checkin-bump-rev"
            />
            <span>Automatically bump revision (e.g. A → B)</span>
          </label>
          <div style={{ display: "grid", gridTemplateColumns: "1fr 1fr", gap: 8 }}>
            <label className="form-field">
              <span>Explicit Rev (optional)</span>
              <input
                className="input mono"
                placeholder="Leave blank to auto-bump"
                value={checkinExplicitRev}
                onChange={(e) => setCheckinExplicitRev(e.target.value)}
              />
            </label>
            <label className="form-field">
              <span>Linked ECO (optional)</span>
              <input
                className="input mono"
                placeholder="ECO-2026-01"
                value={checkinEcoId}
                onChange={(e) => setCheckinEcoId(e.target.value)}
              />
            </label>
          </div>
          <label className="form-field">
            <span>Document Number</span>
            <input
              className="input mono"
              value={checkinDocNumber}
              onChange={(e) => setCheckinDocNumber(e.target.value)}
            />
          </label>
          <label className="form-field">
            <span>Replace File Bytes (optional)</span>
            <input
              type="file"
              className="input"
              onChange={(e) => setCheckinNewFile(e.target.files?.[0] ?? null)}
            />
          </label>
          <label className="form-field">
            <span>Check-In Note</span>
            <input
              className="input"
              placeholder="Updated mounting hole tolerances per ECO"
              value={checkinNote}
              onChange={(e) => setCheckinNote(e.target.value)}
            />
          </label>
        </div>
      </DrawerModal>

      {/* File Revision History Modal */}
      <DrawerModal
        open={Boolean(historyFile)}
        onClose={() => setHistoryFile(null)}
        title={historyFile ? `Revision History · ${historyFile.doc_number || historyFile.filename}` : "Revision History"}
        subtitle="Complete supersession chain and SHA-256 fingerprints recorded in the PDM vault."
        variant="modal"
        width="md"
        testId="pdm-history-modal"
      >
        {historyQuery.isLoading ? (
          <div style={{ fontSize: "var(--text-sm)", color: "var(--text-secondary)" }}>Loading revision history…</div>
        ) : (
          <div className="table-wrap">
            <table className="data-table">
              <thead>
                <tr>
                  <th>Rev</th>
                  <th>File</th>
                  <th>State</th>
                  <th>Uploaded</th>
                  <th>ECO</th>
                </tr>
              </thead>
              <tbody>
                {(historyQuery.data?.history ?? []).map((h) => {
                  const st = formatPdmState(h.pdm_state);
                  return (
                    <tr key={h.file_id}>
                      <td className="mono" style={{ fontWeight: 700 }}>Rev {h.revision || "—"}</td>
                      <td>
                        <div className="mono">{h.filename}</div>
                        <div className="mono" style={{ fontSize: "var(--text-xs)", color: "var(--text-muted)" }}>
                          sha256:{h.sha256.slice(0, 12)}
                        </div>
                      </td>
                      <td>
                        <span className={`badge ${st.badgeClass}`}>{st.label}</span>
                      </td>
                      <td className="mono" style={{ fontSize: "var(--text-xs)" }}>
                        {h.uploaded_at ? h.uploaded_at.slice(0, 10) : "—"}
                      </td>
                      <td className="mono">{h.eco_id || "—"}</td>
                    </tr>
                  );
                })}
              </tbody>
            </table>
          </div>
        )}
      </DrawerModal>

      {/* 2D PDF Drawing Viewer + Inspection Balloon Overlay */}
      <DrawingViewerModal
        file={viewerPdfFile}
        onClose={() => setViewerPdfFile(null)}
      />
    </>
  );
}
