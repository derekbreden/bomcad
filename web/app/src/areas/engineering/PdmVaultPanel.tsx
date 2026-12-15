import { useEffect, useMemo, useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import {
  ExternalLink,
  FileText,
  GitBranch,
  Link2,
  Lock,
  LockOpen,
  ShieldCheck,
  Upload,
} from "lucide-react";
import { bomcadApi } from "../../api/client";
import {
  isLocalDirectCadFormat,
  PDM_VAULT_FILE_ACCEPT,
  requiresServerCadConversion,
} from "../../components/BomcadViewer3D";
import { DrawerModal } from "../../components/DrawerModal";
import { RecordLink, useOpenRecord } from "../../components/RecordLink";
import { RowActionMenu, type RowActionItem } from "../../components/RowActionMenu";
import { formatPdmState, formatStatusLabel } from "../../lib/enumLabels";
import { arrayBufferToBase64, formatShortDate } from "../../lib/format";
import { consumeNavHint, useNavHintListener } from "../../lib/navHints";
import { useAppState, useCapabilities } from "../../state/AppStateContext";
import type { EcoRecordDto, PdmLifecycleState, TenantFileMeta } from "../../types/domain";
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

function isConfiguratorQuoteMesh(f: TenantFileMeta): boolean {
  return (f.linked_entity_kind ?? "").trim().toLowerCase() === "configurator_quote";
}

function isEcoApprovedOrImplemented(status?: string | null): boolean {
  const k = (status ?? "").trim().toLowerCase();
  return k === "approved" || k === "implemented";
}

function ecoAuthorizesFile(eco: EcoRecordDto, file: TenantFileMeta): boolean {
  const fileId = file.file_id.trim();
  const linkedId = (file.linked_entity_id ?? "").trim();
  const linkedKind = (file.linked_entity_kind ?? "").trim().toLowerCase();
  const fileEcoId = (file.eco_id ?? "").trim();
  const ecoId = eco.eco_id.trim();
  const ecoPart = (eco.part_id ?? "").trim();
  if (
    (eco.after_file_id ?? "").trim() === fileId ||
    (eco.before_file_id ?? "").trim() === fileId
  ) {
    return true;
  }
  if (linkedKind === "eco" && linkedId === ecoId) return true;
  if (linkedId && ecoPart && linkedId === ecoPart) return true;
  if (fileEcoId === ecoId && (!linkedId || linkedId === ecoPart || linkedId === ecoId)) {
    return true;
  }
  return false;
}

function formatRevDisplay(rev?: string | null): string {
  const cleaned = (rev ?? "").trim();
  return cleaned ? `Rev ${cleaned}` : "—";
}

const UUID_LIKE_PATTERN =
  /^(?:usr[-_])?[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;

function formatPdmActor(
  displayName?: string | null,
  rawId?: string | null,
  memberLookup?: Map<string, string>,
): string {
  const cleanName = typeof displayName === "string" ? displayName.trim() : "";
  if (cleanName && !UUID_LIKE_PATTERN.test(cleanName)) {
    return cleanName;
  }
  const candidate = (typeof rawId === "string" ? rawId.trim() : "") || cleanName;
  if (!candidate) return "";
  const resolved = memberLookup?.get(candidate.toLowerCase());
  if (resolved) return resolved;
  if (UUID_LIKE_PATTERN.test(candidate)) return "Team member";
  return candidate;
}

function resolvePdmStateMeta(state?: string | null): {
  label: string;
  signalClass: "ok" | "run" | "warn" | "neutral";
  badgeClass: string;
  norm: "in_work" | "pending_approval" | "released" | "obsolete";
  tone: "green" | "blue" | "amber" | "neutral";
} {
  const k = (state ?? "in_work").trim().toLowerCase();
  const label = formatPdmState(state);
  if (k === "released") {
    return { label, signalClass: "ok", badgeClass: "badge-green", norm: "released", tone: "green" };
  }
  if (k === "pending_approval" || k === "in_review" || k === "under_review" || k === "pending") {
    return { label, signalClass: "run", badgeClass: "badge-blue", norm: "pending_approval", tone: "blue" };
  }
  if (k === "obsolete" || k === "superseded") {
    return { label, signalClass: "neutral", badgeClass: "badge-neutral", norm: "obsolete", tone: "neutral" };
  }
  return { label, signalClass: "warn", badgeClass: "badge-amber", norm: "in_work", tone: "amber" };
}

interface FileReferenceEntry {
  file_id?: string | null;
  part_id?: string | null;
  filename?: string | null;
  revision?: string | null;
  pdm_state?: string | null;
  qty_per?: string | null;
  unit?: string | null;
  bom_revision?: string | null;
  source?: string | null;
}

export interface PdmVaultPanelProps {
  files: TenantFileMeta[];
  selectedPartId: string;
  /** The selected part's own files, matched the same way the Parts & 3D tab counts them. */
  partFiles: TenantFileMeta[];
  active3dFileId: string | null;
  onLoad3dFile: (file: TenantFileMeta) => void;
  onDownloadFile: (file: TenantFileMeta) => void;
  downloadingFileId: string | null;
}

export function PdmVaultPanel({
  files,
  selectedPartId,
  partFiles,
  active3dFileId,
  onLoad3dFile,
  onDownloadFile,
  downloadingFileId,
}: PdmVaultPanelProps) {
  const queryClient = useQueryClient();
  const {
    activeTenant,
    activeTenantObj,
    authUser,
    liveAuthenticated,
    inspect,
    navigate,
    pushToast,
    reportApiError,
  } = useAppState();
  const caps = useCapabilities();
  const openRecord = useOpenRecord();
  const activeCompany = activeTenantObj?.companies?.[0] ?? "US01";

  const canEditEng = caps.can_edit_engineering_master;
  const canReleaseOrObsolete = caps.can_approve_eco;

  const engineeringFiles = useMemo(
    () => files.filter((f) => !isConfiguratorQuoteMesh(f)),
    [files],
  );

  const [stateFilter, setStateFilter] = useState<string>("all");
  const [partFilterOnly, setPartFilterOnly] = useState(true);
  const scopedToPart = partFilterOnly && Boolean(selectedPartId);
  const scopeFiles = useMemo(
    () => (scopedToPart ? partFiles.filter((f) => !isConfiguratorQuoteMesh(f)) : engineeringFiles),
    [engineeringFiles, partFiles, scopedToPart],
  );
  const [busyFileId, setBusyFileId] = useState<string | null>(null);

  // Upload to PDM modal (direct upload into "released" is blocked)
  const [uploadOpen, setUploadOpen] = useState(false);
  const [uploadFileObj, setUploadFileObj] = useState<File | null>(null);
  const [uploadDocNumber, setUploadDocNumber] = useState("");
  const [uploadRevision, setUploadRevision] = useState("A");
  const [uploadPdmState, setUploadPdmState] = useState<"in_work" | "pending_approval">("in_work");
  const [uploadEntityKind, setUploadEntityKind] = useState("drawing");
  const [uploadLinkedId, setUploadLinkedId] = useState("");
  const [uploadEcoId, setUploadEcoId] = useState("");
  const [uploading, setUploading] = useState(false);

  // Release revision ECO picker modal
  const [releaseTarget, setReleaseTarget] = useState<TenantFileMeta | null>(null);
  const [releaseEcoId, setReleaseEcoId] = useState("");
  const [releaseNote, setReleaseNote] = useState("");
  const [releaseEcoTouched, setReleaseEcoTouched] = useState(false);

  useNavHintListener(() => {
    if (consumeNavHint("bomcad.pdm.openUpload") !== "1") return;
    const hintedPartId = consumeNavHint("bomcad.pdm.uploadPartId")?.trim() || selectedPartId;
    const hintedRev = consumeNavHint("bomcad.pdm.uploadRev")?.trim() || "B";
    const hintedEcoId = consumeNavHint("bomcad.pdm.uploadEcoId")?.trim() || "";
    if (!canEditEng) return;
    setUploadLinkedId(hintedPartId);
    setUploadDocNumber(hintedPartId ? `DRW-${hintedPartId}` : "");
    setUploadRevision(hintedRev);
    setUploadEcoId(hintedEcoId);
    setUploadPdmState("in_work");
    setUploadOpen(true);
  });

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

  // Contains / Where-Used References modal
  const [referencesFile, setReferencesFile] = useState<TenantFileMeta | null>(null);

  // 2D PDF Drawing & Balloon Viewer modal
  const [viewerPdfFile, setViewerPdfFile] = useState<TenantFileMeta | null>(null);

  const historyQuery = useQuery({
    queryKey: ["file-history", activeTenant, historyFile?.file_id],
    queryFn: () => bomcadApi.getFileHistory(activeTenant, historyFile!.file_id, activeCompany),
    enabled: Boolean(historyFile) && liveAuthenticated,
    retry: false,
  });

  const referencesQuery = useQuery({
    queryKey: ["file-references", activeTenant, referencesFile?.file_id],
    queryFn: () => bomcadApi.getFileReferences(activeTenant, referencesFile!.file_id),
    enabled: Boolean(referencesFile) && liveAuthenticated,
    retry: false,
  });

  const ecosQuery = useQuery({
    queryKey: ["ecm-ecos", activeTenant],
    queryFn: () => bomcadApi.listEcos(activeTenant),
    enabled: liveAuthenticated && (uploadOpen || Boolean(releaseTarget)),
    retry: false,
  });

  const allEcos = useMemo(() => ecosQuery.data?.ecos ?? [], [ecosQuery.data?.ecos]);

  const uploadEcoOptions = useMemo(() => {
    const partLower = (uploadLinkedId.trim() || selectedPartId).trim().toLowerCase();
    return [...allEcos].sort((a, b) => {
      const aMatch = partLower && (a.part_id ?? "").trim().toLowerCase() === partLower ? 0 : 1;
      const bMatch = partLower && (b.part_id ?? "").trim().toLowerCase() === partLower ? 0 : 1;
      if (aMatch !== bMatch) return aMatch - bMatch;
      return a.eco_id.localeCompare(b.eco_id);
    });
  }, [allEcos, selectedPartId, uploadLinkedId]);

  const approvedEcos = useMemo(
    () => allEcos.filter((eco) => isEcoApprovedOrImplemented(eco.status)),
    [allEcos],
  );

  const { matchingApprovedEcos, otherApprovedEcos } = useMemo(() => {
    if (!releaseTarget) {
      return { matchingApprovedEcos: [] as EcoRecordDto[], otherApprovedEcos: [] as EcoRecordDto[] };
    }
    const matching: EcoRecordDto[] = [];
    const other: EcoRecordDto[] = [];
    for (const eco of approvedEcos) {
      if (ecoAuthorizesFile(eco, releaseTarget)) matching.push(eco);
      else other.push(eco);
    }
    const linkedEcoId = (releaseTarget.eco_id ?? "").trim();
    matching.sort((a, b) => {
      if (a.eco_id === linkedEcoId && b.eco_id !== linkedEcoId) return -1;
      if (b.eco_id === linkedEcoId && a.eco_id !== linkedEcoId) return 1;
      return a.eco_id.localeCompare(b.eco_id);
    });
    return { matchingApprovedEcos: matching, otherApprovedEcos: other };
  }, [approvedEcos, releaseTarget]);

  const releaseLinkedEco = useMemo(() => {
    const linkedId = (releaseTarget?.eco_id ?? "").trim();
    if (!linkedId) return null;
    return allEcos.find((eco) => eco.eco_id === linkedId) ?? null;
  }, [allEcos, releaseTarget?.eco_id]);

  useEffect(() => {
    if (!releaseTarget || releaseEcoTouched) return;
    const linkedEcoId = (releaseTarget.eco_id ?? "").trim();
    if (linkedEcoId && approvedEcos.some((e) => e.eco_id === linkedEcoId)) {
      setReleaseEcoId(linkedEcoId);
      return;
    }
    if (matchingApprovedEcos.length > 0) {
      setReleaseEcoId(matchingApprovedEcos[0].eco_id);
      return;
    }
    if (approvedEcos.length > 0) {
      setReleaseEcoId(approvedEcos[0].eco_id);
      return;
    }
    setReleaseEcoId("");
  }, [approvedEcos, matchingApprovedEcos, releaseEcoTouched, releaseTarget]);

  const needsMemberLookup = useMemo(
    () =>
      liveAuthenticated &&
      engineeringFiles.some(
        (f) =>
          Boolean(f.checked_out_by) &&
          (!f.checked_out_by_name || UUID_LIKE_PATTERN.test(f.checked_out_by_name.trim())) &&
          UUID_LIKE_PATTERN.test(String(f.checked_out_by ?? "").trim()),
      ),
    [engineeringFiles, liveAuthenticated],
  );

  const membersQuery = useQuery({
    queryKey: ["tenant-members-pdm", activeTenant],
    queryFn: async () => {
      try {
        return await bomcadApi.listTenantMembers(activeTenant);
      } catch {
        return { tenant: activeTenant, members: [] };
      }
    },
    enabled: needsMemberLookup,
    staleTime: 60_000,
    retry: false,
  });

  const memberDisplayById = useMemo(() => {
    const map = new Map<string, string>();
    for (const m of membersQuery.data?.members ?? []) {
      const label = (m.display_name || m.email || "").trim();
      if (!label) continue;
      if (m.user_id) map.set(m.user_id.trim().toLowerCase(), label);
      if (m.email) map.set(m.email.trim().toLowerCase(), label);
    }
    return map;
  }, [membersQuery.data?.members]);

  // The state filter shows only when the files in view differ in state.
  const showStateFilter = new Set(scopeFiles.map((f) => resolvePdmStateMeta(f.pdm_state).norm)).size > 1;
  const effectiveStateFilter = showStateFilter ? stateFilter : "all";
  const filteredFiles = useMemo(
    () =>
      effectiveStateFilter === "all"
        ? scopeFiles
        : scopeFiles.filter((f) => resolvePdmStateMeta(f.pdm_state).norm === effectiveStateFilter),
    [scopeFiles, effectiveStateFilter],
  );

  const refreshFiles = async () => {
    await queryClient.invalidateQueries({ queryKey: ["tenant-files", activeTenant] });
  };

  const handleCheckout = async (file: TenantFileMeta) => {
    if (!canEditEng) return;
    setBusyFileId(file.file_id);
    try {
      const res = await bomcadApi.checkoutFile(activeTenant, file.file_id, { company: activeCompany });
      await refreshFiles();
      const resolvedLocker = formatPdmActor(
        res.file.checked_out_by_name,
        res.file.checked_out_by,
        memberDisplayById,
      );
      const lockerLabel =
        resolvedLocker === "Team member" && authUser?.display_name?.trim()
          ? authUser.display_name.trim()
          : resolvedLocker;
      pushToast({
        tone: "ok",
        title: `Checked out ${file.filename}`,
        detail: lockerLabel
          ? `Locked for editing by ${lockerLabel}.`
          : "File locked for revision editing.",
      });
    } catch (err) {
      reportApiError(`Check out ${file.filename}`, err);
    } finally {
      setBusyFileId(null);
    }
  };

  const handleUndoCheckout = async (file: TenantFileMeta) => {
    if (!canEditEng) return;
    setBusyFileId(file.file_id);
    try {
      await bomcadApi.undoFileCheckout(activeTenant, file.file_id);
      await refreshFiles();
      pushToast({
        tone: "ok",
        title: `Undid check-out for ${file.filename}`,
        detail: "Edit lock released without bumping revision.",
      });
    } catch (err) {
      reportApiError(`Undo check-out ${file.filename}`, err);
    } finally {
      setBusyFileId(null);
    }
  };

  const handleForceUnlock = async (file: TenantFileMeta) => {
    if (!caps.is_admin) return;
    setBusyFileId(file.file_id);
    try {
      await bomcadApi.forceUnlockFile(activeTenant, file.file_id);
      await refreshFiles();
      pushToast({
        tone: "ok",
        title: `Force unlocked ${file.filename}`,
        detail: "Admin override cleared the active check-out lock.",
      });
    } catch (err) {
      reportApiError(`Force unlock ${file.filename}`, err);
    } finally {
      setBusyFileId(null);
    }
  };

  const openCheckinModal = (file: TenantFileMeta) => {
    if (!canEditEng) return;
    setCheckinTarget(file);
    setCheckinIncrementRev(true);
    setCheckinExplicitRev("");
    setCheckinDocNumber(file.doc_number ?? "");
    setCheckinEcoId(file.eco_id ?? "");
    setCheckinNote("");
    setCheckinNewFile(null);
  };

  const handleConfirmCheckin = async () => {
    if (!checkinTarget || !canEditEng) return;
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
        detail: `${formatRevDisplay(res.file.revision)} · ${formatPdmState(res.file.pdm_state)}.`,
      });
    } catch (err) {
      reportApiError(`Check in ${checkinTarget.filename}`, err);
    } finally {
      setBusyFileId(null);
    }
  };

  const handleTransition = async (
    file: TenantFileMeta,
    toState: PdmLifecycleState,
    opts?: { ecoId?: string; note?: string },
  ): Promise<boolean> => {
    setBusyFileId(file.file_id);
    try {
      const res = await bomcadApi.transitionFilePdm(activeTenant, file.file_id, {
        company: activeCompany,
        to_state: toState,
        eco_id: opts?.ecoId?.trim() || undefined,
        note: opts?.note?.trim() || undefined,
      });
      await refreshFiles();
      pushToast({
        tone: "ok",
        title: `${file.filename} → ${formatPdmState(res.pdm_state)}`,
        detail: opts?.ecoId?.trim()
          ? `Authorized under ${opts.ecoId.trim()} (updated from ${formatPdmState(res.previous_state)}).`
          : `State updated from ${formatPdmState(res.previous_state)}.`,
      });
      return true;
    } catch (err) {
      reportApiError(`Transition ${file.filename}`, err);
      return false;
    } finally {
      setBusyFileId(null);
    }
  };

  const openReleaseModal = (file: TenantFileMeta) => {
    setReleaseTarget(file);
    setReleaseEcoId("");
    setReleaseNote("");
    setReleaseEcoTouched(false);
  };

  const handleConfirmRelease = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!releaseTarget || !canReleaseOrObsolete) return;
    const chosenEcoId = releaseEcoId.trim();
    if (!chosenEcoId) {
      pushToast({
        tone: "warn",
        title: "Select an approved ECO to authorize release",
      });
      return;
    }
    const ok = await handleTransition(releaseTarget, "released", {
      ecoId: chosenEcoId,
      note: releaseNote.trim() || undefined,
    });
    if (ok) {
      setReleaseTarget(null);
      setReleaseEcoId("");
      setReleaseNote("");
      setReleaseEcoTouched(false);
    }
  };

  const handleReviseFile = async (file: TenantFileMeta) => {
    if (!canEditEng) return;
    setBusyFileId(file.file_id);
    try {
      const res = await bomcadApi.reviseTenantFile(activeTenant, file.file_id, {
        company: activeCompany,
      });
      await refreshFiles();
      pushToast({
        tone: "ok",
        title: `Created ${formatRevDisplay(res.file.revision)} for ${res.file.filename}`,
        detail: `New editable In work revision — released ${formatRevDisplay(file.revision)} remains immutable.`,
      });
    } catch (err) {
      reportApiError(`Revise ${file.filename}`, err);
    } finally {
      setBusyFileId(null);
    }
  };

  const handlePdmUploadSubmit = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!canEditEng) return;
    if (!uploadFileObj) {
      pushToast({ tone: "warn", title: "Choose a file to upload into the PDM vault" });
      return;
    }
    setUploading(true);
    try {
      const buf = await uploadFileObj.arrayBuffer();
      const lower = uploadFileObj.name.toLowerCase();
      // Never allow direct upload into "released" — enforce draft/review lifecycle.
      const safeInitialState: "in_work" | "pending_approval" =
        uploadPdmState === "pending_approval" ? "pending_approval" : "in_work";
      const trimmedEcoId = uploadEcoId.trim() || undefined;
      const uploaded = await bomcadApi.uploadFile(activeTenant, {
        company: activeCompany,
        filename: uploadFileObj.name,
        mime_type:
          uploadFileObj.type || (lower.endsWith(".pdf") ? "application/pdf" : "application/octet-stream"),
        content_base64: arrayBufferToBase64(buf),
        linked_entity_kind: uploadEntityKind || undefined,
        linked_entity_id: (uploadLinkedId.trim() || selectedPartId || undefined) as string | undefined,
        doc_number: uploadDocNumber.trim() || undefined,
        revision: uploadRevision.trim() || "A",
        pdm_state: safeInitialState,
        eco_id: trimmedEcoId,
      });
      await refreshFiles();
      if (trimmedEcoId) {
        await queryClient.invalidateQueries({ queryKey: ["ecm-eco-detail", activeTenant, trimmedEcoId] });
      }
      setUploadOpen(false);
      setUploadFileObj(null);
      setUploadDocNumber("");
      setUploadEcoId("");
      pushToast({
        tone: "ok",
        title: `Added ${uploaded.filename} to PDM Vault`,
        detail: `${uploaded.doc_number ? `Doc ${uploaded.doc_number} · ` : ""}${formatRevDisplay(uploaded.revision || "A")} · ${formatPdmState(uploaded.pdm_state)}${trimmedEcoId ? ` · ${trimmedEcoId}` : ""}`,
      });
    } catch (err) {
      reportApiError("Upload file", err);
    } finally {
      setUploading(false);
    }
  };

  const containsRefs: FileReferenceEntry[] = Array.isArray(referencesQuery.data?.contains)
    ? (referencesQuery.data.contains as FileReferenceEntry[])
    : [];
  const whereUsedRefs: FileReferenceEntry[] = Array.isArray(referencesQuery.data?.where_used)
    ? (referencesQuery.data.where_used as FileReferenceEntry[])
    : [];

  return (
    <>
      <div className="card" data-testid="pdm-vault-card">
        <div className="card-header" style={{ flexWrap: "wrap", gap: 8 }}>
          <h2 className="card-title">
            <FileText size={14} />
            <span>Drawings and models</span>
          </h2>
          <div style={{ display: "flex", gap: 8, flexWrap: "wrap", alignItems: "center" }}>
            {showStateFilter && (
            <div className="chip-group" role="group" aria-label="Filter files by state">
              {(
                [
                  { id: "all", label: `All (${scopeFiles.length})` },
                  { id: "in_work", label: "In work" },
                  { id: "pending_approval", label: "Pending review" },
                  { id: "released", label: "Released" },
                  { id: "obsolete", label: "Obsolete" },
                ] as const
              ).map((tab) => (
                <button
                  key={tab.id}
                  type="button"
                  className={`filter-chip${stateFilter === tab.id ? " active" : ""}`}
                  onClick={() => setStateFilter(tab.id)}
                  data-testid={`pdm-filter-${tab.id}`}
                >
                  {tab.label}
                </button>
              ))}
            </div>
            )}
            {selectedPartId && (
              <label style={{ display: "inline-flex", alignItems: "center", gap: 5, fontSize: "var(--fs-xs)", cursor: "pointer", color: "var(--ink-secondary)" }}>
                <input
                  type="checkbox"
                  checked={partFilterOnly}
                  onChange={(e) => setPartFilterOnly(e.target.checked)}
                />
                <span>Only {selectedPartId}</span>
              </label>
            )}
            {canEditEng && (
              <button
                type="button"
                className="btn btn-primary"
                data-testid="pdm-upload-open-btn"
                onClick={() => {
                  setUploadLinkedId(selectedPartId);
                  setUploadDocNumber(selectedPartId ? `DRW-${selectedPartId}` : "");
                  setUploadEcoId("");
                  setUploadPdmState("in_work");
                  setUploadOpen(true);
                }}
              >
                <Upload size={13} />
                <span>Upload file</span>
              </button>
            )}
          </div>
        </div>

        {filteredFiles.length === 0 ? (
          <div className="card-body" style={{ fontSize: "var(--fs-sm)", color: "var(--ink-secondary)" }}>
            {engineeringFiles.length === 0
              ? "No CAD models or drawings in the vault yet. Upload a 3D model (STEP, 3MF, glTF/GLB, STL, or OBJ) or a PDF drawing to track its revisions and release."
              : scopedToPart && scopeFiles.length === 0
                ? `No files for ${selectedPartId} yet.`
                : "No files in this state."}
          </div>
        ) : (
          <div className="table-wrap">
            <table className="data-table stack-on-phone">
              <thead>
                <tr>
                  <th>Document</th>
                  <th>Revision</th>
                  <th>Lifecycle</th>
                  <th>Lock</th>
                  <th className="align-right">Actions</th>
                </tr>
              </thead>
              <tbody>
                {filteredFiles.map((f) => {
                  const st = resolvePdmStateMeta(f.pdm_state);
                  const is3d = isCadModelFilename(f.filename);
                  const isPdf = isPdfFile(f);
                  const isBusy = busyFileId === f.file_id;
                  const isCheckedOut = Boolean(f.checked_out_by || f.checked_out_by_name);
                  const checkedOutLabel = isCheckedOut
                    ? formatPdmActor(f.checked_out_by_name, f.checked_out_by, memberDisplayById)
                    : "";
                  const isActive3d = active3dFileId === f.file_id;
                  const revText = formatRevDisplay(f.revision);

                  // Build restrained RowActionMenu: max 1–2 inline + overflow
                  let primary: RowActionItem | undefined;
                  let secondary: RowActionItem | undefined;
                  const overflow: RowActionItem[] = [];

                  if (isPdf) {
                    primary = {
                      label: "View PDF",
                      onClick: () => setViewerPdfFile(f),
                      testId: `pdm-balloon-pdf-btn-${f.file_id}`,
                    };
                  } else if (is3d) {
                    primary = {
                      label: isActive3d ? "Viewing 3D" : "View 3D",
                      onClick: () => onLoad3dFile(f),
                      testId: `pdm-view-3d-btn-${f.file_id}`,
                    };
                  }

                  const checkinItem: RowActionItem | null =
                    isCheckedOut && st.norm !== "released" && canEditEng
                      ? {
                          label: "Check in",
                          disabled: isBusy,
                          onClick: () => openCheckinModal(f),
                          testId: `pdm-checkin-btn-${f.file_id}`,
                        }
                      : null;

                  const checkoutItem: RowActionItem | null =
                    !isCheckedOut && st.norm !== "released" && st.norm !== "obsolete" && canEditEng
                      ? {
                          label: "Check out",
                          disabled: isBusy,
                          onClick: () => void handleCheckout(f),
                          testId: `pdm-checkout-btn-${f.file_id}`,
                        }
                      : null;

                  const reviseItem: RowActionItem | null =
                    (st.norm === "released" || st.norm === "obsolete") && canEditEng
                      ? {
                          label: "Revise",
                          disabled: isBusy,
                          onClick: () => void handleReviseFile(f),
                          testId: `pdm-revise-btn-${f.file_id}`,
                        }
                      : null;

                  const lifecyclePrimary = checkinItem ?? checkoutItem ?? reviseItem;
                  if (!primary && lifecyclePrimary) {
                    primary = lifecyclePrimary;
                  } else if (lifecyclePrimary) {
                    secondary = lifecyclePrimary;
                  }

                  if (!primary) {
                    primary = {
                      label: "References",
                      onClick: () => setReferencesFile(f),
                      testId: `pdm-references-btn-${f.file_id}`,
                    };
                  }

                  if (isCheckedOut && st.norm !== "released" && canEditEng) {
                    overflow.push({
                      label: "Undo check-out",
                      disabled: isBusy,
                      onClick: () => void handleUndoCheckout(f),
                      testId: `pdm-undo-checkout-btn-${f.file_id}`,
                    });
                  }

                  if (isCheckedOut && caps.is_admin) {
                    overflow.push({
                      label: "Force unlock (Admin)",
                      tone: "danger",
                      disabled: isBusy,
                      onClick: () => void handleForceUnlock(f),
                      testId: `pdm-force-unlock-btn-${f.file_id}`,
                    });
                  }

                  if (st.norm === "in_work" && canEditEng) {
                    overflow.push({
                      label: "Submit for review",
                      disabled: isBusy,
                      onClick: () => void handleTransition(f, "pending_approval"),
                      testId: `pdm-transition-pending_approval-${f.file_id}`,
                    });
                  }

                  if (st.norm === "pending_approval" && canReleaseOrObsolete) {
                    overflow.push({
                      label: "Release revision",
                      disabled: isBusy || isCheckedOut,
                      title: isCheckedOut ? "Check in file before releasing" : "Release controlled revision under an approved ECO",
                      onClick: () => openReleaseModal(f),
                      testId: `pdm-transition-released-${f.file_id}`,
                    });
                  }

                  if (st.norm === "released" && canReleaseOrObsolete) {
                    overflow.push({
                      label: "Mark obsolete",
                      tone: "danger",
                      disabled: isBusy,
                      onClick: () => void handleTransition(f, "obsolete"),
                      testId: `pdm-transition-obsolete-${f.file_id}`,
                    });
                  }

                  const needsDivider = overflow.length > 0;
                  if (primary.label !== "References") {
                    overflow.push({
                      label: "Contains / Where-Used",
                      dividerBefore: needsDivider,
                      onClick: () => setReferencesFile(f),
                      testId: `pdm-references-btn-${f.file_id}`,
                    });
                  }

                  overflow.push({
                    label: "Revision history",
                    dividerBefore: primary.label === "References" && needsDivider,
                    onClick: () => setHistoryFile(f),
                    testId: `pdm-history-btn-${f.file_id}`,
                  });

                  overflow.push({
                    label: downloadingFileId === f.file_id ? "Downloading…" : "Download",
                    disabled: downloadingFileId === f.file_id,
                    onClick: () => onDownloadFile(f),
                    testId: `pdm-download-btn-${f.file_id}`,
                  });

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
                          status: { label: st.label, tone: st.tone },
                          deepLink: `bomcad://${activeTenant}/engineering/parts/pdm/${f.file_id}`,
                          sections: [
                            {
                              title: "Controlled Document Metadata",
                              items: [
                                { label: "Document #", value: f.doc_number || "—", mono: true },
                                { label: "Revision", value: revText, mono: true },
                                { label: "Lifecycle", value: st.label },
                                {
                                  label: "Check-Out Lock",
                                  value: isCheckedOut
                                    ? checkedOutLabel || "Checked out"
                                    : st.norm === "released"
                                      ? "Locked (Released)"
                                      : st.norm === "obsolete"
                                        ? "Locked (Obsolete)"
                                        : "Available",
                                  tone: isCheckedOut
                                    ? "orange"
                                    : st.norm === "released" || st.norm === "obsolete"
                                      ? undefined
                                      : "green",
                                },
                                { label: "Linked Part", value: f.linked_entity_id || "—", mono: true },
                                { label: "Size", value: `${(f.size_bytes / 1024).toFixed(1)} KB`, mono: true },
                                { label: "Checksum", value: `${f.sha256.slice(0, 16)}…`, mono: true },
                                ...(f.eco_id ? [{ label: "Linked ECO", value: f.eco_id, mono: true }] : []),
                              ],
                            },
                          ],
                        })
                      }
                    >
                      <td className="lead-on-phone">
                        <div style={{ display: "flex", alignItems: "center", gap: 6, flexWrap: "wrap" }}>
                          {f.doc_number && (
                            <span className="mono cell-focal" style={{ color: "var(--accent-ink)" }}>
                              {f.doc_number}
                            </span>
                          )}
                          <span className="cell-focal">{f.filename}</span>
                          {f.linked_entity_id && f.linked_entity_id !== selectedPartId && <RecordLink kind="part" id={f.linked_entity_id} />}
                        </div>
                        <div className="cell-muted" style={{ fontSize: "var(--fs-xs)" }}>
                          {(f.size_bytes / 1024).toFixed(1)} KB
                          {f.uploaded_at ? ` · ${formatShortDate(f.uploaded_at)}` : ""}
                          {f.eco_id && (
                            <>
                              {" · "}
                              <RecordLink kind="eco" id={f.eco_id} />
                            </>
                          )}
                        </div>
                      </td>
                      <td className="mono nowrap" data-label="Revision" data-testid={`pdm-rev-${f.file_id}`}>
                        {revText}
                      </td>
                      <td data-label="Lifecycle">
                        <span
                          className={`status-signal ${st.signalClass}`}
                          data-testid={`pdm-state-badge-${f.file_id}`}
                        >
                          <span className="dot" />
                          <span>{st.label}</span>
                        </span>
                      </td>
                      <td data-label="Lock">
                        {isCheckedOut ? (
                          <span className="status-signal warn" data-testid={`pdm-checked-out-${f.file_id}`}>
                            <Lock size={12} />
                            <span>{checkedOutLabel || "Checked out"}</span>
                          </span>
                        ) : st.norm === "released" ? (
                          <span className="status-signal neutral" data-testid={`pdm-locked-released-${f.file_id}`}>
                            <Lock size={12} />
                            <span>Locked</span>
                          </span>
                        ) : st.norm === "obsolete" ? (
                          <span className="status-signal neutral" data-testid={`pdm-locked-obsolete-${f.file_id}`}>
                            <Lock size={12} />
                            <span>Locked</span>
                          </span>
                        ) : null}
                      </td>
                      <td className="align-right row-actions" onClick={(e) => e.stopPropagation()}>
                        <RowActionMenu
                          primary={primary}
                          secondary={secondary}
                          overflow={overflow}
                          menuLabel={`Actions for ${f.filename}`}
                        />
                      </td>
                    </tr>
                  );
                })}
              </tbody>
            </table>
          </div>
        )}
      </div>

      {/* Upload Controlled PDM File Modal — strictly blocks direct upload into Released */}
      <DrawerModal
        open={uploadOpen}
        onClose={() => setUploadOpen(false)}
        title="Upload Controlled Drawing or CAD File"
        subtitle="New files enter as In work or Pending review and are released through ECO approval."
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
              disabled={uploading || !uploadFileObj || !canEditEng}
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
          <label className="field">
            <span>Select File (PDF, STEP, 3MF, glTF/GLB, STL, OBJ, or DXF)</span>
            <input
              type="file"
              className="input"
              accept={PDM_VAULT_FILE_ACCEPT}
              onChange={(e) => setUploadFileObj(e.target.files?.[0] ?? null)}
              data-testid="pdm-upload-file-input"
            />
          </label>
          <div style={{ display: "grid", gridTemplateColumns: "1fr 90px 1fr", gap: 8 }}>
            <label className="field">
              <span>Document Number</span>
              <input
                className="input mono"
                placeholder="DRW-1001"
                value={uploadDocNumber}
                onChange={(e) => setUploadDocNumber(e.target.value)}
                data-testid="pdm-upload-doc-input"
              />
            </label>
            <label className="field">
              <span>Revision</span>
              <input
                className="input mono"
                placeholder="A"
                value={uploadRevision}
                onChange={(e) => setUploadRevision(e.target.value)}
                data-testid="pdm-upload-rev-input"
              />
            </label>
            <label className="field">
              <span>Initial Lifecycle</span>
              <select
                className="select"
                value={uploadPdmState}
                onChange={(e) =>
                  setUploadPdmState(
                    e.target.value === "pending_approval" ? "pending_approval" : "in_work",
                  )
                }
                data-testid="pdm-upload-state-select"
              >
                <option value="in_work">In work</option>
                <option value="pending_approval">Pending review</option>
              </select>
            </label>
          </div>
          <div style={{ display: "grid", gridTemplateColumns: "1fr 1fr", gap: 8 }}>
            <label className="field">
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
            <label className="field">
              <span>Linked Part ID</span>
              <input
                className="input mono"
                placeholder="e.g. PRT-MNT-401"
                value={uploadLinkedId}
                onChange={(e) => setUploadLinkedId(e.target.value)}
              />
            </label>
          </div>
          <label className="field">
            <span>Linked ECO (optional)</span>
            <select
              className="select"
              value={uploadEcoId}
              onChange={(e) => setUploadEcoId(e.target.value)}
              data-testid="pdm-upload-eco-select"
            >
              <option value="">None — link to an ECO later</option>
              {uploadEcoOptions.map((eco) => (
                <option key={eco.eco_id} value={eco.eco_id}>
                  {eco.eco_id} · {eco.title} ({formatStatusLabel(eco.status)})
                </option>
              ))}
            </select>
          </label>
        </form>
      </DrawerModal>

      {/* Release Controlled Revision ECO Picker Modal */}
      <DrawerModal
        open={Boolean(releaseTarget)}
        onClose={() => setReleaseTarget(null)}
        title={
          releaseTarget
            ? `Release Revision · ${releaseTarget.doc_number || releaseTarget.filename}`
            : "Release Revision"
        }
        subtitle="Controlled CAD models and 2D engineering drawings release under an Approved or Implemented ECO."
        variant="modal"
        width="sm"
        testId="pdm-release-modal"
        footer={
          <div style={{ display: "flex", justifyContent: "flex-end", gap: 8 }}>
            <button type="button" className="btn" onClick={() => setReleaseTarget(null)}>
              Cancel
            </button>
            <button
              type="submit"
              form="pdm-release-form"
              className="btn btn-primary"
              disabled={
                !releaseTarget ||
                !releaseEcoId.trim() ||
                busyFileId === releaseTarget.file_id ||
                !canReleaseOrObsolete
              }
              data-testid="pdm-release-confirm-btn"
            >
              <ShieldCheck size={13} />
              <span>
                {releaseTarget && busyFileId === releaseTarget.file_id
                  ? "Releasing…"
                  : "Release Revision"}
              </span>
            </button>
          </div>
        }
      >
        <form
          id="pdm-release-form"
          onSubmit={(e) => void handleConfirmRelease(e)}
          style={{ display: "flex", flexDirection: "column", gap: 12 }}
        >
          {releaseTarget && (
            <div
              style={{
                padding: "8px 10px",
                borderRadius: "var(--radius-sm)",
                border: "1px solid var(--border-hairline)",
                background: "var(--bg-panel)",
                fontSize: "var(--fs-xs)",
                display: "flex",
                flexWrap: "wrap",
                gap: 6,
                alignItems: "center",
              }}
            >
              <strong className="mono">{releaseTarget.filename}</strong>
              <span className="badge badge-neutral mono">
                {formatRevDisplay(releaseTarget.revision)}
              </span>
              {releaseTarget.linked_entity_id && (
                <span className="badge badge-neutral mono">
                  {releaseTarget.linked_entity_id}
                </span>
              )}
              {releaseTarget.eco_id && (
                <span className="badge badge-teal mono">
                  Linked {releaseTarget.eco_id}
                </span>
              )}
            </div>
          )}

          {ecosQuery.isLoading ? (
            <div style={{ fontSize: "var(--fs-sm)", color: "var(--ink-secondary)" }}>
              Loading approved ECOs…
            </div>
          ) : approvedEcos.length === 0 ? (
            <div
              className="banner banner-warn"
              data-testid="pdm-release-no-eco-banner"
              style={{ flexDirection: "column", alignItems: "flex-start", gap: 8 }}
            >
              <div style={{ fontSize: "var(--fs-xs)", color: "var(--ink-primary)" }}>
                <strong>No approved ECO is available yet.</strong>{" "}
                {releaseLinkedEco
                  ? `${releaseLinkedEco.eco_id} (${releaseLinkedEco.title}) is currently ${formatStatusLabel(releaseLinkedEco.status)}. Approve or implement it in Changes & ECO before releasing this revision.`
                  : "Approve or implement an Engineering Change Order for this part in Changes & ECO before releasing this controlled revision."}
              </div>
              <button
                type="button"
                className="btn btn-primary"
                data-testid="pdm-release-open-eco-btn"
                onClick={() => {
                  setReleaseTarget(null);
                  if (releaseLinkedEco) openRecord("eco", releaseLinkedEco.eco_id);
                  else navigate("eng.eco");
                }}
              >
                <ExternalLink size={12} />
                <span>{releaseLinkedEco ? `Open ${releaseLinkedEco.eco_id}` : "Open Changes & ECO"}</span>
              </button>
            </div>
          ) : (
            <>
              {releaseTarget?.linked_entity_id && matchingApprovedEcos.length === 0 && (
                <div
                  className="banner banner-warn"
                  data-testid="pdm-release-part-mismatch-banner"
                  style={{ flexDirection: "column", alignItems: "flex-start", gap: 6 }}
                >
                  <div style={{ fontSize: "var(--fs-xs)", color: "var(--ink-primary)" }}>
                    No approved ECO currently references{" "}
                    <strong className="mono">{releaseTarget.linked_entity_id}</strong>.
                    {releaseLinkedEco && !isEcoApprovedOrImplemented(releaseLinkedEco.status)
                      ? ` Linked ${releaseLinkedEco.eco_id} is ${formatStatusLabel(releaseLinkedEco.status)}.`
                      : " Approve an ECO for this part in Changes & ECO if release is rejected."}
                  </div>
                  <button
                    type="button"
                    className="btn"
                    style={{ padding: "3px 8px", fontSize: "var(--fs-xs)" }}
                    data-testid="pdm-release-open-eco-btn"
                    onClick={() => {
                      setReleaseTarget(null);
                      if (releaseLinkedEco) openRecord("eco", releaseLinkedEco.eco_id);
                      else navigate("eng.eco");
                    }}
                  >
                    <ExternalLink size={11} />
                    <span>{releaseLinkedEco ? `Open ${releaseLinkedEco.eco_id}` : "Open Changes & ECO"}</span>
                  </button>
                </div>
              )}

              <label className="field">
                <span>Authorizing ECO (Approved or Implemented)</span>
                <select
                  className="select"
                  value={releaseEcoId}
                  onChange={(e) => {
                    setReleaseEcoTouched(true);
                    setReleaseEcoId(e.target.value);
                  }}
                  data-testid="pdm-release-eco-select"
                >
                  <option value="">Choose authorizing ECO…</option>
                  {matchingApprovedEcos.length > 0 && otherApprovedEcos.length > 0 ? (
                    <>
                      <optgroup label="Matching Part / File ECOs">
                        {matchingApprovedEcos.map((eco) => (
                          <option key={eco.eco_id} value={eco.eco_id}>
                            {eco.eco_id} · {eco.title} ({formatStatusLabel(eco.status)})
                          </option>
                        ))}
                      </optgroup>
                      <optgroup label="Other Approved ECOs">
                        {otherApprovedEcos.map((eco) => (
                          <option key={eco.eco_id} value={eco.eco_id}>
                            {eco.eco_id} · {eco.part_id} · {eco.title} ({formatStatusLabel(eco.status)})
                          </option>
                        ))}
                      </optgroup>
                    </>
                  ) : (
                    (matchingApprovedEcos.length > 0 ? matchingApprovedEcos : approvedEcos).map((eco) => (
                      <option key={eco.eco_id} value={eco.eco_id}>
                        {eco.eco_id} · {eco.title} ({formatStatusLabel(eco.status)})
                      </option>
                    ))
                  )}
                </select>
              </label>

              <label className="field">
                <span>Release Note (optional)</span>
                <input
                  className="input"
                  placeholder="Released per approved ECO sign-off"
                  value={releaseNote}
                  onChange={(e) => setReleaseNote(e.target.value)}
                  data-testid="pdm-release-note-input"
                />
              </label>
            </>
          )}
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
              disabled={!checkinTarget || busyFileId === checkinTarget.file_id || !canEditEng}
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
          <label style={{ display: "inline-flex", alignItems: "center", gap: 6, fontSize: "var(--fs-sm)", cursor: "pointer" }}>
            <input
              type="checkbox"
              checked={checkinIncrementRev}
              onChange={(e) => setCheckinIncrementRev(e.target.checked)}
              data-testid="pdm-checkin-bump-rev"
            />
            <span>Automatically bump revision (e.g. A → B)</span>
          </label>
          <div style={{ display: "grid", gridTemplateColumns: "1fr 1fr", gap: 8 }}>
            <label className="field">
              <span>Explicit Rev (optional)</span>
              <input
                className="input mono"
                placeholder="Leave blank to auto-bump"
                value={checkinExplicitRev}
                onChange={(e) => setCheckinExplicitRev(e.target.value)}
              />
            </label>
            <label className="field">
              <span>Linked ECO (optional)</span>
              <input
                className="input mono"
                placeholder="ECO-2026-01"
                value={checkinEcoId}
                onChange={(e) => setCheckinEcoId(e.target.value)}
              />
            </label>
          </div>
          <label className="field">
            <span>Document Number</span>
            <input
              className="input mono"
              value={checkinDocNumber}
              onChange={(e) => setCheckinDocNumber(e.target.value)}
            />
          </label>
          <label className="field">
            <span>New version of the file (optional)</span>
            <input
              type="file"
              className="input"
              accept={PDM_VAULT_FILE_ACCEPT}
              onChange={(e) => setCheckinNewFile(e.target.files?.[0] ?? null)}
              data-testid="pdm-checkin-file-input"
            />
          </label>
          <label className="field">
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

      {/* Contains / Where-Used CAD File References Modal */}
      <DrawerModal
        open={Boolean(referencesFile)}
        onClose={() => setReferencesFile(null)}
        title={
          referencesFile
            ? `Contains & Where-Used · ${referencesFile.doc_number || referencesFile.filename}`
            : "File References"
        }
        subtitle="Parent assemblies and child CAD/drawing files linked via BOM structure and explicit vault references."
        variant="modal"
        width="md"
        testId="pdm-references-modal"
      >
        {referencesQuery.isLoading ? (
          <div style={{ fontSize: "var(--fs-sm)", color: "var(--ink-secondary)" }}>
            Loading file references…
          </div>
        ) : (
          <div style={{ display: "flex", flexDirection: "column", gap: 14 }}>
            <div>
              <div style={{ display: "flex", alignItems: "center", gap: 6, marginBottom: 6 }}>
                <Link2 size={13} style={{ color: "var(--accent-ink)" }} />
                <strong style={{ fontSize: "var(--fs-sm)" }}>
                  Contains — Child References ({containsRefs.length})
                </strong>
              </div>
              {containsRefs.length === 0 ? (
                <div style={{ fontSize: "var(--fs-xs)", color: "var(--ink-muted)" }}>
                  No child files or sub-components referenced by this file.
                </div>
              ) : (
                <div className="table-wrap">
                  <table className="data-table">
                    <thead>
                      <tr>
                        <th>File / Part</th>
                        <th>Revision</th>
                        <th>Lifecycle</th>
                      </tr>
                    </thead>
                    <tbody>
                      {containsRefs.map((ref, idx) => {
                        const refSt = resolvePdmStateMeta(ref.pdm_state);
                        return (
                          <tr key={`${ref.file_id ?? ref.part_id ?? "c"}-${idx}`}>
                            <td>
                              <div className="cell-focal">{ref.filename || ref.part_id || "—"}</div>
                              {ref.part_id && ref.filename && (
                                <div className="mono cell-muted" style={{ fontSize: "var(--fs-xs)" }}>
                                  <RecordLink kind="part" id={ref.part_id} onOpen={() => setReferencesFile(null)} />
                                  {ref.qty_per ? ` · ${ref.qty_per} ${ref.unit || "ea"}` : ""}
                                </div>
                              )}
                            </td>
                            <td className="mono nowrap">{formatRevDisplay(ref.revision)}</td>
                            <td>
                              <span className={`status-signal ${refSt.signalClass}`}>
                                <span className="dot" />
                                <span>{refSt.label}</span>
                              </span>
                            </td>
                          </tr>
                        );
                      })}
                    </tbody>
                  </table>
                </div>
              )}
            </div>

            <div>
              <div style={{ display: "flex", alignItems: "center", gap: 6, marginBottom: 6 }}>
                <GitBranch size={13} style={{ color: "var(--accent-ink)" }} />
                <strong style={{ fontSize: "var(--fs-sm)" }}>
                  Where-Used — Parent References ({whereUsedRefs.length})
                </strong>
              </div>
              {whereUsedRefs.length === 0 ? (
                <div style={{ fontSize: "var(--fs-xs)", color: "var(--ink-muted)" }}>
                  Not referenced by any parent assembly file in the vault.
                </div>
              ) : (
                <div className="table-wrap">
                  <table className="data-table">
                    <thead>
                      <tr>
                        <th>Parent File / Part</th>
                        <th>Revision</th>
                        <th>Lifecycle</th>
                      </tr>
                    </thead>
                    <tbody>
                      {whereUsedRefs.map((ref, idx) => {
                        const refSt = resolvePdmStateMeta(ref.pdm_state);
                        return (
                          <tr key={`${ref.file_id ?? ref.part_id ?? "w"}-${idx}`}>
                            <td>
                              <div className="cell-focal">{ref.filename || ref.part_id || "—"}</div>
                              {ref.part_id && ref.filename && (
                                <div className="mono cell-muted" style={{ fontSize: "var(--fs-xs)" }}>
                                  <RecordLink kind="part" id={ref.part_id} onOpen={() => setReferencesFile(null)} />
                                  {ref.qty_per ? ` · ${ref.qty_per} ${ref.unit || "ea"}` : ""}
                                </div>
                              )}
                            </td>
                            <td className="mono nowrap">{formatRevDisplay(ref.revision)}</td>
                            <td>
                              <span className={`status-signal ${refSt.signalClass}`}>
                                <span className="dot" />
                                <span>{refSt.label}</span>
                              </span>
                            </td>
                          </tr>
                        );
                      })}
                    </tbody>
                  </table>
                </div>
              )}
            </div>
          </div>
        )}
      </DrawerModal>

      {/* File Revision History Modal */}
      <DrawerModal
        open={Boolean(historyFile)}
        onClose={() => setHistoryFile(null)}
        title={historyFile ? `Revision History · ${historyFile.doc_number || historyFile.filename}` : "Revision History"}
        subtitle="Every revision of this file, newest first."
        variant="modal"
        width="md"
        testId="pdm-history-modal"
      >
        {historyQuery.isLoading ? (
          <div style={{ fontSize: "var(--fs-sm)", color: "var(--ink-secondary)" }}>Loading revision history…</div>
        ) : (
          <div className="table-wrap">
            <table className="data-table">
              <thead>
                <tr>
                  <th>Revision</th>
                  <th>File</th>
                  <th>Lifecycle</th>
                  <th>Uploaded</th>
                  <th>ECO</th>
                </tr>
              </thead>
              <tbody>
                {(historyQuery.data?.history ?? []).map((h) => {
                  const st = resolvePdmStateMeta(h.pdm_state);
                  return (
                    <tr key={h.file_id}>
                      <td className="mono nowrap" style={{ fontWeight: 600 }}>
                        {formatRevDisplay(h.revision)}
                      </td>
                      <td>
                        <div className="cell-focal">{h.filename}</div>
                        <div className="mono cell-muted" style={{ fontSize: "var(--fs-xs)" }}>
                          {h.sha256.slice(0, 12)}…
                        </div>
                      </td>
                      <td>
                        <span className={`status-signal ${st.signalClass}`}>
                          <span className="dot" />
                          <span>{st.label}</span>
                        </span>
                      </td>
                      <td className="mono nowrap" style={{ fontSize: "var(--fs-xs)" }}>
                        {h.uploaded_at ? formatShortDate(h.uploaded_at, true) : "—"}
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
