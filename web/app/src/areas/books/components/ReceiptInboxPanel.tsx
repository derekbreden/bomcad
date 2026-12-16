import { PostingAccountSelect, accountLabel, paymentRoles, type ChartAccount } from "./PostingAccountSelect";
import React, { useEffect, useMemo, useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import {
  Camera,
  Download,
  ExternalLink,
  Eye,
  FileUp,
  Plus,
  RotateCw,
  Search,
  Trash2,
  ZoomIn,
  ZoomOut,
} from "lucide-react";
import { DrawerModal } from "../../../components/DrawerModal";
import { RowActionMenu } from "../../../components/RowActionMenu";
import { bomcadApi } from "../../../api/client";
import {
  countOf,
  fileToBase64,
  formatMoney,
  formatShortDate,
  normalizeZero,
  parseDecimal,
  todayIsoDate,
} from "../../../lib/format";
import { emitNavHints } from "../../../lib/navHints";
import { captureReceiptNative, hasNativeReceiptCamera } from "../../../lib/nativeBridge";
import { getProfileConfig } from "../../../lib/profiles";
import { useAppState, useCapabilities } from "../../../state/AppStateContext";
import type { JournalEntryView } from "../../../types/domain";
import { AccountSearchSelect, pickDefaultAccount } from "./SearchSelect";
import { getHumanEntryDescription, type JournalEntryWithHumanDesc } from "./booksExportUtils";
import { JournalEntrySelect } from "./JournalEntrySelect";
import { statementAmount } from "./statementAmount";
import "./receiptReview.css";

export interface ApprovedReceiptSplit {
  category_account: string;
  account_name?: string;
  amount: string;
  job_or_wbs?: string | null;
  memo?: string;
}

export interface LiveReceiptRecord {
  receipt_id: string;
  attachment_id: string;
  sha256: string;
  filename: string;
  mime_type: string;
  duplicate_of_receipt_id?: string | null;
  status: string;
  linked_journal_id?: string | null;
  linked_statement_line_id?: string | null;
  approved_total?: string | null;
  approved_vendor?: string | null;
  approved_date?: string | null;
  approved_splits?: ApprovedReceiptSplit[];
  ocr_raw_text?: string | null;
  extracted: {
    extractor_mode?: string;
    vendor?: string | null;
    date?: string | null;
    subtotal?: string | null;
    tax?: string | null;
    total?: string | null;
    confidence?: string;
    suggested_category?: string;
    suggested_category_reason?: string;
    candidate_statement_line_ids?: string[];
  };
}


interface ReceiptSplitDraft {
  id: string;
  category_account: string;
  amount: string;
  job_or_wbs: string;
  memo: string;
}

export interface ReceiptInboxPanelProps {
  coaAccounts: Array<Pick<ChartAccount, "code" | "name" | "role"> & { active?: boolean }>;
}

function base64ToBlobUrl(base64: string, mimeType: string): string {
  const binary = atob(base64);
  const bytes = new Uint8Array(binary.length);
  for (let i = 0; i < binary.length; i += 1) {
    bytes[i] = binary.charCodeAt(i);
  }
  const blob = new Blob([bytes], { type: mimeType || "application/octet-stream" });
  return URL.createObjectURL(blob);
}

function hasOcrExtraction(rec: LiveReceiptRecord): boolean {
  return Boolean(
    (rec.extracted.total && parseDecimal(rec.extracted.total) > 0) ||
      (rec.extracted.vendor && rec.extracted.vendor.trim().length > 0),
  );
}

function sourceLabel(account: ReceiptInboxPanelProps["coaAccounts"][number]) {
  const name = accountLabel(account);
  if (account.role === "payable") return `${name} (unpaid bill)`;
  if (account.role === "equity") return `${name} (paid personally)`;
  return name;
}

function isSettlementCreditAccount(accountCode: string, memo: string): boolean {
  const code = accountCode.trim();
  if (
    code === "2100" ||
    code.startsWith("11") ||
    code === "2050" ||
    code === "2055" ||
    code === "2310" ||
    code === "2510" ||
    code === "3000" ||
    code === "3100"
  ) {
    return true;
  }
  const lower = memo.trim().toLowerCase();
  return (
    lower.startsWith("paid receipt") ||
    lower.startsWith("operating loc draw") ||
    lower.startsWith("owner contribution")
  );
}

function computePostedReceiptTotal(entry: JournalEntryView): string | null {
  const creditLines = entry.lines.filter((l) => parseDecimal(l.credit) > 0);
  const settlementCredits = creditLines.filter((l) =>
    isSettlementCreditAccount(l.account, l.memo || ""),
  );
  if (settlementCredits.length > 0) {
    const sum = settlementCredits.reduce((acc, l) => acc + parseDecimal(l.credit), 0);
    if (normalizeZero(sum) > 0) return sum.toFixed(2);
  }
  if (creditLines.length === 1) {
    const val = parseDecimal(creditLines[0].credit);
    if (normalizeZero(val) > 0) return val.toFixed(2);
  }
  const debitTotal = parseDecimal(entry.total_debit);
  return normalizeZero(debitTotal) > 0 ? debitTotal.toFixed(2) : null;
}

function extractPostedSplitLines(entry: JournalEntryView): ApprovedReceiptSplit[] {
  if (!entry.lines || entry.lines.length === 0) return [];
  const splits: ApprovedReceiptSplit[] = [];
  for (const line of entry.lines) {
    const debit = parseDecimal(line.debit);
    const credit = parseDecimal(line.credit);
    if (normalizeZero(debit) === 0 && normalizeZero(credit) === 0) continue;
    if (credit > 0 && debit === 0 && isSettlementCreditAccount(line.account, line.memo || "")) {
      continue;
    }
    const signedAmount = debit > 0 ? debit : -credit;
    splits.push({
      category_account: line.account,
      account_name: line.account_name || undefined,
      amount: signedAmount.toFixed(2),
      memo: line.memo || undefined,
    });
  }
  return splits;
}

function extractVendorFromPostedEntry(entry: JournalEntryView): string | null {
  for (const line of entry.lines) {
    const memo = (line.memo || "").trim();
    const creditMatch =
      /^(?:Paid receipt|Operating LOC draw for receipt|Owner contribution for receipt)\s+\S+\s+\((.+)\)$/i.exec(
        memo,
      );
    const creditVendor = creditMatch?.[1]?.trim();
    if (creditVendor && creditVendor.toLowerCase() !== "vendor") {
      return creditVendor;
    }
  }
  const descMatch = /^Receipt\s+\S+\s+[—–-]\s+(.+)$/i.exec((entry.description || "").trim());
  const descVendor = descMatch?.[1]?.trim();
  if (descVendor && descVendor.toLowerCase() !== "vendor") {
    return descVendor;
  }
  return null;
}

function extractApprovedSplits(r: Record<string, unknown>): ApprovedReceiptSplit[] {
  if (!Array.isArray(r.approved_splits)) return [];
  const out: ApprovedReceiptSplit[] = [];
  for (const rawSplit of r.approved_splits) {
    if (!rawSplit || typeof rawSplit !== "object") continue;
    const sp = rawSplit as Record<string, unknown>;
    const rawAccount = sp.category_account ?? sp.account_code ?? sp.account;
    const categoryAccount = typeof rawAccount === "string" ? rawAccount.trim() : "";
    if (!categoryAccount) continue;
    const rawAmount = sp.amount != null && String(sp.amount).trim() !== "" ? String(sp.amount).trim() : "0.00";
    out.push({
      category_account: categoryAccount,
      account_name: typeof sp.account_name === "string" && sp.account_name.trim() ? sp.account_name.trim() : undefined,
      amount: rawAmount,
      job_or_wbs: typeof sp.job_or_wbs === "string" ? sp.job_or_wbs : null,
      memo: typeof sp.memo === "string" ? sp.memo : undefined,
    });
  }
  return out;
}

function extractApprovedTotal(r: Record<string, unknown>): string | null {
  for (const key of ["approved_total", "posted_total", "net_total", "split_total"]) {
    const raw = r[key];
    if (raw != null && String(raw).trim() !== "") return String(raw);
  }
  if (Array.isArray(r.approved_splits) && r.approved_splits.length > 0) {
    const sum = (r.approved_splits as Array<Record<string, unknown>>).reduce(
      (acc, s) => acc + parseDecimal(s?.amount as string | number | undefined),
      0,
    );
    if (normalizeZero(sum) > 0) return sum.toFixed(2);
  }
  return null;
}

function receiptTotalText(total: string | null | undefined): string | null {
  const value = total?.trim() ?? "";
  if (!/^-?\$?(?:(?:\d{1,3}(?:,\d{3})+|\d+)(?:\.\d*)?|\.\d+)$/.test(value)) return null;
  const amount = Number(value.replace(/[$,]/g, ""));
  return Number.isFinite(amount) ? formatMoney(amount) : null;
}

function extractLiveReceipts(raw: unknown): LiveReceiptRecord[] {
  const list = Array.isArray(raw)
    ? raw
    : raw && typeof raw === "object" && Array.isArray((raw as Record<string, unknown>).receipts)
      ? ((raw as Record<string, unknown>).receipts as unknown[])
      : [];
  return (list as Array<Record<string, unknown>>)
    .filter((r) => r && typeof r.receipt_id === "string")
    .map((r) => {
      const ext =
        r.extracted && typeof r.extracted === "object"
          ? (r.extracted as Record<string, unknown>)
          : {};
      const rawOcrCandidate =
        typeof r.ocr_raw_text === "string"
          ? r.ocr_raw_text
          : typeof r.ocrRawText === "string"
            ? r.ocrRawText
            : typeof ext.ocr_raw_text === "string"
              ? ext.ocr_raw_text
              : typeof ext.ocrRawText === "string"
                ? ext.ocrRawText
                : null;
      const ocrRawText =
        rawOcrCandidate && rawOcrCandidate.trim().length > 0 ? rawOcrCandidate : null;
      return {
        receipt_id: String(r.receipt_id),
        attachment_id: String(r.attachment_id ?? ""),
        sha256: String(r.sha256 ?? ""),
        filename: String(r.filename ?? "receipt"),
        mime_type: String(r.mime_type ?? "application/octet-stream"),
        duplicate_of_receipt_id:
          typeof r.duplicate_of_receipt_id === "string" ? r.duplicate_of_receipt_id : null,
        status: String(r.status ?? "needs_review"),
        linked_journal_id:
          typeof r.linked_journal_id === "string" ? r.linked_journal_id : null,
        linked_statement_line_id:
          typeof r.linked_statement_line_id === "string" ? r.linked_statement_line_id : null,
        approved_total: extractApprovedTotal(r),
        approved_vendor:
          typeof r.approved_vendor === "string" && r.approved_vendor.trim().length > 0
            ? r.approved_vendor.trim()
            : null,
        approved_date:
          typeof r.approved_date === "string" && r.approved_date.trim().length > 0
            ? r.approved_date.trim()
            : null,
        approved_splits: extractApprovedSplits(r),
        ocr_raw_text: ocrRawText,
        extracted: {
          extractor_mode: typeof ext.extractor_mode === "string" ? ext.extractor_mode : undefined,
          vendor: typeof ext.vendor === "string" ? ext.vendor : null,
          date: typeof ext.date === "string" ? ext.date : null,
          subtotal: ext.subtotal != null ? String(ext.subtotal) : null,
          tax: ext.tax != null ? String(ext.tax) : null,
          total: ext.total != null ? String(ext.total) : null,
          confidence: typeof ext.confidence === "string" ? ext.confidence : undefined,
          suggested_category:
            typeof ext.suggested_category === "string" && ext.suggested_category.trim() !== ""
              ? ext.suggested_category
              : undefined,
          suggested_category_reason:
            typeof ext.suggested_category_reason === "string"
              ? ext.suggested_category_reason
              : undefined,
          candidate_statement_line_ids: Array.isArray(ext.candidate_statement_line_ids)
            ? (ext.candidate_statement_line_ids as string[])
            : [],
        },
      };
    });
}

interface ReceiptAttachmentPreviewProps {
  tenant: string;
  liveAuthenticated: boolean;
  attachmentId: string;
  filename: string;
  mimeType: string;
  testId?: string;
  minHeight?: number;
  maxHeight?: number;
}

function ReceiptAttachmentPreview({
  tenant,
  liveAuthenticated,
  attachmentId,
  filename,
  mimeType,
  testId = "receipt-preview-pane",
  minHeight = 320,
  maxHeight = 520,
}: ReceiptAttachmentPreviewProps) {
  const [previewUrl, setPreviewUrl] = useState<string | null>(null);
  const [previewMime, setPreviewMime] = useState(mimeType);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [zoom, setZoom] = useState(1);
  const [rotateDeg, setRotateDeg] = useState(0);

  useEffect(() => {
    let active = true;
    let createdUrl: string | null = null;
    setPreviewUrl(null);
    setError(null);
    setZoom(1);
    setRotateDeg(0);
    setPreviewMime(mimeType);

    if (!attachmentId || !liveAuthenticated) {
      setLoading(false);
      return;
    }

    setLoading(true);
    void bomcadApi
      .booksOp<{ meta?: { mime_type?: string }; content_base64?: string }>(
        tenant,
        "books.attachments.read",
        { attachment_id: attachmentId },
      )
      .then((res) => {
        if (!active) return;
        const b64 = typeof res.content_base64 === "string" ? res.content_base64 : "";
        const mime = res.meta?.mime_type || mimeType || "application/octet-stream";
        if (!b64) {
          setError("Receipt preview unavailable.");
          return;
        }
        createdUrl = base64ToBlobUrl(b64, mime);
        setPreviewMime(mime);
        setPreviewUrl(createdUrl);
      })
      .catch(() => {
        if (active) setError("Could not load receipt file preview.");
      })
      .finally(() => {
        if (active) setLoading(false);
      });

    return () => {
      active = false;
      if (createdUrl && typeof URL.revokeObjectURL === "function") {
        URL.revokeObjectURL(createdUrl);
      }
    };
  }, [attachmentId, mimeType, tenant, liveAuthenticated]);

  const isPdf = previewMime.toLowerCase().includes("pdf") || filename.toLowerCase().endsWith(".pdf");

  return (
    <div className="card" style={{ margin: 0 }} data-testid={testId}>
      <div className="card-header" style={{ padding: "8px 10px" }}>
        <span
          className="card-title"
          style={{
            fontSize: "var(--text-xs)",
            overflow: "hidden",
            textOverflow: "ellipsis",
            whiteSpace: "nowrap",
          }}
          title={filename}
        >
          {filename}
        </span>
        <div style={{ display: "flex", gap: 4, flexShrink: 0 }}>
          <button
            type="button"
            className="btn btn-ghost btn-icon"
            title="Zoom out"
            onClick={() => setZoom((z) => Math.max(0.5, Math.round((z - 0.25) * 100) / 100))}
            data-testid="receipt-zoom-out-btn"
          >
            <ZoomOut size={13} />
          </button>
          <button
            type="button"
            className="btn btn-ghost btn-icon"
            title="Zoom in"
            onClick={() => setZoom((z) => Math.min(3, Math.round((z + 0.25) * 100) / 100))}
            data-testid="receipt-zoom-in-btn"
          >
            <ZoomIn size={13} />
          </button>
          {!isPdf && (
            <button
              type="button"
              className="btn btn-ghost btn-icon"
              title="Rotate 90°"
              onClick={() => setRotateDeg((deg) => (deg + 90) % 360)}
              data-testid="receipt-rotate-btn"
            >
              <RotateCw size={13} />
            </button>
          )}
          {previewUrl && (
            <a
              href={previewUrl}
              download={filename}
              className="btn btn-ghost btn-icon"
              title={`Download ${filename}`}
              aria-label={`Download ${filename}`}
              data-testid="receipt-download-file-btn"
            >
              <Download size={13} />
            </a>
          )}
        </div>
      </div>
      <div
        style={{
          minHeight,
          maxHeight,
          overflow: "auto",
          background: "var(--bg-panel)",
          display: "flex",
          alignItems: "center",
          justifyContent: "center",
          padding: 10,
        }}
      >
        {loading ? (
          <span style={{ fontSize: "var(--text-xs)", color: "var(--text-muted)" }}>
            Loading receipt image…
          </span>
        ) : error ? (
          <span style={{ fontSize: "var(--text-xs)", color: "var(--text-muted)" }}>{error}</span>
        ) : previewUrl ? (
          isPdf ? (
            <iframe
              src={previewUrl}
              title={filename}
              style={{
                width: "100%",
                height: Math.max(360, maxHeight - 40),
                border: "none",
                borderRadius: "var(--radius-sm)",
                transform: `scale(${zoom})`,
                transformOrigin: "top left",
              }}
            />
          ) : (
            <img
              src={previewUrl}
              alt={filename}
              style={{
                maxWidth: "100%",
                maxHeight: maxHeight - 24,
                objectFit: "contain",
                transform: `scale(${zoom}) rotate(${rotateDeg}deg)`,
                transition: "transform 120ms ease",
              }}
            />
          )
        ) : (
          <span style={{ fontSize: "var(--text-xs)", color: "var(--text-muted)" }}>
            {attachmentId
              ? "Preview will appear once the receipt finishes uploading."
              : "No receipt attachment file stored for this record."}
          </span>
        )}
      </div>
    </div>
  );
}

interface InspectedReceiptEntry {
  receipt: LiveReceiptRecord;
  journalId: string;
  entry: JournalEntryWithHumanDesc | null;
  postedTotal: string | null;
}

export function ReceiptInboxPanel({ coaAccounts }: ReceiptInboxPanelProps) {
  const {
    activeTenant,
    activeCompany,
    activeTenantProfile,
    isLiveServerConnected,
    liveAuthenticated,
    navigate,
    pushToast,
    reportApiError,
  } = useAppState();
  const caps = useCapabilities();
  const queryClient = useQueryClient();
  const booksDefaults = getProfileConfig(activeTenantProfile).books;
  const isAgFarm = booksDefaults.scheduleF;

  const activeAccounts = useMemo(() => coaAccounts.filter(a => a.active !== false), [coaAccounts]);
  const paidFromOptions = useMemo(() => activeAccounts.filter(a =>
    paymentRoles.includes(a.role) || (a.role === "payable" && a.code === "2100") || (a.role === "equity" && a.code === "3000"),
  ), [activeAccounts]);

  const coaNameByCode = useMemo(() => {
    const map = new Map<string, string>();
    for (const a of coaAccounts) {
      map.set(a.code, a.name);
    }
    return map;
  }, [coaAccounts]);

  const formatGlLabel = (code: string): string => {
    const name = coaNameByCode.get(code);
    return name ? `${code} — ${name}` : code;
  };

  const defaultExpenseAccount = useMemo(
    () => pickDefaultAccount(booksDefaults.expenseAccounts, activeAccounts, "6"),
    [activeAccounts, booksDefaults.expenseAccounts],
  );

  const receiptsQuery = useQuery({
    queryKey: ["books-receipts", activeTenant],
    queryFn: () => bomcadApi.booksOp<unknown>(activeTenant, "books.receipts.list", {}),
    enabled: liveAuthenticated,
    retry: false,
  });

  const liveReceipts = useMemo(
    () => extractLiveReceipts(receiptsQuery.data),
    [receiptsQuery.data],
  );

  const approvedJournalIds = useMemo(
    () =>
      liveReceipts
        .filter((r) => r.status === "approved" && Boolean(r.linked_journal_id))
        .map((r) => r.linked_journal_id as string),
    [liveReceipts],
  );

  const approvedJournalsQuery = useQuery({
    queryKey: ["receipt-posted-journals", activeTenant, approvedJournalIds.join(",")],
    queryFn: () =>
      bomcadApi.getFinanceJournal(activeTenant, {
        include_reversed: true,
        order: "desc",
        limit: 200,
      }),
    enabled: liveAuthenticated && approvedJournalIds.length > 0,
    retry: false,
  });

  const postedJournalById = useMemo(() => {
    const map = new Map<string, JournalEntryWithHumanDesc>();
    const entries = (approvedJournalsQuery.data?.entries ?? []) as JournalEntryWithHumanDesc[];
    for (const entry of entries) {
      map.set(entry.id, entry);
    }
    return map;
  }, [approvedJournalsQuery.data]);

  const [approvedMetaById, setApprovedMetaById] = useState<
    Record<
      string,
      {
        total?: string;
        vendor?: string;
        date?: string;
        journalId?: string;
        splits?: ApprovedReceiptSplit[];
      }
    >
  >({});
  const [loadingEntryId, setLoadingEntryId] = useState<string | null>(null);

  const [totalFilter, setTotalFilter] = useState("");
  const [capturingNative, setCapturingNative] = useState(false);
  const [draggingFiles, setDraggingFiles] = useState(false);
  const [uploadingBatch, setUploadingBatch] = useState(false);
  const [reviewReceipt, setReviewReceipt] = useState<LiveReceiptRecord | null>(null);
  const [receiptPreviewTarget, setReceiptPreviewTarget] = useState<LiveReceiptRecord | null>(null);
  const [inspectedEntry, setInspectedEntry] = useState<InspectedReceiptEntry | null>(null);
  const [approveVendor, setApproveVendor] = useState("");
  const [approveDate, setApproveDate] = useState(todayIsoDate);
  const [sourceCode, setSourceCode] = useState("");
  const source = paidFromOptions.find(a => sourceCode ? a.code === sourceCode : a.role === "payable");
  const paidFromAccount = source?.code ?? "";
  const [attachOnlyJournalId, setAttachOnlyJournalId] = useState("");
  const [linkStatementLineId, setLinkStatementLineId] = useState("");
  const [splits, setSplits] = useState<ReceiptSplitDraft[]>([]);
  const [approving, setApproving] = useState(false);

  const nativeCameraAvailable = hasNativeReceiptCamera();

  const statementLinesQuery = useQuery({
    queryKey: ["books-statements", activeTenant, activeCompany, paidFromAccount],
    queryFn: () =>
      bomcadApi.booksOp<unknown>(activeTenant, "books.statements.list", {
        company: activeCompany,
        account_code: paidFromAccount,
      }),
    enabled:
      liveAuthenticated &&
      Boolean(reviewReceipt?.extracted.candidate_statement_line_ids?.length) &&
      paymentRoles.includes(source?.role ?? ""),
    retry: false,
  });

  const statementLineOptions = useMemo(() => {
    const candidates = new Set(reviewReceipt?.extracted.candidate_statement_line_ids ?? []);
    const raw = statementLinesQuery.data;
    const list = Array.isArray(raw)
      ? raw
      : raw && typeof raw === "object" && Array.isArray((raw as { lines?: unknown }).lines)
        ? (raw as { lines: unknown[] }).lines
        : [];
    return (list as Array<Record<string, unknown>>)
      .filter((l) => candidates.has(String(l.line_id ?? l.id ?? "")))
      .map((l) => ({
        id: String(l.line_id ?? l.id),
        label: [
          formatShortDate(String(l.date ?? ""), true),
          String(l.description ?? l.payee ?? "Bank transaction"),
          formatMoney(String(l.amount ?? "0")),
        ].join(" · "),
      }));
  }, [reviewReceipt, statementLinesQuery.data]);

  const linkedStatementLineId = statementLineOptions.some((o) => o.id === linkStatementLineId)
    ? linkStatementLineId
    : "";

  const handleUpload = async (fileList: FileList | File[] | null) => {
    if (!fileList || fileList.length === 0) return;
    if (!isLiveServerConnected) {
      pushToast({ tone: "info", title: "Connect to your company to upload receipts" });
      return;
    }
    const files = Array.from(fileList);
    let uploaded = 0;
    setUploadingBatch(true);
    try {
      for (const file of files) {
        try {
          await bomcadApi.booksOp(activeTenant, "books.receipts.ingest", {
            filename: file.name,
            mime_type: file.type || "application/pdf",
            content_base64: await fileToBase64(file),
          });
          uploaded += 1;
        } catch (err) {
          reportApiError(`Upload ${file.name}`, err);
        }
      }
      if (uploaded > 0) {
        await queryClient.invalidateQueries({ queryKey: ["books-receipts", activeTenant] });
        pushToast({
          tone: "ok",
          title: uploaded === 1 ? `Uploaded ${files[0].name}` : `Uploaded ${countOf(uploaded, "receipt")}`,
        });
      }
    } finally {
      setUploadingBatch(false);
    }
  };

  const openApproveDrawer = (rec: LiveReceiptRecord) => {
    setReviewReceipt(rec);
    setApproveVendor(rec.extracted.vendor ?? rec.filename.replace(/\.[^.]+$/, ""));
    setApproveDate(rec.extracted.date ?? todayIsoDate());
    setSourceCode("");
    setAttachOnlyJournalId("");
    setLinkStatementLineId("");
    const amt = rec.extracted.total ? parseDecimal(rec.extracted.total).toFixed(2) : "0.00";
    setSplits([
      {
        id: "rcp-split-1",
        category_account: rec.extracted.suggested_category || defaultExpenseAccount,
        amount: amt,
        job_or_wbs: "",
        memo: rec.extracted.vendor ? `Receipt: ${rec.extracted.vendor}` : rec.filename,
      },
    ]);
  };

  const handleNativeCameraCapture = async () => {
    setCapturingNative(true);
    try {
      const captured = await captureReceiptNative({ source: "camera" });
      if (!captured) return;
      if (isLiveServerConnected) {
        await bomcadApi.booksOp(activeTenant, "books.receipts.ingest", {
          filename: captured.filename,
          mime_type: captured.mimeType || "image/jpeg",
          content_base64: captured.base64,
          ...(captured.ocrText ? { raw_text: captured.ocrText } : {}),
        });
        await queryClient.invalidateQueries({ queryKey: ["books-receipts", activeTenant] });
      }
      pushToast({ tone: "ok", title: "Added the receipt photo" });
    } catch (err) {
      reportApiError("Add the receipt photo", err);
    } finally {
      setCapturingNative(false);
    }
  };

  const handleConfirmApprove = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!reviewReceipt || (!attachOnlyJournalId && !source)) return;

    const cleanedSplits = splits
      .filter((s) => s.category_account.trim() && normalizeZero(parseDecimal(s.amount)) !== 0)
      .map((s) => ({
        category_account: s.category_account.trim(),
        amount: parseDecimal(s.amount).toFixed(2),
        ...(s.job_or_wbs.trim() ? { job_or_wbs: s.job_or_wbs.trim() } : {}),
        memo: s.memo.trim(),
      }));
    const netSplitTotal = cleanedSplits.reduce((sum, s) => sum + parseDecimal(s.amount), 0);

    if (!attachOnlyJournalId.trim() && (cleanedSplits.length === 0 || normalizeZero(netSplitTotal) <= 0)) {
      pushToast({
        tone: "warn",
        title: cleanedSplits.length === 0 ? "Give the receipt an amount" : "The receipt comes to $0.00 or less",
        detail:
          cleanedSplits.length === 0
            ? "A credit, such as a co-op patronage credit, goes in as a negative amount."
            : `Its lines add up to ${formatMoney(netSplitTotal)}; credits can bring it down, but not below zero.`,
      });
      return;
    }

    setApproving(true);
    try {
      const approvalRes = await bomcadApi.booksOp<Record<string, unknown>>(
        activeTenant,
        "books.receipts.approve",
        {
          receipt_id: reviewReceipt.receipt_id,
          date: approveDate,
          vendor: approveVendor.trim(),
          paid_from_account: paidFromAccount,
          ...(attachOnlyJournalId.trim()
            ? { attach_only_to_journal_id: attachOnlyJournalId.trim() }
            : {}),
          ...(!attachOnlyJournalId && linkedStatementLineId ? { link_statement_line_id: linkedStatementLineId } : {}),
          splits: attachOnlyJournalId.trim() ? [] : cleanedSplits,
        },
      );
      if (!attachOnlyJournalId.trim()) {
        setApprovedMetaById((prev) => ({
          ...prev,
          [reviewReceipt.receipt_id]: {
            total: netSplitTotal.toFixed(2),
            vendor: approveVendor.trim(),
            date: approveDate,
            journalId:
              typeof approvalRes?.journal_entry_id === "string"
                ? approvalRes.journal_entry_id
                : undefined,
            splits: cleanedSplits.map((s) => ({
              category_account: s.category_account,
              account_name: coaNameByCode.get(s.category_account),
              amount: s.amount,
              job_or_wbs: s.job_or_wbs ?? null,
              memo: s.memo,
            })),
          },
        }));
      } else {
        setApprovedMetaById((prev) => ({
          ...prev,
          [reviewReceipt.receipt_id]: {
            vendor: approveVendor.trim() || undefined,
            date: approveDate || undefined,
            journalId: attachOnlyJournalId.trim(),
          },
        }));
      }
      await Promise.all([
        queryClient.invalidateQueries({ queryKey: ["books-receipts", activeTenant] }),
        queryClient.invalidateQueries({ queryKey: ["receipt-posted-journals", activeTenant] }),
        queryClient.invalidateQueries({ queryKey: ["finance-journal", activeTenant] }),
        queryClient.invalidateQueries({ queryKey: ["books-bills", activeTenant] }),
        queryClient.invalidateQueries({ queryKey: ["books-accounts", activeTenant] }),
        queryClient.invalidateQueries({ queryKey: ["books-statements", activeTenant] }),
        queryClient.invalidateQueries({ queryKey: ["statements", activeTenant] }),
        queryClient.invalidateQueries({ queryKey: ["overview", activeTenant] }),
      ]);
      pushToast({
        tone: "ok",
        title: attachOnlyJournalId.trim()
          ? `Attached the ${approveVendor.trim() || "receipt"} receipt to its entry`
          : source?.role === "payable"
            ? `Saved the ${approveVendor.trim() || "vendor"} bill`
            : `Posted the ${approveVendor.trim() || "receipt"} receipt`,
        detail: attachOnlyJournalId.trim() || !source
          ? undefined
          : source.role === "payable"
            ? `${formatMoney(netSplitTotal)} unpaid in ${accountLabel(source)}.`
            : `${countOf(cleanedSplits.length, "expense line")} paid from ${sourceLabel(source)}.`,
      });
      setReviewReceipt(null);
    } catch (err) {
      reportApiError(`Approve the ${approveVendor.trim() || reviewReceipt.filename} receipt`, err);
    } finally {
      setApproving(false);
    }
  };

  const handleViewPostedEntry = async (rec: LiveReceiptRecord) => {
    const localMeta = approvedMetaById[rec.receipt_id];
    const journalId = rec.linked_journal_id || localMeta?.journalId || "";

    let entry = journalId ? postedJournalById.get(journalId) : undefined;
    if (journalId && !entry && liveAuthenticated) {
      setLoadingEntryId(rec.receipt_id);
      try {
        const res = await bomcadApi.getFinanceJournal(activeTenant, {
          q: journalId,
          include_reversed: true,
          limit: 10,
        });
        const entries = (res.entries ?? []) as JournalEntryWithHumanDesc[];
        entry = entries.find((e) => e.id === journalId) ?? entries[0];
      } catch (err) {
        reportApiError("Load the posted entry", err);
      } finally {
        setLoadingEntryId(null);
      }
    }

    const postedTotal =
      rec.approved_total ??
      localMeta?.total ??
      (entry ? computePostedReceiptTotal(entry) : null) ??
      rec.extracted.total ??
      null;

    setReceiptPreviewTarget(null);
    setInspectedEntry({
      receipt: rec,
      journalId: entry?.id || journalId,
      entry: entry ?? null,
      postedTotal,
    });
  };

  const canUpload = caps.can_post_journal;
  const filteringByTotal = totalFilter.trim().length > 0;
  const matchingTotal = receiptTotalText(statementAmount(totalFilter));
  const receiptRows = liveReceipts.flatMap((rec) => {
    const localMeta = approvedMetaById[rec.receipt_id];
    const isApproved = rec.status === "approved" || Boolean(localMeta);
    const journalId = rec.linked_journal_id || localMeta?.journalId;
    const postedEntry = journalId ? postedJournalById.get(journalId) : undefined;
    const postedTotal = isApproved
      ? (rec.approved_total ?? localMeta?.total ?? (postedEntry ? computePostedReceiptTotal(postedEntry) : null))
      : null;
    const displayTotal = receiptTotalText(postedTotal ?? rec.extracted.total);
    if (filteringByTotal && (matchingTotal === null || displayTotal !== matchingTotal)) return [];
    return [{ rec, localMeta, isApproved, postedEntry, postedTotal, displayTotal }];
  });
  const toReviewCount = receiptRows.filter(({ rec }) => rec.status !== "approved").length;

  return (
    <>
      <section className="card" data-testid="receipt-inbox-panel">
        <div className="card-header">
          <h2 className="card-title">Receipts</h2>
          <div className="card-header-side">
            {liveReceipts.length > 0 && (
              <label className="table-search" style={{ width: 168 }}>
                <Search size={13} aria-hidden="true" style={{ flexShrink: 0 }} />
                <input
                  type="search"
                  inputMode="decimal"
                  placeholder="Filter by total…"
                  aria-label="Filter receipts by total"
                  aria-invalid={filteringByTotal && matchingTotal === null}
                  value={totalFilter}
                  onChange={(e) => setTotalFilter(e.target.value)}
                />
              </label>
            )}
            {toReviewCount > 0 && (
              <span className="cell-muted">{countOf(toReviewCount, "receipt")} to review</span>
            )}
            {nativeCameraAvailable && canUpload && (
              <button
                type="button"
                className="btn"
                disabled={capturingNative}
                onClick={() => void handleNativeCameraCapture()}
                data-testid="native-camera-receipt-btn"
              >
                <Camera size={13} />
                <span>{capturingNative ? "Taking photo…" : "Take photo"}</span>
              </button>
            )}
          </div>
        </div>
        {liveReceipts.length === 0 && !canUpload && (
          <div className="card-body cell-muted">
            {receiptsQuery.isLoading ? "Loading receipts…" : "No receipts uploaded yet."}
          </div>
        )}
        {filteringByTotal && receiptRows.length === 0 && liveReceipts.length > 0 && (
          <div className="card-body cell-muted" role="status">
            {matchingTotal === null ? "Enter a total such as 47.83." : "No receipts with that total."}
          </div>
        )}
        {receiptRows.length > 0 && (
          <div className="table-wrap">
            <table className="data-table stack-on-phone">
              <thead>
                <tr>
                  <th>Date</th>
                  <th>Vendor</th>
                  <th>Category</th>
                  <th className="align-right">Total</th>
                  <th>Status</th>
                  <th className="align-right" aria-label="Actions" />
                </tr>
              </thead>
              <tbody>
                {receiptRows.map(({ rec, localMeta, isApproved, postedEntry, postedTotal, displayTotal }) => {
                    const approvedVendor = isApproved
                      ? (rec.approved_vendor?.trim() ||
                          localMeta?.vendor?.trim() ||
                          (postedEntry ? extractVendorFromPostedEntry(postedEntry) : null) ||
                          null)
                      : null;
                    const displayVendor = approvedVendor || rec.extracted.vendor || null;
                    const vendorDiffersFromOcr =
                      Boolean(approvedVendor && rec.extracted.vendor) &&
                      approvedVendor!.toLowerCase() !== rec.extracted.vendor!.trim().toLowerCase();
                    const approvedSplits: ApprovedReceiptSplit[] = isApproved
                      ? rec.approved_splits && rec.approved_splits.length > 0
                        ? rec.approved_splits
                        : localMeta?.splits && localMeta.splits.length > 0
                          ? localMeta.splits
                          : postedEntry
                            ? extractPostedSplitLines(postedEntry)
                            : []
                      : [];
                    const displayDate =
                      (isApproved
                        ? (rec.approved_date || localMeta?.date || postedEntry?.date)
                        : null) ||
                      rec.extracted.date ||
                      null;
                    const ocrDiffers =
                      Boolean(postedTotal && rec.extracted.total) &&
                      Math.abs(parseDecimal(postedTotal) - parseDecimal(rec.extracted.total)) >= 0.005;
                    return (
                    <tr key={rec.receipt_id}>
                      <td className="date-cell num" data-label="Date">
                        {displayDate ? formatShortDate(displayDate, true) : "—"}
                      </td>
                      <td
                        className="lead-on-phone"
                        data-testid={`receipt-vendor-${rec.receipt_id}`}
                        title={
                          vendorDiffersFromOcr && rec.extracted.vendor
                            ? `Read from the receipt as "${rec.extracted.vendor}"`
                            : undefined
                        }
                      >
                        {displayVendor ? (
                          <div className="cell-focal">{displayVendor}</div>
                        ) : (
                          <>
                            <div className="cell-focal">{rec.filename}</div>
                            <div style={{ fontSize: "var(--text-xs)", color: "var(--text-muted)" }}>
                              Photo attached — open it to enter the vendor and total
                            </div>
                          </>
                        )}
                      </td>
                      {(() => {
                        if (approvedSplits.length > 1) {
                          const breakdownTooltip = approvedSplits
                            .map((s) => {
                              const acctName = coaNameByCode.get(s.category_account) || s.account_name;
                              const label = acctName
                                ? `${s.category_account} ${acctName}`
                                : s.category_account;
                              return `${label} (${formatMoney(s.amount)})`;
                            })
                            .join(", ");
                          const subtext =
                            approvedSplits
                              .map((s) => {
                                const acctName = coaNameByCode.get(s.category_account) || s.account_name;
                                return acctName
                                  ? `${s.category_account} ${acctName}`
                                  : s.category_account;
                              })
                              .slice(0, 3)
                              .join(", ") +
                            (approvedSplits.length > 3 ? ` +${approvedSplits.length - 3} more` : "");
                          return (
                            <td
                              data-label="Category"
                              data-testid={`receipt-suggested-gl-${rec.receipt_id}`}
                              title={breakdownTooltip}
                            >
                              <div style={{ fontWeight: 600 }}>Split ({approvedSplits.length})</div>
                              <div style={{ fontSize: "var(--text-xs)", color: "var(--text-secondary)" }}>
                                {subtext}
                              </div>
                            </td>
                          );
                        }
                        if (approvedSplits.length === 1) {
                          const code = approvedSplits[0].category_account;
                          const name = coaNameByCode.get(code) || approvedSplits[0].account_name;
                          const ocrCode = rec.extracted.suggested_category;
                          const recodedHint =
                            ocrCode && ocrCode !== code
                              ? `Suggested from the receipt: ${formatGlLabel(ocrCode)}`
                              : name
                                ? `${code} — ${name}`
                                : code;
                          return (
                            <td
                              data-label="Category"
                              data-testid={`receipt-suggested-gl-${rec.receipt_id}`}
                              title={recodedHint}
                            >
                              {name ? (
                                <>
                                  <span className="mono">{code}</span>
                                  <span> — {name}</span>
                                </>
                              ) : (
                                <span className="mono">{code}</span>
                              )}
                            </td>
                          );
                        }
                        const code = rec.extracted.suggested_category || defaultExpenseAccount;
                        const name = coaNameByCode.get(code);
                        return (
                          <td data-label="Category" data-testid={`receipt-suggested-gl-${rec.receipt_id}`}>
                            {name ? (
                              <>
                                <span className="mono">{code}</span>
                                <span> — {name}</span>
                              </>
                            ) : (
                              <span className="mono">{code}</span>
                            )}
                          </td>
                        );
                      })()}
                      <td
                        className="align-right money"
                        data-label="Total"
                        data-testid={`receipt-total-${rec.receipt_id}`}
                        title={
                          ocrDiffers && rec.extracted.total
                            ? `Read from the receipt as ${formatMoney(rec.extracted.total)}`
                            : postedTotal
                              ? "Approved split total"
                              : undefined
                        }
                      >
                        <div>{displayTotal ?? "—"}</div>
                      </td>
                      <td className="nowrap" data-label="Status">
                        <span className={`status-signal ${rec.status === "approved" ? "ok" : "warn"}`}>
                          <span className="dot" />
                          <span>{rec.status === "approved" ? "Posted" : "To review"}</span>
                        </span>
                      </td>
                      <td className="align-right nowrap row-actions">
                        {rec.status === "approved" ? (
                          <div style={{ display: "inline-flex", alignItems: "center", gap: 4 }}>
                            <button
                              type="button"
                              className="btn btn-ghost"
                              style={{
                                height: 26,
                                minHeight: 26,
                                padding: "0 6px",
                                gap: 4,
                                fontSize: 12,
                                color: "var(--ink-primary)",
                                fontWeight: 500,
                              }}
                              title={rec.filename}
                              data-testid={`view-receipt-file-${rec.receipt_id}`}
                              onClick={() => setReceiptPreviewTarget(rec)}
                            >
                              <Eye size={12} />
                              <span>View receipt</span>
                            </button>
                            <button
                              type="button"
                              className="btn btn-ghost"
                              style={{
                                height: 26,
                                minHeight: 26,
                                padding: "0 6px",
                                gap: 4,
                                fontSize: 12,
                                color: "var(--accent-ink)",
                                fontWeight: 500,
                              }}
                              disabled={loadingEntryId === rec.receipt_id}
                              title="Open the entry this receipt posted"
                              data-testid={`view-receipt-entry-${rec.receipt_id}`}
                              onClick={() => void handleViewPostedEntry(rec)}
                            >
                              <span>{loadingEntryId === rec.receipt_id ? "Loading…" : "View entry"}</span>
                              <ExternalLink size={11} />
                            </button>
                          </div>
                        ) : (
                          <RowActionMenu
                            menuLabel={`Actions for receipt ${displayVendor ?? rec.filename}`}
                            primary={{
                              label: "Review",
                              disabled: !caps.can_post_journal,
                              onClick: () => openApproveDrawer(rec),
                              testId: `approve-receipt-btn-${rec.receipt_id}`,
                            }}
                          />
                        )}
                      </td>
                    </tr>
                    );
                  })}
              </tbody>
            </table>
          </div>
        )}
        {canUpload && (
          <label
            className={`receipt-drop${draggingFiles ? " is-dragging" : ""}${liveReceipts.length === 0 ? " is-alone" : ""}`}
            data-testid="receipt-dropzone"
            onDragOver={(e) => {
              e.preventDefault();
              setDraggingFiles(true);
            }}
            onDragLeave={() => setDraggingFiles(false)}
            onDrop={(e) => {
              e.preventDefault();
              setDraggingFiles(false);
              if (e.dataTransfer.files && e.dataTransfer.files.length > 0) {
                void handleUpload(e.dataTransfer.files);
              }
            }}
          >
            <FileUp size={16} className="receipt-drop-icon" />
            <span className="receipt-drop-text">
              <span className="receipt-drop-title">
                {uploadingBatch ? (
                  "Uploading…"
                ) : (
                  <>
                    <span className="receipt-drop-wide">Drop receipts here, or choose files</span>
                    <span className="receipt-drop-phone">Choose receipt photos or PDFs</span>
                  </>
                )}
              </span>
              <span className="receipt-drop-detail">Photos or PDFs, as many as you like</span>
            </span>
            <input
              type="file"
              accept="application/pdf,image/*"
              multiple
              hidden
              disabled={uploadingBatch}
              data-testid="receipt-file-input"
              onChange={(e) => {
                const files = e.target.files;
                if (files && files.length > 0) {
                  void handleUpload(files);
                }
                e.currentTarget.value = "";
              }}
            />
          </label>
        )}
      </section>

      <DrawerModal
        open={Boolean(reviewReceipt)}
        onClose={() => setReviewReceipt(null)}
        title="Review receipt"
        width="xl"
        testId="approve-receipt-drawer"
        footer={
          <>
            <button type="button" className="btn" onClick={() => setReviewReceipt(null)}>
              Cancel
            </button>
            <button
              type="submit"
              form="approve-receipt-form"
              className="btn btn-primary"
              disabled={approving || (!attachOnlyJournalId && !source)}
              data-testid="confirm-approve-receipt-btn"
            >
              {approving ? "Saving…" : attachOnlyJournalId ? "Attach receipt"
                : source?.role === "payable" ? "Save unpaid bill" : "Post receipt"}
            </button>
          </>
        }
      >
        {reviewReceipt && (
          <div className="receipt-review">
            <ReceiptAttachmentPreview
              tenant={activeTenant}
              liveAuthenticated={liveAuthenticated}
              attachmentId={reviewReceipt.attachment_id}
              filename={reviewReceipt.filename}
              mimeType={reviewReceipt.mime_type}
              testId="receipt-preview-pane"
              minHeight={340}
              maxHeight={520}
            />

            <form
              id="approve-receipt-form"
              onSubmit={(e) => void handleConfirmApprove(e)}
            >
              <div
                className="banner banner-info"
                data-testid="receipt-ocr-status"
                style={{ flexDirection: "column", alignItems: "stretch", gap: 6 }}
              >
                {hasOcrExtraction(reviewReceipt) ? (
                  <div>
                    Filled in from the receipt
                    {String(reviewReceipt.extracted.confidence ?? "").toLowerCase() === "low"
                      ? ", but it was hard to read: check every figure."
                      : ". Check the vendor and total against it."}
                    {reviewReceipt.extracted.suggested_category_reason && (
                      <div className="cell-muted">
                        Category{" "}
                        {formatGlLabel(reviewReceipt.extracted.suggested_category || defaultExpenseAccount)} because{" "}
                        {reviewReceipt.extracted.suggested_category_reason.charAt(0).toLowerCase() +
                          reviewReceipt.extracted.suggested_category_reason.slice(1)}
                        .
                      </div>
                    )}
                  </div>
                ) : (
                  <span>Enter the vendor and total from the receipt.</span>
                )}
                {reviewReceipt.ocr_raw_text && reviewReceipt.ocr_raw_text.trim().length > 0 && (
                  <details data-testid="drawer-ocr-details">
                    <summary
                      style={{
                        cursor: "pointer",
                        fontSize: "11px",
                        color: "var(--ink-secondary)",
                        fontWeight: 500,
                      }}
                      data-testid="drawer-toggle-ocr-text"
                    >
                      Show the text read from the receipt
                    </summary>
                    <pre
                      className="mono"
                      data-testid="drawer-receipt-ocr-text"
                      style={{
                        margin: "6px 0 0",
                        padding: "8px 10px",
                        maxHeight: 160,
                        overflowY: "auto",
                        whiteSpace: "pre-wrap",
                        wordBreak: "break-word",
                        fontSize: "11px",
                        lineHeight: 1.4,
                        background: "var(--bg-panel)",
                        border: "1px solid var(--border-hairline)",
                        borderRadius: "var(--radius-sm)",
                      }}
                    >
                      {reviewReceipt.ocr_raw_text}
                    </pre>
                  </details>
                )}
              </div>

              <div className="form-grid">
                <div className="field">
                  <label htmlFor="rcp-vendor">Vendor name</label>
                  <input
                    id="rcp-vendor"
                    className="input"
                    value={approveVendor}
                    onChange={(e) => setApproveVendor(e.target.value)}
                    required
                  />
                </div>
                <div className="field">
                  <label htmlFor="rcp-date">Receipt date</label>
                  <input
                    id="rcp-date"
                    type="date"
                    className="input mono"
                    value={approveDate}
                    onChange={(e) => setApproveDate(e.target.value)}
                    required
                  />
                </div>
              </div>
              <div className="field">
                <label htmlFor="rcp-paid-from">Payment source</label>
                <PostingAccountSelect
                  id="rcp-paid-from"
                  accounts={paidFromOptions}
                  value={paidFromAccount}
                  label={sourceLabel}
                  disabled={Boolean(attachOnlyJournalId)}
                  onChange={(e) => {
                    setSourceCode(e.target.value);
                    setLinkStatementLineId("");
                  }}
                  data-testid="receipt-paid-from-select"
                />
              </div>
              <div className="field">
                <label htmlFor="rcp-attach-only">Attach to an entry already posted (optional)</label>
                <JournalEntrySelect
                  id="rcp-attach-only"
                  value={attachOnlyJournalId}
                  onChange={setAttachOnlyJournalId}
                  nearDate={approveDate}
                  nearAmount={reviewReceipt.extracted.total}
                  testId="receipt-attach-entry"
                />
              </div>

              {!attachOnlyJournalId && statementLineOptions.length > 0 && (
                <div className="field">
                  <label htmlFor="rcp-stmt-line">Matching bank transaction</label>
                  <select
                    id="rcp-stmt-line"
                    className="select"
                    value={linkedStatementLineId}
                    onChange={(e) => setLinkStatementLineId(e.target.value)}
                  >
                    <option value="">Don't link a bank transaction</option>
                    {statementLineOptions.map((line) => (
                      <option key={line.id} value={line.id}>
                        {line.label}
                      </option>
                    ))}
                  </select>
                </div>
              )}

              {!attachOnlyJournalId.trim() && (
                <div className="card" style={{ margin: 0 }}>
                  <div className="card-header">
                    <span className="card-title">
                      Expense total{" "}
                      <span className="money" data-testid="receipt-splits-net-total">
                        {formatMoney(splits.reduce((sum, r) => sum + parseDecimal(r.amount), 0))}
                      </span>
                    </span>
                    <button
                      type="button"
                      className="btn"
                      data-testid="receipt-add-split-btn"
                      onClick={() =>
                        setSplits((prev) => [
                          ...prev,
                          {
                            id: `rcp-split-${Date.now()}`,
                            category_account: defaultExpenseAccount,
                            amount: "0.00",
                            job_or_wbs: "",
                            memo: "",
                          },
                        ])
                      }
                    >
                      <Plus size={12} />
                      <span>Add split</span>
                    </button>
                  </div>
                  <div className="card-body" style={{ display: "flex", flexDirection: "column", gap: 10 }}>
                    {splits.map((s, idx) => (
                      <div
                        key={s.id}
                        style={{
                          display: "flex",
                          flexDirection: "column",
                          gap: 6,
                          paddingTop: idx > 0 ? 10 : 0,
                          borderTop: idx > 0 ? "1px solid var(--line-subtle)" : undefined,
                        }}
                      >
                        <div className="receipt-split-amount">
                          <div className="field">
                            <label htmlFor={`rcp-acct-${idx}`}>Category</label>
                            <AccountSearchSelect
                              id={`rcp-acct-${idx}`}
                              accounts={activeAccounts}
                              value={s.category_account}
                              placeholder="Search account code or name…"
                              testId={`receipt-split-account-${idx}`}
                              onChange={(code) =>
                                setSplits((prev) =>
                                  prev.map((r) =>
                                    r.id === s.id ? { ...r, category_account: code } : r,
                                  ),
                                )
                              }
                            />
                          </div>
                          <div className="field">
                            <label htmlFor={`rcp-amt-${idx}`}>Amount ($)</label>
                            <input
                              id={`rcp-amt-${idx}`}
                              className="input mono num"
                              placeholder="0.00"
                              value={s.amount}
                              onChange={(e) =>
                                setSplits((prev) =>
                                  prev.map((r) => (r.id === s.id ? { ...r, amount: e.target.value } : r)),
                                )
                              }
                            />
                          </div>
                          <button
                            type="button"
                            className="btn btn-icon btn-ghost"
                            aria-label="Remove split line"
                            disabled={splits.length <= 1}
                            onClick={() => setSplits((prev) => prev.filter((r) => r.id !== s.id))}
                          >
                            <Trash2 size={13} />
                          </button>
                        </div>
                        <div className="receipt-split-details">
                          <div className="field">
                            <label htmlFor={`rcp-job-${idx}`}>
                              {isAgFarm ? "Enterprise / Field" : "Job / WBS"}
                            </label>
                            <input
                              id={`rcp-job-${idx}`}
                              className="input mono"
                              placeholder={isAgFarm ? "e.g. corn-2026" : "Optional"}
                              value={s.job_or_wbs}
                              onChange={(e) =>
                                setSplits((prev) =>
                                  prev.map((r) => (r.id === s.id ? { ...r, job_or_wbs: e.target.value } : r)),
                                )
                              }
                            />
                          </div>
                          <div className="field">
                            <label htmlFor={`rcp-memo-${idx}`}>Memo</label>
                            <input
                              id={`rcp-memo-${idx}`}
                              className="input"
                              value={s.memo}
                              onChange={(e) =>
                                setSplits((prev) =>
                                  prev.map((r) => (r.id === s.id ? { ...r, memo: e.target.value } : r)),
                                )
                              }
                            />
                          </div>
                        </div>
                      </div>
                    ))}
                    <div style={{ fontSize: "var(--fs-xs)", color: "var(--ink-muted)" }}>
                      Enter a negative amount (e.g. -320.00) for a credit or rebate offset line.
                    </div>
                  </div>
                </div>
              )}
            </form>
          </div>
        )}
      </DrawerModal>

      <DrawerModal
        open={Boolean(receiptPreviewTarget)}
        onClose={() => setReceiptPreviewTarget(null)}
        title="Original Receipt"
        subtitle={receiptPreviewTarget?.filename}
        variant="modal"
        width="lg"
        testId="receipt-file-preview-modal"
        footer={
          <>
            {receiptPreviewTarget &&
              (receiptPreviewTarget.linked_journal_id ||
                approvedMetaById[receiptPreviewTarget.receipt_id]?.journalId) && (
                <button
                  type="button"
                  className="btn"
                  onClick={() => void handleViewPostedEntry(receiptPreviewTarget)}
                >
                  <ExternalLink size={13} />
                  <span>View posted entry</span>
                </button>
              )}
            <button
              type="button"
              className="btn btn-primary"
              onClick={() => setReceiptPreviewTarget(null)}
            >
              Close
            </button>
          </>
        }
      >
        {receiptPreviewTarget && (
          <div style={{ display: "flex", flexDirection: "column", gap: 12 }}>
            <ReceiptAttachmentPreview
              tenant={activeTenant}
              liveAuthenticated={liveAuthenticated}
              attachmentId={receiptPreviewTarget.attachment_id}
              filename={receiptPreviewTarget.filename}
              mimeType={receiptPreviewTarget.mime_type}
              testId="approved-receipt-preview-pane"
              minHeight={380}
              maxHeight={540}
            />
            {receiptPreviewTarget.ocr_raw_text &&
              receiptPreviewTarget.ocr_raw_text.trim().length > 0 && (
                <details data-testid="receipt-preview-ocr-details">
                  <summary
                    style={{
                      cursor: "pointer",
                      fontSize: "var(--fs-xs)",
                      color: "var(--ink-muted)",
                      fontWeight: 500,
                    }}
                  >
                    Show the text read from the receipt
                  </summary>
                  <pre
                    className="mono"
                    style={{
                      margin: "6px 0 0",
                      padding: "8px 10px",
                      maxHeight: 180,
                      overflowY: "auto",
                      whiteSpace: "pre-wrap",
                      wordBreak: "break-word",
                      fontSize: "11px",
                      lineHeight: 1.4,
                      background: "var(--bg-panel)",
                      border: "1px solid var(--border-hairline)",
                      borderRadius: "var(--radius-sm)",
                    }}
                  >
                    {receiptPreviewTarget.ocr_raw_text}
                  </pre>
                </details>
              )}
          </div>
        )}
      </DrawerModal>

      <DrawerModal
        open={Boolean(inspectedEntry)}
        onClose={() => setInspectedEntry(null)}
        title={
          inspectedEntry
            ? inspectedEntry.receipt.approved_vendor ||
              approvedMetaById[inspectedEntry.receipt.receipt_id]?.vendor ||
              (inspectedEntry.entry ? getHumanEntryDescription(inspectedEntry.entry) : null) ||
              inspectedEntry.receipt.extracted.vendor ||
              inspectedEntry.receipt.filename
            : "Posted Receipt Entry"
        }
        variant="drawer"
        width="lg"
        testId="receipt-entry-drawer"
        footer={
          <>
            <button
              type="button"
              className="btn"
              onClick={() => {
                setInspectedEntry(null);
                emitNavHints({ "bomcad.books.reportsTab": "general-ledger" });
                navigate("books.reports");
              }}
            >
              <ExternalLink size={13} />
              <span>Open in General Ledger</span>
            </button>
            <button
              type="button"
              className="btn btn-primary"
              onClick={() => setInspectedEntry(null)}
            >
              Close
            </button>
          </>
        }
      >
        {inspectedEntry && (
          <div style={{ display: "flex", flexDirection: "column", gap: 14 }}>
            <ReceiptAttachmentPreview
              tenant={activeTenant}
              liveAuthenticated={liveAuthenticated}
              attachmentId={inspectedEntry.receipt.attachment_id}
              filename={inspectedEntry.receipt.filename}
              mimeType={inspectedEntry.receipt.mime_type}
              testId="receipt-entry-preview-pane"
              minHeight={260}
              maxHeight={400}
            />

            <div className="card" style={{ margin: 0 }}>
              <div className="card-header">
                <span className="card-title">Posted Entry</span>
                <span className={`status-signal ${inspectedEntry.entry?.is_reversed ? "neutral" : "ok"}`}>
                  <span className="dot" />
                  <span>{inspectedEntry.entry?.is_reversed ? "Reversed" : "Posted"}</span>
                </span>
              </div>
              <div className="card-body">
                <div className="kv-list">
                  <span className="kv-k">Posting Date</span>
                  <span className="kv-v mono">
                    {inspectedEntry.entry?.date ||
                      inspectedEntry.receipt.approved_date ||
                      approvedMetaById[inspectedEntry.receipt.receipt_id]?.date ||
                      inspectedEntry.receipt.extracted.date ||
                      "—"}
                  </span>
                  <span className="kv-k">Approved Total</span>
                  <span className="kv-v mono">
                    {inspectedEntry.postedTotal ? formatMoney(inspectedEntry.postedTotal) : "—"}
                  </span>
                  <span className="kv-k">Receipt File</span>
                  <span className="kv-v">{inspectedEntry.receipt.filename}</span>
                  {inspectedEntry.entry && (
                    <>
                      <span className="kv-k">Total Debits</span>
                      <span className="kv-v mono">
                        {formatMoney(inspectedEntry.entry.total_debit)}
                      </span>
                      <span className="kv-k">Total Credits</span>
                      <span className="kv-v mono">
                        {formatMoney(inspectedEntry.entry.total_credit)}
                      </span>
                    </>
                  )}
                </div>
              </div>
            </div>

            {inspectedEntry.entry && inspectedEntry.entry.lines.length > 0 && (
              <div className="card" style={{ margin: 0 }}>
                <div className="card-header">
                  <span className="card-title">
                    Debit / Credit Lines ({inspectedEntry.entry.lines.length})
                  </span>
                </div>
                <div className="card-body">
                  <div className="kv-list">
                    {inspectedEntry.entry.lines.map((line, i) => {
                      const dr = parseDecimal(line.debit);
                      const cr = parseDecimal(line.credit);
                      const amt = dr > 0 ? `Dr ${formatMoney(dr)}` : `Cr ${formatMoney(cr)}`;
                      const acctName = coaNameByCode.get(line.account) || line.account_name || "";
                      return (
                        <React.Fragment key={`${line.account}-${i}`}>
                          <span className="kv-k">
                            {acctName ? `${line.account} — ${acctName}` : line.account}
                          </span>
                          <span className="kv-v mono">
                            {line.memo ? `${amt} · ${line.memo}` : amt}
                          </span>
                        </React.Fragment>
                      );
                    })}
                  </div>
                </div>
              </div>
            )}

            {inspectedEntry.receipt.ocr_raw_text &&
              inspectedEntry.receipt.ocr_raw_text.trim().length > 0 && (
                <details data-testid="receipt-entry-ocr-details">
                  <summary
                    style={{
                      cursor: "pointer",
                      fontSize: "var(--fs-xs)",
                      color: "var(--ink-muted)",
                      fontWeight: 500,
                    }}
                  >
                    Show the text read from the receipt
                  </summary>
                  <pre
                    className="mono"
                    data-testid="receipt-entry-ocr-text"
                    style={{
                      margin: "6px 0 0",
                      padding: "8px 10px",
                      maxHeight: 180,
                      overflowY: "auto",
                      whiteSpace: "pre-wrap",
                      wordBreak: "break-word",
                      fontSize: "11px",
                      lineHeight: 1.4,
                      background: "var(--bg-panel)",
                      border: "1px solid var(--border-hairline)",
                      borderRadius: "var(--radius-sm)",
                    }}
                  >
                    {inspectedEntry.receipt.ocr_raw_text}
                  </pre>
                </details>
              )}
          </div>
        )}
      </DrawerModal>
    </>
  );
}
