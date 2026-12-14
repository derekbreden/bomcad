import { useEffect, useMemo, useRef, useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import {
  ArrowLeftRight,
  CheckCircle2,
  ChevronLeft,
  ChevronRight,
  Columns2,
  Crosshair,
  Download,
  GitCompare,
  Layers,
  MessageSquarePlus,
  MousePointerClick,
  Plus,
  RotateCcw,
  Trash2,
  ZoomIn,
  ZoomOut,
} from "lucide-react";
import { bomcadApi } from "../../api/client";
import { DrawerModal } from "../../components/DrawerModal";
import { formatEnumLabel, formatPdmState, formatStatusLabel } from "../../lib/enumLabels";
import { useAppState, useCapabilities } from "../../state/AppStateContext";
import type {
  DrawingBalloonDto,
  EcoRecordDto,
  QualityPlanDto,
  TenantFileMeta,
} from "../../types/domain";

type DrawingRedlineKind = "callout" | "revision_cloud" | "note" | "dimension_mark";

interface DrawingRedlineDto {
  redline_id: string;
  file_id: string;
  company?: string;
  kind: DrawingRedlineKind | string;
  page: number;
  x: number;
  y: number;
  width?: number | null;
  height?: number | null;
  points?: Array<[number, number]> | null;
  label?: string | null;
  text: string;
  color?: string | null;
  eco_id?: string | null;
  characteristic_no?: number | null;
  status: string;
  author_id?: string;
  author_name?: string;
  created_at?: string;
  updated_at?: string;
  resolved_by_name?: string | null;
  resolved_at?: string | null;
  resolution_note?: string | null;
}

interface DrawingCompareFileMeta {
  file_id: string;
  filename: string;
  revision?: string | null;
  sha256?: string;
  byte_size?: number;
  pdm_state?: string | null;
}

interface DrawingCompareChangedBalloon {
  balloon_no: number;
  before?: DrawingBalloonDto;
  after?: DrawingBalloonDto;
  changed_fields?: string[];
}

interface DrawingCompareResult {
  before?: DrawingCompareFileMeta;
  after?: DrawingCompareFileMeta;
  content_changed?: boolean;
  balloon_diff?: {
    added?: DrawingBalloonDto[];
    removed?: DrawingBalloonDto[];
    changed?: DrawingCompareChangedBalloon[];
    unchanged_count?: number;
  };
  redlines?: {
    before?: DrawingRedlineDto[];
    after?: DrawingRedlineDto[];
    open_before_count?: number;
    open_after_count?: number;
    resolved_after_count?: number;
  };
  linked_eco_ids?: string[];
  summary?: string;
}

const REDLINE_KIND_OPTIONS: Array<{ value: DrawingRedlineKind; label: string; shortTag: string }> = [
  { value: "callout", label: "Callout", shortTag: "CO" },
  { value: "revision_cloud", label: "Revision Cloud", shortTag: "RC" },
  { value: "note", label: "Note", shortTag: "NT" },
  { value: "dimension_mark", label: "Dimension Mark", shortTag: "DM" },
];

function formatRedlineKindLabel(kind?: string | null): string {
  const k = (kind ?? "").trim().toLowerCase();
  const match = REDLINE_KIND_OPTIONS.find((opt) => opt.value === k);
  return match ? match.label : formatEnumLabel(k);
}

function redlineKindShortTag(kind?: string | null): string {
  const k = (kind ?? "").trim().toLowerCase();
  const match = REDLINE_KIND_OPTIONS.find((opt) => opt.value === k);
  return match ? match.shortTag : "RL";
}

function formatChangedFieldLabel(field: string): string {
  switch (field.trim().toLowerCase()) {
    case "label":
      return "Label";
    case "characteristic_id":
      return "Characteristic";
    case "plan_id":
      return "Inspection Plan";
    case "page":
      return "Page";
    case "x_pct":
      return "X Position";
    case "y_pct":
      return "Y Position";
    default:
      return formatEnumLabel(field);
  }
}

function formatByteSize(bytes?: number): string {
  if (!bytes || !Number.isFinite(bytes)) return "—";
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`;
  return `${(bytes / (1024 * 1024)).toFixed(2)} MB`;
}

function isPdfLikeFile(f: TenantFileMeta): boolean {
  const name = (f.filename ?? "").toLowerCase();
  const mime = (f.mime_type ?? "").toLowerCase();
  return name.endsWith(".pdf") || mime.includes("pdf");
}

function formatRevDisplay(rev?: string | null): string {
  const cleaned = (rev ?? "").trim();
  return cleaned ? `Rev ${cleaned}` : "—";
}

export interface DrawingViewerModalProps {
  file: TenantFileMeta | null;
  onClose: () => void;
  initialTab?: "balloons" | "redlines" | "compare";
  initialCompareBeforeId?: string;
  initialCompareAfterId?: string;
  initialCompareLayout?: "overlay" | "side_by_side";
}

export function DrawingViewerModal({
  file,
  onClose,
  initialTab,
  initialCompareBeforeId,
  initialCompareAfterId,
  initialCompareLayout,
}: DrawingViewerModalProps) {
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
  const [interactionMode, setInteractionMode] = useState<"balloon" | "redline" | "scroll">("balloon");
  const [sideTab, setSideTab] = useState<"balloons" | "redlines" | "compare">(initialTab ?? "balloons");
  const [compareLayout, setCompareLayout] = useState<"overlay" | "side_by_side">(
    initialCompareLayout ?? "overlay",
  );
  const [compareBeforeBlobUrl, setCompareBeforeBlobUrl] = useState<string | null>(null);
  const [compareAfterBlobUrl, setCompareAfterBlobUrl] = useState<string | null>(null);
  const [loadingComparePdfs, setLoadingComparePdfs] = useState(false);

  // Pending balloon placement and editor state
  const [selectedBalloonId, setSelectedBalloonId] = useState<string | null>(null);
  const [draftX, setDraftX] = useState<number | null>(null);
  const [draftY, setDraftY] = useState<number | null>(null);
  const [draftBalloonNo, setDraftBalloonNo] = useState<string>("");
  const [draftLabel, setDraftLabel] = useState<string>("");
  const [draftPlanId, setDraftPlanId] = useState<string>("");
  const [draftCharId, setDraftCharId] = useState<string>("");
  const [savingBalloon, setSavingBalloon] = useState(false);
  const [deletingId, setDeletingId] = useState<string | null>(null);

  // Redline placement, filter, and mutation state
  const [selectedRedlineId, setSelectedRedlineId] = useState<string | null>(null);
  const [redlineFilter, setRedlineFilter] = useState<"all" | "open" | "resolved">("all");
  const [draftRedlineKind, setDraftRedlineKind] = useState<DrawingRedlineKind>("callout");
  const [draftRedlineX, setDraftRedlineX] = useState<number | null>(null);
  const [draftRedlineY, setDraftRedlineY] = useState<number | null>(null);
  const [draftRedlineLabel, setDraftRedlineLabel] = useState("");
  const [draftRedlineText, setDraftRedlineText] = useState("");
  const [draftRedlineEcoId, setDraftRedlineEcoId] = useState("");
  const [savingRedline, setSavingRedline] = useState(false);
  const [busyRedlineId, setBusyRedlineId] = useState<string | null>(null);

  // Revision comparison selection
  const [compareBeforeId, setCompareBeforeId] = useState("");
  const [compareAfterId, setCompareAfterId] = useState("");

  const canvasRef = useRef<HTMLDivElement | null>(null);

  const balloonsQuery = useQuery({
    queryKey: ["drawing-balloons", activeTenant, file?.file_id],
    queryFn: () => bomcadApi.listDrawingBalloons(activeTenant, file!.file_id, activeCompany),
    enabled: Boolean(file) && liveAuthenticated,
    retry: false,
  });

  const redlinesQuery = useQuery({
    queryKey: ["drawing-redlines", activeTenant, file?.file_id],
    queryFn: () => bomcadApi.listFileRedlines(activeTenant, file!.file_id),
    enabled: Boolean(file) && liveAuthenticated,
    retry: false,
  });

  const plansQuery = useQuery({
    queryKey: ["quality-plans", activeTenant],
    queryFn: () => bomcadApi.listQualityPlans(activeTenant, { company: activeCompany }),
    enabled: Boolean(file) && liveAuthenticated,
    retry: false,
  });

  const tenantFilesQuery = useQuery({
    queryKey: ["tenant-files", activeTenant],
    queryFn: () => bomcadApi.listTenantFiles(activeTenant),
    enabled: Boolean(file) && liveAuthenticated,
    retry: false,
  });

  const ecosQuery = useQuery({
    queryKey: ["ecm-ecos", activeTenant],
    queryFn: () => bomcadApi.listEcos(activeTenant, { company: activeCompany }),
    enabled: Boolean(file) && liveAuthenticated,
    retry: false,
  });

  const canRunCompare =
    Boolean(file) &&
    liveAuthenticated &&
    sideTab === "compare" &&
    Boolean(compareBeforeId) &&
    Boolean(compareAfterId) &&
    compareBeforeId !== compareAfterId;

  const compareQuery = useQuery({
    queryKey: ["drawing-compare", activeTenant, compareBeforeId, compareAfterId],
    queryFn: () => bomcadApi.compareDrawings(activeTenant, compareBeforeId, compareAfterId),
    enabled: canRunCompare,
    retry: false,
  });

  const balloons: DrawingBalloonDto[] = balloonsQuery.data?.balloons ?? [];
  const plans: QualityPlanDto[] = plansQuery.data?.plans ?? [];
  const ecos: EcoRecordDto[] = useMemo(
    () => (Array.isArray(ecosQuery.data?.ecos) ? ecosQuery.data.ecos : []),
    [ecosQuery.data],
  );
  const redlines: DrawingRedlineDto[] = useMemo(() => {
    const raw = redlinesQuery.data?.redlines;
    return Array.isArray(raw) ? (raw as DrawingRedlineDto[]) : [];
  }, [redlinesQuery.data]);

  const openRedlineCount = useMemo(
    () => redlines.filter((r) => String(r.status ?? "open").toLowerCase() !== "resolved").length,
    [redlines],
  );

  const filteredRedlines = useMemo(() => {
    if (redlineFilter === "all") return redlines;
    return redlines.filter((r) => {
      const resolved = String(r.status ?? "open").toLowerCase() === "resolved";
      return redlineFilter === "resolved" ? resolved : !resolved;
    });
  }, [redlines, redlineFilter]);

  const pageBalloons = useMemo(
    () => balloons.filter((b) => (b.page || 1) === page).sort((a, b) => a.balloon_no - b.balloon_no),
    [balloons, page],
  );

  const pageRedlines = useMemo(
    () => redlines.filter((r) => (r.page || 1) === page),
    [redlines, page],
  );

  const drawingFiles = useMemo<TenantFileMeta[]>(() => {
    const all = Array.isArray(tenantFilesQuery.data?.files) ? tenantFilesQuery.data.files : [];
    const pdfs = all.filter(isPdfLikeFile);
    if (file && !pdfs.some((f) => f.file_id === file.file_id)) {
      pdfs.unshift(file);
    }
    const entityId = file?.linked_entity_id ?? "";
    return pdfs.sort((a, b) => {
      const aMatch = entityId && a.linked_entity_id === entityId ? 0 : 1;
      const bMatch = entityId && b.linked_entity_id === entityId ? 0 : 1;
      if (aMatch !== bMatch) return aMatch - bMatch;
      return (a.filename || "").localeCompare(b.filename || "");
    });
  }, [tenantFilesQuery.data, file]);

  const compareData = (compareQuery.data ?? null) as DrawingCompareResult | null;
  const selectedPlan = plans.find((p) => p.plan_id === draftPlanId) ?? null;
  const compareBeforeFile = drawingFiles.find((f) => f.file_id === compareBeforeId) ?? null;
  const compareAfterFile = drawingFiles.find((f) => f.file_id === compareAfterId) ?? null;
  const isSideBySideCompare = sideTab === "compare" && compareLayout === "side_by_side";

  useEffect(() => {
    if (!file) return;
    setSideTab(initialTab ?? "balloons");
    setCompareLayout(initialCompareLayout ?? "overlay");
  }, [file?.file_id, initialTab, initialCompareLayout]);

  // Initialize revision compare dropdowns when opening a file or loading sibling files
  useEffect(() => {
    if (!file) return;
    const preferredAfter =
      initialCompareAfterId && drawingFiles.some((f) => f.file_id === initialCompareAfterId)
        ? initialCompareAfterId
        : file.file_id;
    setCompareAfterId(preferredAfter);
    if (
      initialCompareBeforeId &&
      initialCompareBeforeId !== preferredAfter &&
      drawingFiles.some((f) => f.file_id === initialCompareBeforeId)
    ) {
      setCompareBeforeId(initialCompareBeforeId);
      return;
    }
    const sibling = drawingFiles.find(
      (f) =>
        f.file_id !== preferredAfter &&
        ((file.linked_entity_id && f.linked_entity_id === file.linked_entity_id) ||
          f.filename === file.filename),
    );
    const fallback = drawingFiles.find((f) => f.file_id !== preferredAfter);
    setCompareBeforeId((prev) => {
      if (prev && prev !== preferredAfter && drawingFiles.some((f) => f.file_id === prev)) {
        return prev;
      }
      return sibling?.file_id ?? fallback?.file_id ?? "";
    });
  }, [file, drawingFiles, initialCompareBeforeId, initialCompareAfterId]);

  // Fetch authenticated PDF binaries for side-by-side revision compare
  useEffect(() => {
    if (!file || !liveAuthenticated || !isSideBySideCompare) {
      setCompareBeforeBlobUrl(null);
      setCompareAfterBlobUrl(null);
      setLoadingComparePdfs(false);
      return;
    }
    let cancelled = false;
    const createdUrls: string[] = [];

    const loadSlot = async (targetId: string): Promise<string | null> => {
      if (!targetId) return null;
      if (targetId === file.file_id) return pdfBlobUrl;
      const buf = await bomcadApi.fetchBinary(bomcadApi.getTenantFileUrl(activeTenant, targetId));
      const url = URL.createObjectURL(new Blob([buf], { type: "application/pdf" }));
      createdUrls.push(url);
      return url;
    };

    setLoadingComparePdfs(true);
    void (async () => {
      try {
        const [beforeUrl, afterUrl] = await Promise.all([
          loadSlot(compareBeforeId).catch(() => null),
          loadSlot(compareAfterId).catch(() => null),
        ]);
        if (!cancelled) {
          setCompareBeforeBlobUrl(beforeUrl);
          setCompareAfterBlobUrl(afterUrl);
        }
      } finally {
        if (!cancelled) setLoadingComparePdfs(false);
      }
    })();

    return () => {
      cancelled = true;
      for (const u of createdUrls) URL.revokeObjectURL(u);
    };
  }, [activeTenant, compareAfterId, compareBeforeId, file, isSideBySideCompare, liveAuthenticated, pdfBlobUrl]);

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
    setDraftRedlineX(null);
    setDraftRedlineY(null);
    setSelectedRedlineId(null);
    setDraftRedlineLabel("");
    setDraftRedlineText("");
    setDraftRedlineEcoId("");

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

  const isOverlayClickActive = interactionMode === "balloon" || interactionMode === "redline";

  const handleCanvasClick = (e: React.MouseEvent<HTMLDivElement>) => {
    if (!isOverlayClickActive || !canEditBalloons || !canvasRef.current) return;
    const rect = canvasRef.current.getBoundingClientRect();
    if (rect.width <= 0 || rect.height <= 0) return;
    const normX = Math.max(0, Math.min(1, (e.clientX - rect.left) / rect.width));
    const normY = Math.max(0, Math.min(1, (e.clientY - rect.top) / rect.height));
    if (interactionMode === "redline") {
      setSelectedRedlineId(null);
      setDraftRedlineX(Number(normX.toFixed(4)));
      setDraftRedlineY(Number(normY.toFixed(4)));
      setSideTab("redlines");
      return;
    }
    const xPct = normX * 100;
    const yPct = normY * 100;
    setSelectedBalloonId(null);
    setDraftX(Number(xPct.toFixed(2)));
    setDraftY(Number(yPct.toFixed(2)));
    setDraftBalloonNo(String(nextBalloonNumber));
    setSideTab("balloons");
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
      await Promise.all([
        queryClient.invalidateQueries({ queryKey: ["drawing-balloons", activeTenant, file.file_id] }),
        queryClient.invalidateQueries({ queryKey: ["drawing-compare", activeTenant] }),
      ]);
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
      await Promise.all([
        queryClient.invalidateQueries({ queryKey: ["drawing-balloons", activeTenant, file.file_id] }),
        queryClient.invalidateQueries({ queryKey: ["drawing-compare", activeTenant] }),
      ]);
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

  const handleCreateRedline = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!file || !canEditBalloons) return;
    const text = draftRedlineText.trim();
    if (!text) {
      pushToast({ tone: "warn", title: "Enter a note or markup description for this redline" });
      return;
    }
    const x = draftRedlineX ?? 0.5;
    const y = draftRedlineY ?? 0.5;
    setSavingRedline(true);
    try {
      await bomcadApi.createFileRedline(activeTenant, file.file_id, {
        company: activeCompany,
        kind: draftRedlineKind,
        page,
        x,
        y,
        ...(draftRedlineKind === "revision_cloud" ? { width: 0.16, height: 0.1 } : {}),
        ...(draftRedlineLabel.trim() ? { label: draftRedlineLabel.trim() } : {}),
        text,
        ...(draftRedlineEcoId.trim() ? { eco_id: draftRedlineEcoId.trim() } : {}),
      });
      await Promise.all([
        queryClient.invalidateQueries({ queryKey: ["drawing-redlines", activeTenant, file.file_id] }),
        queryClient.invalidateQueries({ queryKey: ["drawing-compare", activeTenant] }),
      ]);
      pushToast({
        tone: "ok",
        title: `Added ${formatRedlineKindLabel(draftRedlineKind)} redline`,
        detail: `${text} on page ${page}.`,
      });
      setDraftRedlineX(null);
      setDraftRedlineY(null);
      setDraftRedlineLabel("");
      setDraftRedlineText("");
      setDraftRedlineEcoId("");
    } catch (err) {
      reportApiError("Add drawing redline", err);
    } finally {
      setSavingRedline(false);
    }
  };

  const handleToggleRedlineStatus = async (r: DrawingRedlineDto) => {
    if (!file || !canEditBalloons) return;
    const nextStatus = String(r.status ?? "open").toLowerCase() === "resolved" ? "open" : "resolved";
    setBusyRedlineId(r.redline_id);
    try {
      await bomcadApi.patchFileRedline(activeTenant, file.file_id, r.redline_id, {
        company: activeCompany,
        status: nextStatus,
      });
      await Promise.all([
        queryClient.invalidateQueries({ queryKey: ["drawing-redlines", activeTenant, file.file_id] }),
        queryClient.invalidateQueries({ queryKey: ["drawing-compare", activeTenant] }),
      ]);
      pushToast({
        tone: "ok",
        title: nextStatus === "resolved" ? "Marked redline resolved" : "Reopened drawing redline",
      });
    } catch (err) {
      reportApiError("Update drawing redline", err);
    } finally {
      setBusyRedlineId(null);
    }
  };

  const handleDeleteRedline = async (r: DrawingRedlineDto) => {
    if (!file || !canEditBalloons) return;
    setBusyRedlineId(r.redline_id);
    try {
      await bomcadApi.deleteFileRedline(activeTenant, file.file_id, r.redline_id);
      await Promise.all([
        queryClient.invalidateQueries({ queryKey: ["drawing-redlines", activeTenant, file.file_id] }),
        queryClient.invalidateQueries({ queryKey: ["drawing-compare", activeTenant] }),
      ]);
      if (selectedRedlineId === r.redline_id) {
        setSelectedRedlineId(null);
      }
      pushToast({ tone: "ok", title: "Removed drawing redline" });
    } catch (err) {
      reportApiError("Delete drawing redline", err);
    } finally {
      setBusyRedlineId(null);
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
    setSideTab("balloons");
  };

  const selectExistingRedline = (r: DrawingRedlineDto) => {
    setPage(r.page || 1);
    setSelectedRedlineId(r.redline_id);
    setSideTab("redlines");
  };

  return (
    <DrawerModal
      open={Boolean(file)}
      onClose={onClose}
      title={file ? `2D Drawing & Markups · ${file.filename}` : "2D Drawing Viewer"}
      subtitle={
        file
          ? `${file.doc_number ? `Doc ${file.doc_number} · ` : ""}${formatRevDisplay(file.revision)} · ${formatPdmState(file.pdm_state)}`
          : undefined
      }
      variant="modal"
      width="xl"
      testId="drawing-viewer-modal"
      footer={
        <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", width: "100%", flexWrap: "wrap", gap: 8 }}>
          <span className="mono" style={{ fontSize: "var(--text-xs)", color: "var(--text-secondary)" }}>
            {balloons.length} balloon(s) · {openRedlineCount} open redline(s) ({redlines.length} total)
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

          {sideTab === "compare" ? (
            <div className="segmented" role="group" aria-label="Revision compare layout">
              <button
                type="button"
                className={compareLayout === "overlay" ? "active" : ""}
                onClick={() => setCompareLayout("overlay")}
                data-testid="drawing-compare-layout-overlay"
              >
                <Layers size={12} />
                <span>Sheet + Diff</span>
              </button>
              <button
                type="button"
                className={compareLayout === "side_by_side" ? "active" : ""}
                onClick={() => setCompareLayout("side_by_side")}
                data-testid="drawing-compare-layout-side-by-side"
              >
                <Columns2 size={12} />
                <span>Side-by-side</span>
              </button>
            </div>
          ) : (
            <div className="segmented" role="group" aria-label="Drawing interaction mode">
              <button
                type="button"
                className={interactionMode === "balloon" ? "active" : ""}
                onClick={() => {
                  setInteractionMode("balloon");
                  setSideTab("balloons");
                }}
                data-testid="drawing-place-balloon-mode-btn"
              >
                <Crosshair size={12} />
                <span>Place Balloons</span>
              </button>
              <button
                type="button"
                className={interactionMode === "redline" ? "active" : ""}
                onClick={() => {
                  setInteractionMode("redline");
                  setSideTab("redlines");
                }}
                data-testid="drawing-add-redline-mode-btn"
              >
                <MessageSquarePlus size={12} />
                <span>Add Redline</span>
              </button>
              <button
                type="button"
                className={interactionMode === "scroll" ? "active" : ""}
                onClick={() => setInteractionMode("scroll")}
              >
                <MousePointerClick size={12} />
                <span>Scroll PDF</span>
              </button>
            </div>
          )}
        </div>

        {/* Split Layout: PDF + Overlays (or Side-by-Side Compare) on Left, Tabbed Sidebar on Right */}
        <div
          style={{
            display: "grid",
            gridTemplateColumns: isSideBySideCompare
              ? "minmax(460px, 2fr) minmax(260px, 1fr)"
              : "minmax(340px, 1.4fr) minmax(270px, 1fr)",
            gap: 14,
            alignItems: "start",
          }}
        >
          {/* Left: Side-by-Side Revision PDF Compare OR Interactive Single-Sheet Canvas */}
          {isSideBySideCompare ? (
            <div
              data-testid="drawing-compare-side-by-side"
              style={{
                display: "grid",
                gridTemplateColumns: "1fr 1fr",
                gap: 8,
                height: 490,
              }}
            >
              {[
                {
                  key: "before",
                  roleLabel: "Baseline Rev",
                  meta: compareBeforeFile,
                  url: compareBeforeId === file?.file_id ? pdfBlobUrl : compareBeforeBlobUrl,
                  accent: "var(--text-primary)",
                },
                {
                  key: "after",
                  roleLabel: "Proposed Rev",
                  meta: compareAfterFile,
                  url: compareAfterId === file?.file_id ? pdfBlobUrl : compareAfterBlobUrl,
                  accent: "var(--accent)",
                },
              ].map((pane) => (
                <div
                  key={pane.key}
                  data-testid={`drawing-compare-pane-${pane.key}`}
                  style={{
                    border: "1px solid var(--border-strong)",
                    borderRadius: "var(--radius-sm)",
                    background: "var(--bg-elevated)",
                    display: "flex",
                    flexDirection: "column",
                    overflow: "hidden",
                    minWidth: 0,
                  }}
                >
                  <div
                    style={{
                      padding: "6px 8px",
                      borderBottom: "1px solid var(--border-hairline)",
                      background: "var(--bg-panel)",
                      display: "flex",
                      justifyContent: "space-between",
                      alignItems: "center",
                      gap: 6,
                      fontSize: "var(--text-xs)",
                    }}
                  >
                    <strong style={{ color: pane.accent, whiteSpace: "nowrap" }}>{pane.roleLabel}</strong>
                    <span
                      className="mono"
                      style={{
                        color: "var(--text-secondary)",
                        overflow: "hidden",
                        textOverflow: "ellipsis",
                        whiteSpace: "nowrap",
                      }}
                      title={pane.meta ? `${pane.meta.filename} (${formatRevDisplay(pane.meta.revision)})` : undefined}
                    >
                      {pane.meta
                        ? `${pane.meta.filename} · ${formatRevDisplay(pane.meta.revision)}`
                        : "Select revision"}
                    </span>
                  </div>
                  <div style={{ flex: 1, overflow: "auto", position: "relative" }}>
                    {!pane.meta ? (
                      <div
                        style={{
                          height: "100%",
                          display: "flex",
                          alignItems: "center",
                          justifyContent: "center",
                          padding: 14,
                          textAlign: "center",
                          fontSize: "var(--text-xs)",
                          color: "var(--text-secondary)",
                        }}
                      >
                        Choose a {pane.roleLabel.toLowerCase()} PDF in the Compare panel to inspect side-by-side.
                      </div>
                    ) : loadingComparePdfs && !pane.url ? (
                      <div
                        style={{
                          height: "100%",
                          display: "flex",
                          alignItems: "center",
                          justifyContent: "center",
                          fontSize: "var(--text-xs)",
                          color: "var(--text-secondary)",
                        }}
                      >
                        Loading {pane.meta.filename}…
                      </div>
                    ) : pane.url ? (
                      <div
                        style={{
                          width: `${zoomPct}%`,
                          minWidth: "100%",
                          height: Math.round(452 * (zoomPct / 100)),
                        }}
                      >
                        <iframe
                          key={`${pane.key}-${pane.url}#page=${page}`}
                          src={`${pane.url}#page=${page}&toolbar=0&navpanes=0`}
                          title={`${pane.roleLabel} ${pane.meta.filename}`}
                          style={{ width: "100%", height: "100%", border: "none", display: "block" }}
                        />
                      </div>
                    ) : (
                      <div
                        style={{
                          height: "100%",
                          display: "flex",
                          alignItems: "center",
                          justifyContent: "center",
                          padding: 14,
                          textAlign: "center",
                          fontSize: "var(--text-xs)",
                          color: "var(--text-secondary)",
                        }}
                      >
                        PDF preview unavailable for {pane.meta.filename}.
                      </div>
                    )}
                  </div>
                </div>
              ))}
            </div>
          ) : (
          <div
            style={{
              border: "1px solid var(--border-strong)",
              borderRadius: "var(--radius-sm)",
              overflow: "auto",
              height: 490,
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
                  height: Math.round(486 * (zoomPct / 100)),
                  cursor: isOverlayClickActive && canEditBalloons ? "crosshair" : "default",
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
                      pointerEvents: isOverlayClickActive ? "none" : "auto",
                    }}
                  />
                )}

                {/* Transparent click catcher when placing balloons or redlines */}
                {isOverlayClickActive && (
                  <div
                    style={{
                      position: "absolute",
                      inset: 0,
                      zIndex: 5,
                      background: "transparent",
                    }}
                  />
                )}

                {/* Rendered Persisted Redlines on Current Page */}
                {pageRedlines.map((r) => {
                  const isSel = selectedRedlineId === r.redline_id;
                  const isResolved = String(r.status ?? "open").toLowerCase() === "resolved";
                  const accentColor = isResolved ? "#0F766E" : r.color || "#DC2626";
                  const leftPct = Math.max(0, Math.min(1, r.x)) * 100;
                  const topPct = Math.max(0, Math.min(1, r.y)) * 100;

                  if (String(r.kind).toLowerCase() === "revision_cloud") {
                    const widthPct = Math.max(6, Math.min(50, (r.width ?? 0.16) * 100));
                    const heightPct = Math.max(5, Math.min(40, (r.height ?? 0.1) * 100));
                    return (
                      <button
                        key={r.redline_id}
                        type="button"
                        data-testid={`drawing-redline-overlay-${r.redline_id}`}
                        title={`${formatRedlineKindLabel(r.kind)}: ${r.text}`}
                        onClick={(ev) => {
                          ev.stopPropagation();
                          selectExistingRedline(r);
                        }}
                        style={{
                          position: "absolute",
                          left: `${leftPct}%`,
                          top: `${topPct}%`,
                          width: `${widthPct}%`,
                          height: `${heightPct}%`,
                          transform: "translate(-50%, -50%)",
                          zIndex: isSel ? 13 : 9,
                          borderRadius: 12,
                          border: `2px dashed ${isSel ? "#D97706" : accentColor}`,
                          background: isResolved
                            ? "rgba(15, 118, 110, 0.08)"
                            : "rgba(220, 38, 38, 0.09)",
                          cursor: "pointer",
                          padding: 0,
                          display: "flex",
                          alignItems: "flex-start",
                          justifyContent: "flex-start",
                        }}
                      >
                        <span
                          className="mono"
                          style={{
                            fontSize: 9.5,
                            fontWeight: 700,
                            padding: "1px 5px",
                            borderRadius: 999,
                            background: isSel ? "#D97706" : accentColor,
                            color: "#FFFFFF",
                            transform: "translate(-4px, -10px)",
                            whiteSpace: "nowrap",
                            maxWidth: 110,
                            overflow: "hidden",
                            textOverflow: "ellipsis",
                          }}
                        >
                          {r.label || "Rev Cloud"}
                        </span>
                      </button>
                    );
                  }

                  return (
                    <button
                      key={r.redline_id}
                      type="button"
                      data-testid={`drawing-redline-overlay-${r.redline_id}`}
                      title={`${formatRedlineKindLabel(r.kind)}: ${r.text}`}
                      onClick={(ev) => {
                        ev.stopPropagation();
                        selectExistingRedline(r);
                      }}
                      style={{
                        position: "absolute",
                        left: `${leftPct}%`,
                        top: `${topPct}%`,
                        transform: "translate(-50%, -50%)",
                        zIndex: isSel ? 13 : 10,
                        borderRadius: String(r.kind).toLowerCase() === "dimension_mark" ? 4 : 999,
                        border: `1.5px solid ${isSel ? "#FFB224" : "#FFFFFF"}`,
                        background: isSel ? "#D97706" : accentColor,
                        color: "#FFFFFF",
                        fontSize: 10,
                        fontWeight: 700,
                        fontFamily: "var(--font-mono)",
                        padding: "2px 6px",
                        display: "inline-flex",
                        alignItems: "center",
                        gap: 4,
                        cursor: "pointer",
                        boxShadow: "0 2px 6px rgba(0,0,0,0.28)",
                        opacity: isResolved ? 0.72 : 1,
                        maxWidth: 130,
                        whiteSpace: "nowrap",
                        overflow: "hidden",
                        textOverflow: "ellipsis",
                      }}
                    >
                      <span>{r.label || redlineKindShortTag(r.kind)}</span>
                    </button>
                  );
                })}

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

                {/* Pending Draft Balloon Pin */}
                {draftX !== null && draftY !== null && !selectedBalloonId && interactionMode === "balloon" && (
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

                {/* Pending Draft Redline Pin */}
                {draftRedlineX !== null && draftRedlineY !== null && interactionMode === "redline" && (
                  <div
                    data-testid="drawing-redline-draft-pin"
                    style={{
                      position: "absolute",
                      left: `${draftRedlineX * 100}%`,
                      top: `${draftRedlineY * 100}%`,
                      transform: "translate(-50%, -50%)",
                      zIndex: 14,
                      borderRadius: draftRedlineKind === "revision_cloud" ? 10 : 999,
                      border: "2px dashed #DC2626",
                      background: "rgba(220, 38, 38, 0.16)",
                      color: "#DC2626",
                      fontSize: 10,
                      fontWeight: 700,
                      fontFamily: "var(--font-mono)",
                      padding: draftRedlineKind === "revision_cloud" ? "10px 18px" : "2px 7px",
                      pointerEvents: "none",
                    }}
                  >
                    {draftRedlineLabel.trim() || redlineKindShortTag(draftRedlineKind)}
                  </div>
                )}
              </div>
            )}
          </div>
          )}

          {/* Right: Tabbed Sidebar for Balloons, Redlines, and Revision Comparison */}
          <div style={{ display: "flex", flexDirection: "column", gap: 10 }}>
            <div className="segmented" role="tablist" aria-label="Drawing sidebar sections" style={{ width: "100%" }}>
              <button
                type="button"
                role="tab"
                aria-selected={sideTab === "balloons"}
                className={sideTab === "balloons" ? "active" : ""}
                onClick={() => setSideTab("balloons")}
                data-testid="drawing-sidebar-tab-balloons"
                style={{ flex: 1, justifyContent: "center" }}
              >
                <span>Balloons ({balloons.length})</span>
              </button>
              <button
                type="button"
                role="tab"
                aria-selected={sideTab === "redlines"}
                className={sideTab === "redlines" ? "active" : ""}
                onClick={() => setSideTab("redlines")}
                data-testid="drawing-sidebar-tab-redlines"
                style={{ flex: 1, justifyContent: "center" }}
              >
                <span>Redlines ({redlines.length})</span>
              </button>
              <button
                type="button"
                role="tab"
                aria-selected={sideTab === "compare"}
                className={sideTab === "compare" ? "active" : ""}
                onClick={() => setSideTab("compare")}
                data-testid="drawing-sidebar-tab-compare"
                style={{ flex: 1, justifyContent: "center" }}
              >
                <GitCompare size={11} />
                <span>Compare</span>
              </button>
            </div>

            {sideTab === "balloons" && (
              <>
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
              </>
            )}

            {sideTab === "redlines" && (
              <div style={{ display: "flex", flexDirection: "column", gap: 10 }} data-testid="drawing-redlines-panel">
                {canEditBalloons && (
                  <form
                    onSubmit={(e) => void handleCreateRedline(e)}
                    data-testid="drawing-redline-form"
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
                      <strong style={{ fontSize: "var(--text-xs)" }}>Add Drawing Redline</strong>
                      <span className="mono" style={{ fontSize: "var(--text-xs)", color: "var(--text-muted)" }}>
                        {draftRedlineX !== null && draftRedlineY !== null
                          ? `(${draftRedlineX.toFixed(2)}, ${draftRedlineY.toFixed(2)})`
                          : "Click canvas or default center"}
                      </span>
                    </div>

                    <div style={{ display: "grid", gridTemplateColumns: "1fr 1fr", gap: 6 }}>
                      <label className="form-field">
                        <span>Markup Kind</span>
                        <select
                          className="select"
                          value={draftRedlineKind}
                          onChange={(e) => setDraftRedlineKind(e.target.value as DrawingRedlineKind)}
                          data-testid="redline-kind-select"
                        >
                          {REDLINE_KIND_OPTIONS.map((opt) => (
                            <option key={opt.value} value={opt.value}>
                              {opt.label}
                            </option>
                          ))}
                        </select>
                      </label>
                      <label className="form-field">
                        <span>Short Tag (opt.)</span>
                        <input
                          className="input mono"
                          placeholder="e.g. R1"
                          value={draftRedlineLabel}
                          onChange={(e) => setDraftRedlineLabel(e.target.value)}
                          data-testid="redline-label-input"
                        />
                      </label>
                    </div>

                    <label className="form-field">
                      <span>Markup Note</span>
                      <input
                        className="input"
                        required
                        placeholder="e.g. Increase fillet radius to R2.5 per ECO"
                        value={draftRedlineText}
                        onChange={(e) => setDraftRedlineText(e.target.value)}
                        data-testid="redline-text-input"
                      />
                    </label>

                    <label className="form-field">
                      <span>Linked ECO (opt.)</span>
                      <input
                        className="input mono"
                        list="drawing-redline-eco-options"
                        placeholder="e.g. ECO-2026-01"
                        value={draftRedlineEcoId}
                        onChange={(e) => setDraftRedlineEcoId(e.target.value)}
                        data-testid="redline-eco-input"
                      />
                      <datalist id="drawing-redline-eco-options">
                        {ecos.map((eco) => (
                          <option key={eco.eco_id} value={eco.eco_id}>
                            {eco.title}
                          </option>
                        ))}
                      </datalist>
                    </label>

                    <div style={{ display: "flex", justifyContent: "flex-end", gap: 6 }}>
                      {(draftRedlineX !== null || draftRedlineText) && (
                        <button
                          type="button"
                          className="btn"
                          style={{ padding: "3px 8px", fontSize: "var(--text-xs)" }}
                          onClick={() => {
                            setDraftRedlineX(null);
                            setDraftRedlineY(null);
                            setDraftRedlineLabel("");
                            setDraftRedlineText("");
                            setDraftRedlineEcoId("");
                          }}
                        >
                          Clear
                        </button>
                      )}
                      <button
                        type="submit"
                        className="btn btn-primary"
                        style={{ padding: "4px 10px", fontSize: "var(--text-xs)" }}
                        disabled={savingRedline || !draftRedlineText.trim()}
                        data-testid="redline-save-btn"
                      >
                        <Plus size={12} />
                        <span>{savingRedline ? "Saving…" : "Add Redline"}</span>
                      </button>
                    </div>
                  </form>
                )}

                <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", gap: 6 }}>
                  <div className="chip-group" role="group" aria-label="Filter redlines by status">
                    {(["all", "open", "resolved"] as const).map((st) => (
                      <button
                        key={st}
                        type="button"
                        className={`filter-chip${redlineFilter === st ? " active" : ""}`}
                        onClick={() => setRedlineFilter(st)}
                        style={{ fontSize: "var(--text-xs)", padding: "2px 8px" }}
                      >
                        {st === "all"
                          ? `All (${redlines.length})`
                          : st === "open"
                            ? `Open (${openRedlineCount})`
                            : `Resolved (${redlines.length - openRedlineCount})`}
                      </button>
                    ))}
                  </div>
                </div>

                {/* Hairline Redlines List */}
                <div
                  style={{
                    border: "1px solid var(--border-hairline)",
                    borderRadius: "var(--radius-sm)",
                    maxHeight: 220,
                    overflowY: "auto",
                  }}
                >
                  {filteredRedlines.length === 0 ? (
                    <div style={{ padding: 12, fontSize: "var(--text-xs)", color: "var(--text-secondary)" }}>
                      {redlines.length === 0
                        ? "No persisted redlines on this drawing yet. Switch to Add Redline and click the sheet to annotate."
                        : "No redlines match the selected status filter."}
                    </div>
                  ) : (
                    filteredRedlines.map((r) => {
                      const isResolved = String(r.status ?? "open").toLowerCase() === "resolved";
                      const isSel = selectedRedlineId === r.redline_id;
                      const isBusy = busyRedlineId === r.redline_id;
                      return (
                        <div
                          key={r.redline_id}
                          data-testid={`redline-row-${r.redline_id}`}
                          onClick={() => selectExistingRedline(r)}
                          style={{
                            padding: "8px 10px",
                            borderBottom: "1px solid var(--border-hairline)",
                            background: isSel ? "var(--bg-selection)" : undefined,
                            cursor: "pointer",
                            display: "flex",
                            flexDirection: "column",
                            gap: 4,
                          }}
                        >
                          <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", gap: 6 }}>
                            <div style={{ display: "flex", alignItems: "center", gap: 5, flexWrap: "wrap" }}>
                              <span className={`badge ${isResolved ? "badge-green" : "badge-red"}`} style={{ fontSize: 10 }}>
                                {formatRedlineKindLabel(r.kind)}
                              </span>
                              <span className={`badge ${isResolved ? "badge-teal" : "badge-amber"}`} style={{ fontSize: 10 }}>
                                {formatStatusLabel(r.status || "open")}
                              </span>
                              <span className="mono" style={{ fontSize: 10, color: "var(--text-muted)" }}>
                                Pg {r.page}
                              </span>
                              {r.eco_id && (
                                <span className="badge badge-blue mono" style={{ fontSize: 10 }}>
                                  {r.eco_id}
                                </span>
                              )}
                            </div>
                            {canEditBalloons && (
                              <div
                                style={{ display: "inline-flex", alignItems: "center", gap: 4 }}
                                onClick={(e) => e.stopPropagation()}
                              >
                                <button
                                  type="button"
                                  className="btn-icon btn-ghost"
                                  style={{ padding: 2, color: isResolved ? "var(--text-secondary)" : "var(--status-green)" }}
                                  disabled={isBusy}
                                  title={isResolved ? "Reopen redline" : "Resolve redline"}
                                  aria-label={isResolved ? `Reopen redline ${r.redline_id}` : `Resolve redline ${r.redline_id}`}
                                  data-testid={`redline-toggle-btn-${r.redline_id}`}
                                  onClick={() => void handleToggleRedlineStatus(r)}
                                >
                                  {isResolved ? <RotateCcw size={12} /> : <CheckCircle2 size={12} />}
                                </button>
                                <button
                                  type="button"
                                  className="btn-icon btn-ghost"
                                  style={{ padding: 2, color: "var(--status-red)" }}
                                  disabled={isBusy}
                                  title="Delete redline"
                                  aria-label={`Delete redline ${r.redline_id}`}
                                  data-testid={`redline-delete-btn-${r.redline_id}`}
                                  onClick={() => void handleDeleteRedline(r)}
                                >
                                  <Trash2 size={12} />
                                </button>
                              </div>
                            )}
                          </div>
                          <div
                            style={{
                              fontSize: "var(--text-xs)",
                              fontWeight: 550,
                              textDecoration: isResolved ? "line-through" : undefined,
                              color: isResolved ? "var(--text-secondary)" : "var(--text-primary)",
                            }}
                          >
                            {r.label ? `${r.label}: ` : ""}
                            {r.text}
                          </div>
                          <div style={{ fontSize: 10.5, color: "var(--text-muted)" }}>
                            {r.author_name || "Engineer"}
                            {isResolved && r.resolved_by_name ? ` · Resolved by ${r.resolved_by_name}` : ""}
                          </div>
                        </div>
                      );
                    })
                  )}
                </div>
              </div>
            )}

            {sideTab === "compare" && (
              <div style={{ display: "flex", flexDirection: "column", gap: 10 }} data-testid="drawing-compare-panel">
                <div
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
                  <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", gap: 6, flexWrap: "wrap" }}>
                    <strong style={{ fontSize: "var(--text-xs)" }}>Compare Drawing Revisions</strong>
                    <div style={{ display: "inline-flex", gap: 4, alignItems: "center" }}>
                      <button
                        type="button"
                        className={`btn ${compareLayout === "side_by_side" ? "btn-primary" : ""}`}
                        style={{ padding: "2px 7px", fontSize: "var(--text-xs)" }}
                        onClick={() =>
                          setCompareLayout((prev) => (prev === "side_by_side" ? "overlay" : "side_by_side"))
                        }
                        data-testid="drawing-compare-toggle-side-by-side"
                      >
                        <Columns2 size={11} />
                        <span>{compareLayout === "side_by_side" ? "Sheet + Diff" : "Side-by-side"}</span>
                      </button>
                      <button
                        type="button"
                        className="btn"
                        style={{ padding: "2px 7px", fontSize: "var(--text-xs)" }}
                        disabled={!compareBeforeId || !compareAfterId}
                        onClick={() => {
                          const prevBefore = compareBeforeId;
                          setCompareBeforeId(compareAfterId);
                          setCompareAfterId(prevBefore);
                        }}
                        title="Swap before and after revisions"
                      >
                        <ArrowLeftRight size={11} />
                        <span>Swap</span>
                      </button>
                    </div>
                  </div>

                  <label className="form-field">
                    <span>Before Revision</span>
                    <select
                      className="select mono"
                      value={compareBeforeId}
                      onChange={(e) => setCompareBeforeId(e.target.value)}
                      data-testid="drawing-compare-before-select"
                    >
                      <option value="">Select baseline drawing…</option>
                      {drawingFiles.map((f) => (
                        <option key={f.file_id} value={f.file_id}>
                          {f.filename} ({formatRevDisplay(f.revision)})
                        </option>
                      ))}
                    </select>
                  </label>

                  <label className="form-field">
                    <span>After Revision</span>
                    <select
                      className="select mono"
                      value={compareAfterId}
                      onChange={(e) => setCompareAfterId(e.target.value)}
                      data-testid="drawing-compare-after-select"
                    >
                      <option value="">Select target drawing…</option>
                      {drawingFiles.map((f) => (
                        <option key={f.file_id} value={f.file_id}>
                          {f.filename} ({formatRevDisplay(f.revision)})
                        </option>
                      ))}
                    </select>
                  </label>
                </div>

                {!compareBeforeId || !compareAfterId || compareBeforeId === compareAfterId ? (
                  <div
                    style={{
                      padding: 12,
                      border: "1px solid var(--border-hairline)",
                      borderRadius: "var(--radius-sm)",
                      fontSize: "var(--text-xs)",
                      color: "var(--text-secondary)",
                    }}
                  >
                    {drawingFiles.length < 2
                      ? "Upload a second drawing revision to compare balloon dimensions, file digests, and redlines."
                      : "Select two distinct drawing files above to compare revisions."}
                  </div>
                ) : compareQuery.isLoading ? (
                  <div style={{ padding: 12, fontSize: "var(--text-xs)", color: "var(--text-secondary)" }}>
                    Comparing drawing revisions…
                  </div>
                ) : compareQuery.isError ? (
                  <div className="banner banner-error">
                    Could not compare the selected drawings. Verify both files exist in this workspace.
                  </div>
                ) : compareData ? (
                  <div
                    data-testid="drawing-compare-results"
                    style={{
                      border: "1px solid var(--border-hairline)",
                      borderRadius: "var(--radius-sm)",
                      padding: 10,
                      display: "flex",
                      flexDirection: "column",
                      gap: 10,
                      maxHeight: 300,
                      overflowY: "auto",
                    }}
                  >
                    {compareData.summary && (
                      <div style={{ fontSize: "var(--text-xs)", fontWeight: 600 }}>
                        {compareData.summary}
                      </div>
                    )}

                    <div style={{ display: "flex", gap: 6, flexWrap: "wrap", alignItems: "center" }}>
                      <span
                        className={`badge ${compareData.content_changed ? "badge-amber" : "badge-green"}`}
                        data-testid="drawing-compare-content-changed"
                      >
                        {compareData.content_changed ? "PDF Content Changed" : "PDF Content Unchanged"}
                      </span>
                      {compareData.before && (
                        <span className="badge badge-neutral mono" style={{ fontSize: 10 }}>
                          {formatRevDisplay(compareData.before.revision)} · {formatByteSize(compareData.before.byte_size)}
                        </span>
                      )}
                      {compareData.after && (
                        <span className="badge badge-teal mono" style={{ fontSize: 10 }}>
                          {formatRevDisplay(compareData.after.revision)} · {formatByteSize(compareData.after.byte_size)}
                        </span>
                      )}
                    </div>

                    {/* Balloon Diff Summary */}
                    {compareData.balloon_diff && (
                      <div style={{ display: "flex", flexDirection: "column", gap: 6 }}>
                        <div style={{ fontSize: 10.5, fontWeight: 650, color: "var(--text-muted)", textTransform: "uppercase" }}>
                          Balloon Diff
                        </div>
                        <div style={{ display: "grid", gridTemplateColumns: "repeat(4, 1fr)", gap: 6 }}>
                          <div style={{ padding: "5px 6px", borderRadius: "var(--radius-sm)", border: "1px solid var(--border-hairline)", textAlign: "center" }}>
                            <div className="mono num" style={{ fontWeight: 700, color: "var(--status-green)" }}>
                              +{compareData.balloon_diff.added?.length ?? 0}
                            </div>
                            <div style={{ fontSize: 10, color: "var(--text-muted)" }}>Added</div>
                          </div>
                          <div style={{ padding: "5px 6px", borderRadius: "var(--radius-sm)", border: "1px solid var(--border-hairline)", textAlign: "center" }}>
                            <div className="mono num" style={{ fontWeight: 700, color: "var(--status-red)" }}>
                              -{compareData.balloon_diff.removed?.length ?? 0}
                            </div>
                            <div style={{ fontSize: 10, color: "var(--text-muted)" }}>Removed</div>
                          </div>
                          <div style={{ padding: "5px 6px", borderRadius: "var(--radius-sm)", border: "1px solid var(--border-hairline)", textAlign: "center" }}>
                            <div className="mono num" style={{ fontWeight: 700, color: "var(--status-orange)" }}>
                              {compareData.balloon_diff.changed?.length ?? 0}
                            </div>
                            <div style={{ fontSize: 10, color: "var(--text-muted)" }}>Changed</div>
                          </div>
                          <div style={{ padding: "5px 6px", borderRadius: "var(--radius-sm)", border: "1px solid var(--border-hairline)", textAlign: "center" }}>
                            <div className="mono num" style={{ fontWeight: 700 }}>
                              {compareData.balloon_diff.unchanged_count ?? 0}
                            </div>
                            <div style={{ fontSize: 10, color: "var(--text-muted)" }}>Same</div>
                          </div>
                        </div>

                        {(compareData.balloon_diff.changed ?? []).map((ch) => (
                          <div
                            key={`chg-${ch.balloon_no}`}
                            style={{
                              fontSize: "var(--text-xs)",
                              padding: "5px 8px",
                              borderRadius: "var(--radius-sm)",
                              background: "var(--bg-panel)",
                              border: "1px solid var(--border-hairline)",
                            }}
                          >
                            <div style={{ display: "flex", justifyContent: "space-between", gap: 6 }}>
                              <strong className="mono">Balloon #{ch.balloon_no}</strong>
                              <span style={{ fontSize: 10, color: "var(--status-orange)" }}>
                                {(ch.changed_fields ?? []).map(formatChangedFieldLabel).join(", ")}
                              </span>
                            </div>
                            {ch.before?.label && ch.after?.label && ch.before.label !== ch.after.label && (
                              <div style={{ fontSize: 11, color: "var(--text-secondary)", marginTop: 2 }}>
                                {ch.before.label} → {ch.after.label}
                              </div>
                            )}
                          </div>
                        ))}

                        {(compareData.balloon_diff.added ?? []).map((b) => (
                          <div key={`add-${b.id || b.balloon_no}`} style={{ fontSize: "var(--text-xs)", color: "var(--status-green)" }}>
                            + #{b.balloon_no} {b.label}
                          </div>
                        ))}
                        {(compareData.balloon_diff.removed ?? []).map((b) => (
                          <div key={`rem-${b.id || b.balloon_no}`} style={{ fontSize: "var(--text-xs)", color: "var(--status-red)" }}>
                            − #{b.balloon_no} {b.label}
                          </div>
                        ))}
                      </div>
                    )}

                    {/* Redline Counts */}
                    {compareData.redlines && (
                      <div style={{ display: "flex", flexDirection: "column", gap: 4 }}>
                        <div style={{ fontSize: 10.5, fontWeight: 650, color: "var(--text-muted)", textTransform: "uppercase" }}>
                          Redlines
                        </div>
                        <div style={{ display: "flex", gap: 6, flexWrap: "wrap" }}>
                          <span className="badge badge-neutral mono">
                            Before Open: {compareData.redlines.open_before_count ?? 0}
                          </span>
                          <span className="badge badge-amber mono">
                            After Open: {compareData.redlines.open_after_count ?? 0}
                          </span>
                          <span className="badge badge-green mono">
                            After Resolved: {compareData.redlines.resolved_after_count ?? 0}
                          </span>
                        </div>
                      </div>
                    )}

                    {/* Linked ECO IDs */}
                    <div style={{ display: "flex", flexDirection: "column", gap: 4 }}>
                      <div style={{ fontSize: 10.5, fontWeight: 650, color: "var(--text-muted)", textTransform: "uppercase" }}>
                        Linked ECOs
                      </div>
                      {Array.isArray(compareData.linked_eco_ids) && compareData.linked_eco_ids.length > 0 ? (
                        <div style={{ display: "flex", gap: 4, flexWrap: "wrap" }}>
                          {compareData.linked_eco_ids.map((eid) => (
                            <span key={eid} className="badge badge-blue mono">
                              {eid}
                            </span>
                          ))}
                        </div>
                      ) : (
                        <span style={{ fontSize: "var(--text-xs)", color: "var(--text-muted)" }}>
                          No ECOs linked to either revision.
                        </span>
                      )}
                    </div>
                  </div>
                ) : null}
              </div>
            )}
          </div>
        </div>
      </div>
    </DrawerModal>
  );
}
