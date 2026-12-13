import React, { useMemo, useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { Camera, CheckCircle2, FileText, Plus, Trash2 } from "lucide-react";
import { DrawerModal } from "../../../components/DrawerModal";
import { bomcadApi } from "../../../api/client";
import { formatMoney, parseDecimal, todayIsoDate } from "../../../lib/format";
import { captureReceiptNative, hasNativeReceiptCamera } from "../../../lib/nativeBridge";
import { useAppState } from "../../../state/AppStateContext";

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

export interface StagedPreviewReceipt {
  id: string;
  filename: string;
  mimeType: string;
  sizeBytes: number;
  base64Prefix: string;
  status?: string;
}

interface ReceiptSplitDraft {
  id: string;
  category_account: string;
  amount: string;
  job_or_wbs: string;
  memo: string;
}

export interface ReceiptInboxPanelProps {
  stagedPreviewReceipts: StagedPreviewReceipt[];
  coaAccounts?: Array<{ code: string; name: string }>;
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
        extracted: {
          extractor_mode: typeof ext.extractor_mode === "string" ? ext.extractor_mode : undefined,
          vendor: typeof ext.vendor === "string" ? ext.vendor : null,
          date: typeof ext.date === "string" ? ext.date : null,
          subtotal: ext.subtotal != null ? String(ext.subtotal) : null,
          tax: ext.tax != null ? String(ext.tax) : null,
          total: ext.total != null ? String(ext.total) : null,
          confidence: typeof ext.confidence === "string" ? ext.confidence : undefined,
          suggested_category:
            typeof ext.suggested_category === "string" ? ext.suggested_category : "6320",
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

export function ReceiptInboxPanel({
  stagedPreviewReceipts,
  coaAccounts = [],
}: ReceiptInboxPanelProps) {
  const { activeTenant, isLiveServerConnected, liveAuthenticated, pushToast, reportApiError } =
    useAppState();
  const queryClient = useQueryClient();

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

  const [capturingNative, setCapturingNative] = useState(false);
  const [reviewReceipt, setReviewReceipt] = useState<LiveReceiptRecord | null>(null);
  const [approveVendor, setApproveVendor] = useState("");
  const [approveDate, setApproveDate] = useState(todayIsoDate);
  const [paidFromAccount, setPaidFromAccount] = useState("2050");
  const [attachOnlyJournalId, setAttachOnlyJournalId] = useState("");
  const [linkStatementLineId, setLinkStatementLineId] = useState("");
  const [splits, setSplits] = useState<ReceiptSplitDraft[]>([]);
  const [approving, setApproving] = useState(false);

  const nativeCameraAvailable = hasNativeReceiptCamera();

  const openApproveDrawer = (rec: LiveReceiptRecord) => {
    setReviewReceipt(rec);
    setApproveVendor(rec.extracted.vendor ?? rec.filename.replace(/\.[^.]+$/, ""));
    setApproveDate(rec.extracted.date ?? todayIsoDate());
    setPaidFromAccount("2050");
    setAttachOnlyJournalId("");
    setLinkStatementLineId(rec.extracted.candidate_statement_line_ids?.[0] ?? "");
    const amt = rec.extracted.total ? parseDecimal(rec.extracted.total).toFixed(2) : "0.00";
    setSplits([
      {
        id: "rcp-split-1",
        category_account: rec.extracted.suggested_category || "6320",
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
      pushToast({
        tone: "ok",
        title: `Captured receipt photo: ${captured.filename}`,
        detail: captured.ocrText
          ? "On-device text extracted and added to Receipt Inbox."
          : `${captured.byteLength < 1024 ? `${captured.byteLength} B` : `${(captured.byteLength / 1024).toFixed(1)} KB`} added to Receipt Inbox.`,
      });
    } catch (err) {
      reportApiError("Capture native receipt photo", err);
    } finally {
      setCapturingNative(false);
    }
  };

  const handleConfirmApprove = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!reviewReceipt) return;

    const cleanedSplits = splits
      .filter((s) => s.category_account.trim() && parseDecimal(s.amount) > 0)
      .map((s) => ({
        category_account: s.category_account.trim(),
        amount: parseDecimal(s.amount).toFixed(2),
        ...(s.job_or_wbs.trim() ? { job_or_wbs: s.job_or_wbs.trim() } : {}),
        memo: s.memo.trim(),
      }));

    if (!attachOnlyJournalId.trim() && cleanedSplits.length === 0) {
      pushToast({
        tone: "warn",
        title: "Enter at least one positive expense split line",
        detail: "Or specify an existing Journal Entry ID to attach as evidence only.",
      });
      return;
    }

    setApproving(true);
    try {
      await bomcadApi.booksOp(activeTenant, "books.receipts.approve", {
        receipt_id: reviewReceipt.receipt_id,
        date: approveDate,
        vendor: approveVendor.trim(),
        paid_from_account: paidFromAccount,
        ...(attachOnlyJournalId.trim()
          ? { attach_only_to_journal_id: attachOnlyJournalId.trim() }
          : {}),
        ...(linkStatementLineId.trim()
          ? { link_statement_line_id: linkStatementLineId.trim() }
          : {}),
        splits: attachOnlyJournalId.trim() ? [] : cleanedSplits,
      });
      await Promise.all([
        queryClient.invalidateQueries({ queryKey: ["books-receipts", activeTenant] }),
        queryClient.invalidateQueries({ queryKey: ["books-bills", activeTenant] }),
        queryClient.invalidateQueries({ queryKey: ["books-statements", activeTenant] }),
        queryClient.invalidateQueries({ queryKey: ["statements", activeTenant] }),
        queryClient.invalidateQueries({ queryKey: ["overview", activeTenant] }),
      ]);
      pushToast({
        tone: "ok",
        title: `Approved & Posted Receipt ${reviewReceipt.receipt_id}`,
        detail: attachOnlyJournalId.trim()
          ? `Attached as evidence to ${attachOnlyJournalId.trim()} (zero duplicate expense).`
          : `Posted ${cleanedSplits.length} expense line(s) paid from GL ${paidFromAccount}.`,
      });
      setReviewReceipt(null);
    } catch (err) {
      reportApiError(`Approve receipt ${reviewReceipt.receipt_id}`, err);
    } finally {
      setApproving(false);
    }
  };

  const pendingCount = liveReceipts.filter((r) => r.status !== "approved").length;

  return (
    <>
      {stagedPreviewReceipts.length > 0 && (
        <div className="banner banner-ok">
          <div>
            <strong>
              {stagedPreviewReceipts.length} receipt(s) staged for review
            </strong>
            <div style={{ fontSize: "var(--text-xs)", color: "var(--text-secondary)" }}>
              Latest: {stagedPreviewReceipts[0].filename} (
              {stagedPreviewReceipts[0].sizeBytes < 1024
                ? `${stagedPreviewReceipts[0].sizeBytes} B`
                : `${(stagedPreviewReceipts[0].sizeBytes / 1024).toFixed(1)} KB`}
              )
            </div>
          </div>
        </div>
      )}

      {(liveAuthenticated || nativeCameraAvailable) && (
        <div className="card" data-testid="receipt-inbox-panel">
          <div className="card-header">
            <h2 className="card-title">
              <FileText size={14} />
              <span>
                Persisted Receipt Review Inbox ({liveReceipts.length} stored · {pendingCount} needs
                review)
              </span>
            </h2>
            <div style={{ display: "flex", gap: 6, alignItems: "center" }}>
              {nativeCameraAvailable && (
                <button
                  type="button"
                  className="btn btn-primary"
                  disabled={capturingNative}
                  onClick={() => void handleNativeCameraCapture()}
                  data-testid="native-camera-receipt-btn"
                >
                  <Camera size={13} />
                  <span>
                    {capturingNative ? "Capturing…" : "Capture Receipt (Camera + OCR)"}
                  </span>
                </button>
              )}
            </div>
          </div>
          <div className="table-wrap">
            <table className="data-table">
              <thead>
                <tr>
                  <th>Receipt ID</th>
                  <th>File</th>
                  <th>Extracted Vendor & Date</th>
                  <th>Suggested GL</th>
                  <th className="align-right">Extracted Total</th>
                  <th>Status</th>
                  <th className="align-right">Action</th>
                </tr>
              </thead>
              <tbody>
                {liveReceipts.length === 0 ? (
                  <tr>
                    <td
                      colSpan={7}
                      style={{ textAlign: "center", color: "var(--text-muted)", padding: 14 }}
                    >
                      {receiptsQuery.isLoading
                        ? "Loading persisted receipt inbox…"
                        : "No uploaded receipts yet — upload a PDF/image above to persist and review."}
                    </td>
                  </tr>
                ) : (
                  liveReceipts.map((rec) => (
                    <tr key={rec.receipt_id}>
                      <td className="mono" style={{ fontWeight: 700 }}>
                        {rec.receipt_id}
                      </td>
                      <td>
                        <div>{rec.filename}</div>
                        <div className="mono" style={{ fontSize: "var(--text-xs)", color: "var(--text-muted)" }}>
                          {rec.mime_type}
                        </div>
                      </td>
                      <td>
                        <div>{rec.extracted.vendor || "Unparsed vendor"}</div>
                        <div className="mono" style={{ fontSize: "var(--text-xs)", color: "var(--text-secondary)" }}>
                          {rec.extracted.date || "Date not detected"}
                        </div>
                      </td>
                      <td className="mono">{rec.extracted.suggested_category || "6320"}</td>
                      <td className="align-right money">
                        {rec.extracted.total ? formatMoney(rec.extracted.total) : "—"}
                      </td>
                      <td>
                        <span
                          className={`badge ${
                            rec.status === "approved" ? "badge-green" : "badge-amber"
                          }`}
                        >
                          {rec.status === "approved" ? "Approved & Posted" : "Needs Review"}
                        </span>
                      </td>
                      <td className="align-right">
                        {rec.status === "approved" ? (
                          <span className="mono" style={{ fontSize: "var(--text-xs)", color: "var(--text-secondary)" }}>
                            {rec.linked_journal_id || "Posted"}
                          </span>
                        ) : (
                          <button
                            type="button"
                            className="btn btn-primary"
                            onClick={() => openApproveDrawer(rec)}
                            data-testid={`approve-receipt-btn-${rec.receipt_id}`}
                          >
                            <CheckCircle2 size={12} />
                            <span>Approve & Post</span>
                          </button>
                        )}
                      </td>
                    </tr>
                  ))
                )}
              </tbody>
            </table>
          </div>
        </div>
      )}

      <DrawerModal
        open={Boolean(reviewReceipt)}
        onClose={() => setReviewReceipt(null)}
        title="Review & Approve Receipt"
        subtitle={
          reviewReceipt
            ? `${reviewReceipt.receipt_id} · ${reviewReceipt.filename} (SHA-256 ${reviewReceipt.sha256.slice(0, 12)})`
            : undefined
        }
        width="lg"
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
              disabled={approving}
              data-testid="confirm-approve-receipt-btn"
            >
              {approving ? "Posting…" : "Approve & Post to GL"}
            </button>
          </>
        }
      >
        {reviewReceipt && (
          <form
            id="approve-receipt-form"
            onSubmit={(e) => void handleConfirmApprove(e)}
            style={{ display: "flex", flexDirection: "column", gap: 12 }}
          >
            <datalist id="receipt-coa-options">
              {coaAccounts.map((a) => (
                <option key={a.code} value={a.code}>
                  {a.code} — {a.name}
                </option>
              ))}
            </datalist>

            {reviewReceipt.extracted.suggested_category_reason && (
              <div className="banner banner-info">
                OCR Suggestion ({reviewReceipt.extracted.confidence ?? "local"}):{" "}
                <strong>{reviewReceipt.extracted.suggested_category}</strong> —{" "}
                {reviewReceipt.extracted.suggested_category_reason}
              </div>
            )}

            <div className="form-grid">
              <div className="field">
                <label htmlFor="rcp-vendor">Vendor Name</label>
                <input
                  id="rcp-vendor"
                  className="input"
                  value={approveVendor}
                  onChange={(e) => setApproveVendor(e.target.value)}
                  required
                />
              </div>
              <div className="field">
                <label htmlFor="rcp-date">Receipt Date</label>
                <input
                  id="rcp-date"
                  type="date"
                  className="input mono"
                  value={approveDate}
                  onChange={(e) => setApproveDate(e.target.value)}
                  required
                />
              </div>
              <div className="field">
                <label htmlFor="rcp-paid-from">Paid From GL Account</label>
                <select
                  id="rcp-paid-from"
                  className="select mono"
                  value={paidFromAccount}
                  onChange={(e) => setPaidFromAccount(e.target.value)}
                >
                  <option value="2050">2050 — Business Credit Card</option>
                  <option value="1100">1100 — Operating Checking</option>
                  <option value="2100">2100 — Accounts Payable</option>
                </select>
              </div>
              <div className="field">
                <label htmlFor="rcp-attach-only">Attach-Only Journal ID (Optional)</label>
                <input
                  id="rcp-attach-only"
                  className="input mono"
                  placeholder="Avoids duplicate expense if already posted"
                  value={attachOnlyJournalId}
                  onChange={(e) => setAttachOnlyJournalId(e.target.value)}
                />
              </div>
            </div>

            {reviewReceipt.extracted.candidate_statement_line_ids &&
              reviewReceipt.extracted.candidate_statement_line_ids.length > 0 && (
                <div className="field">
                  <label htmlFor="rcp-stmt-line">Link Matched Bank Statement Line</label>
                  <select
                    id="rcp-stmt-line"
                    className="select mono"
                    value={linkStatementLineId}
                    onChange={(e) => setLinkStatementLineId(e.target.value)}
                  >
                    <option value="">Do not link statement line</option>
                    {reviewReceipt.extracted.candidate_statement_line_ids.map((sid) => (
                      <option key={sid} value={sid}>
                        {sid}
                      </option>
                    ))}
                  </select>
                </div>
              )}

            {!attachOnlyJournalId.trim() && (
              <div className="card" style={{ margin: 0 }}>
                <div className="card-header">
                  <span className="card-title">Expense Distribution Lines</span>
                  <button
                    type="button"
                    className="btn"
                    onClick={() =>
                      setSplits((prev) => [
                        ...prev,
                        {
                          id: `rcp-split-${Date.now()}`,
                          category_account: "6320",
                          amount: "0.00",
                          job_or_wbs: "",
                          memo: "",
                        },
                      ])
                    }
                  >
                    <Plus size={12} />
                    <span>Add Split</span>
                  </button>
                </div>
                <div className="card-body" style={{ display: "flex", flexDirection: "column", gap: 8 }}>
                  {splits.map((s, idx) => (
                    <div
                      key={s.id}
                      style={{
                        display: "grid",
                        gridTemplateColumns: "repeat(auto-fit, minmax(110px, 1fr))",
                        gap: 6,
                        alignItems: "end",
                      }}
                    >
                      <div className="field">
                        <label htmlFor={`rcp-acct-${idx}`}>GL Account</label>
                        <input
                          id={`rcp-acct-${idx}`}
                          list="receipt-coa-options"
                          className="input mono"
                          value={s.category_account}
                          onChange={(e) =>
                            setSplits((prev) =>
                              prev.map((r) =>
                                r.id === s.id ? { ...r, category_account: e.target.value } : r,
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
                          value={s.amount}
                          onChange={(e) =>
                            setSplits((prev) =>
                              prev.map((r) => (r.id === s.id ? { ...r, amount: e.target.value } : r)),
                            )
                          }
                        />
                      </div>
                      <div className="field">
                        <label htmlFor={`rcp-job-${idx}`}>Job / WBS</label>
                        <input
                          id={`rcp-job-${idx}`}
                          className="input mono"
                          placeholder="Optional"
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
                  ))}
                </div>
              </div>
            )}
          </form>
        )}
      </DrawerModal>
    </>
  );
}
