import { useEffect, useMemo, useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import {
  AlertTriangle,
  History,
  Lock,
  Printer,
  RefreshCw,
} from "lucide-react";
import { bomcadApi, formatApiError } from "../../../api/client";
import { RowActionMenu } from "../../../components/RowActionMenu";
import { formatMoney, parseDecimal, todayIsoDate, triggerBlobDownload } from "../../../lib/format";
import { useAppState, useCapabilities } from "../../../state/AppStateContext";
import type {
  PaperReconcileEntryDto,
  PaperReconcileHistoryItem,
  PaperReconcileStatusReport,
} from "../../../types/domain";
import { PREVIEW_CHECKBOOK_ENTRIES } from "./CheckbookActionModals";

type PaperReconcileEntryWithHuman = PaperReconcileEntryDto & {
  display_description?: string | null;
  payee_name?: string | null;
};

function stripRedundantReconcilePayee(text: string, payee: string): string {
  const trimmed = text.trim();
  if (!trimmed) return "";
  if (trimmed.toLowerCase() === payee.toLowerCase()) return "";
  const escaped = payee.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
  const prefixRe = new RegExp(
    `^(?:Check\\s*#?\\S+\\s+to\\s+)?${escaped}\\s*[—–:-]\\s*(.*)$`,
    "i",
  );
  const match = prefixRe.exec(trimmed);
  if (match) {
    const rest = match[1].trim();
    return rest.toLowerCase() === payee.toLowerCase() ? "" : rest;
  }
  return trimmed;
}

function extractTrailingNumber(token: string): string | null {
  const m = /(\d{1,6})$/.exec(token.trim());
  return m ? m[1] : null;
}

function formatReconcileRef(rawRef: string | null | undefined, fallbackId?: string | null): string {
  const ref = (rawRef || fallbackId || "").trim();
  if (!ref) return "—";

  if (/^#?\d{2,10}$/.test(ref)) return ref;
  const chkMatch = /^(?:CHK|CHECK)[\s#:-]*(\d{1,10})$/i.exec(ref);
  if (chkMatch) return `CHK-${chkMatch[1]}`;
  const achLongMatch = /^ACH-[A-Z0-9]+-(\d{1,8})$/i.exec(ref);
  if (achLongMatch) return `ACH-${achLongMatch[1]}`;
  const payRefMatch = /^(ACH|WIRE|EFT|CARD|DEBIT)[\s#:-]*(\d{1,8})$/i.exec(ref);
  if (payRefMatch) return `${payRefMatch[1].toUpperCase()}-${payRefMatch[2]}`;

  const upper = ref.toUpperCase();
  const tailNum = extractTrailingNumber(ref);

  if (upper.startsWith("LOAN-PAY:") || upper.startsWith("LOAN:") || upper.startsWith("LPAY")) {
    return tailNum ? `Loan #${tailNum}` : "Loan";
  }
  if (upper.startsWith("GRAIN-TKT:") || upper.startsWith("GTKT")) {
    return tailNum ? `Grain #${tailNum}` : "Grain";
  }
  if (upper.startsWith("FUEL:") || upper.startsWith("FUEL-")) {
    return tailNum ? `Fuel #${tailNum}` : "Fuel";
  }
  if (upper.startsWith("PATR:") || upper.startsWith("PATR-")) {
    return "Patronage";
  }
  if (upper.startsWith("RCPT-JE-") || upper.startsWith("RCPT-") || upper.startsWith("RCP-")) {
    return "Receipt";
  }
  if (upper.startsWith("OPEN:") || upper.startsWith("OPEN-")) {
    return "Opening";
  }
  if (upper.startsWith("CCC:") || upper.startsWith("CCC-")) {
    return tailNum ? `CCC #${tailNum}` : "CCC Loan";
  }
  if (upper.startsWith("CROP-SHARE:") || upper.startsWith("CSL-")) {
    return tailNum ? `Crop #${tailNum}` : "Crop Share";
  }
  if (upper.startsWith("AP-PAY") || upper.startsWith("BILL-")) {
    return tailNum ? `Bill #${tailNum}` : "Bill Pmt";
  }
  if (upper.startsWith("AR-PAY") || upper.startsWith("INV-")) {
    return tailNum ? `Inv #${tailNum}` : "Deposit";
  }
  if (upper.startsWith("XFER") || upper.startsWith("TRF")) {
    return "Transfer";
  }
  if (upper.startsWith("DEP:") || upper.startsWith("DEP-")) {
    return tailNum ? `Dep #${tailNum}` : "Deposit";
  }
  if (upper.startsWith("PAYROLL") || upper.startsWith("943")) {
    return "Payroll";
  }
  if (ref.includes(":")) {
    const prefix = ref.split(":")[0].replace(/[-_]+/g, " ").trim();
    const label = prefix ? prefix.charAt(0).toUpperCase() + prefix.slice(1).toLowerCase() : "";
    return tailNum && label ? `${label} #${tailNum}` : label || "—";
  }
  if (ref.length <= 12) return ref;
  return `${ref.slice(0, 10)}…`;
}

export interface PaperReconcilePanelProps {
  accountCode: string;
  accountName: string;
  isLiabilityAccount?: boolean;
}

export function PaperReconcilePanel({
  accountCode,
  accountName,
  isLiabilityAccount,
}: PaperReconcilePanelProps) {
  const { activeTenant, activeTenantObj, isLiveServerConnected, liveAuthenticated, pushToast, reportApiError } =
    useAppState();
  const caps = useCapabilities();
  const canMutateRecon = caps.can_post_journal || caps.can_close_period;
  const queryClient = useQueryClient();
  const companyCode = activeTenantObj?.companies?.[0];
  const isLiability =
    isLiabilityAccount ??
    (accountCode.startsWith("2") ||
      accountName.toLowerCase().includes("credit card") ||
      accountName.toLowerCase().includes("line of credit") ||
      accountName.toLowerCase().includes("loc") ||
      accountName.toLowerCase().includes("loan"));

  const [statementDate, setStatementDate] = useState(todayIsoDate);
  const [endingBalance, setEndingBalance] = useState("");
  const [openingBalance, setOpeningBalance] = useState("");

  useEffect(() => {
    setEndingBalance("");
  }, [accountCode]);
  const [togglingId, setTogglingId] = useState<string | null>(null);
  const [completing, setCompleting] = useState(false);
  const [downloadingPdf, setDownloadingPdf] = useState(false);
  const [reopeningId, setReopeningId] = useState<string | null>(null);

  // Offline preview state
  const [previewClearedIds, setPreviewClearedIds] = useState<string[]>(() =>
    (PREVIEW_CHECKBOOK_ENTRIES["1100"] ?? []).map((e) => e.id),
  );
  const [previewCompleted, setPreviewCompleted] = useState(false);
  const [previewHistory, setPreviewHistory] = useState<PaperReconcileHistoryItem[]>([]);

  const hasEndingBalance = endingBalance.trim() !== "";
  const endingBalNum = hasEndingBalance ? parseDecimal(endingBalance) : 0;

  const statusQuery = useQuery({
    queryKey: [
      "paper-reconcile-status",
      activeTenant,
      accountCode,
      statementDate,
      endingBalance,
      openingBalance,
    ],
    queryFn: () =>
      bomcadApi.getPaperReconcileStatus(activeTenant, {
        company: companyCode,
        account_code: accountCode,
        statement_date: statementDate,
        ending_balance: endingBalNum.toFixed(2),
        ...(openingBalance.trim() !== ""
          ? { opening_balance: parseDecimal(openingBalance).toFixed(2) }
          : {}),
      }),
    enabled: liveAuthenticated && Boolean(accountCode) && Boolean(statementDate),
    retry: false,
  });

  const historyQuery = useQuery({
    queryKey: ["paper-reconcile-history", activeTenant, accountCode],
    queryFn: () => bomcadApi.getPaperReconcileHistory(activeTenant, accountCode, companyCode),
    enabled: liveAuthenticated && Boolean(accountCode),
    retry: false,
  });

  const historyItems = useMemo<PaperReconcileHistoryItem[]>(() => {
    if (!isLiveServerConnected) return previewHistory;
    const raw = historyQuery.data;
    return Array.isArray(raw) ? raw : [];
  }, [isLiveServerConnected, historyQuery.data, previewHistory]);

  const report = useMemo<PaperReconcileStatusReport | null>(() => {
    if (isLiveServerConnected) {
      return statusQuery.data ?? null;
    }
    const baseEntries = PREVIEW_CHECKBOOK_ENTRIES[accountCode] ?? PREVIEW_CHECKBOOK_ENTRIES["1100"] ?? [];
    const opening = parseDecimal(openingBalance || "144322.40");
    const allEntries: PaperReconcileEntryDto[] = baseEntries.map((e) => ({
      journal_entry_id: e.id,
      date: e.date,
      reference: e.reference,
      description: e.description,
      amount: e.account_delta ?? "0.00",
      cleared: previewClearedIds.includes(e.id),
    }));
    const clearedSum = allEntries
      .filter((e) => e.cleared)
      .reduce((s, e) => s + parseDecimal(e.amount), 0);
    const clearedBal = opening + clearedSum;
    const diff = Math.round((endingBalNum - clearedBal) * 100) / 100;
    return {
      account_code: accountCode,
      account_name: accountName,
      statement_date: statementDate,
      opening_cleared_balance: opening.toFixed(2),
      ending_balance: endingBalNum.toFixed(2),
      cleared_entries_total: clearedSum.toFixed(2),
      cleared_balance: clearedBal.toFixed(2),
      difference: diff.toFixed(2),
      books_balance: (opening + allEntries.reduce((s, e) => s + parseDecimal(e.amount), 0)).toFixed(2),
      cleared_entry_ids: previewClearedIds,
      uncleared_entries: allEntries.filter((e) => !e.cleared),
      all_entries: allEntries,
      is_balanced: Math.abs(diff) < 0.005,
      is_completed: previewCompleted,
      status: previewCompleted ? "completed" : Math.abs(diff) < 0.005 ? "ready" : "in_progress",
      reconciliation_id: previewCompleted ? `PAPER-${accountCode}-${statementDate}` : undefined,
    };
  }, [
    isLiveServerConnected,
    statusQuery.data,
    accountCode,
    accountName,
    statementDate,
    endingBalNum,
    openingBalance,
    previewClearedIds,
    previewCompleted,
  ]);

  const handleToggle = async (entry: PaperReconcileEntryDto) => {
    if (report?.is_completed) return;
    const nextCleared = !entry.cleared;

    if (!isLiveServerConnected) {
      setPreviewClearedIds((prev) =>
        nextCleared
          ? Array.from(new Set([...prev, entry.journal_entry_id]))
          : prev.filter((id) => id !== entry.journal_entry_id),
      );
      return;
    }

    setTogglingId(entry.journal_entry_id);
    try {
      await bomcadApi.togglePaperReconcile(activeTenant, {
        company: companyCode,
        account_code: accountCode,
        statement_date: statementDate,
        journal_entry_id: entry.journal_entry_id,
        cleared: nextCleared,
        ending_balance: endingBalNum.toFixed(2),
      });
      await queryClient.invalidateQueries({
        queryKey: ["paper-reconcile-status", activeTenant, accountCode],
      });
    } catch (err) {
      reportApiError("Toggle cleared checkbook item", err);
    } finally {
      setTogglingId(null);
    }
  };

  const handleComplete = async () => {
    if (!canComplete || !report) return;

    if (!isLiveServerConnected) {
      const reconId = `PAPER-${accountCode}-${statementDate.replace(/-/g, "")}`;
      setPreviewCompleted(true);
      setPreviewHistory((prev) => [
        {
          reconciliation_id: reconId,
          account_code: accountCode,
          account_name: accountName,
          statement_date: statementDate,
          opening_cleared_balance: report.opening_cleared_balance,
          ending_balance: report.ending_balance,
          cleared_balance: report.cleared_balance,
          cleared_count: report.cleared_entry_ids.length,
          cleared_entry_ids: report.cleared_entry_ids,
          status: "completed",
          completed_by: "preview",
          completed_at: new Date().toISOString(),
        },
        ...prev.filter((h) => h.reconciliation_id !== reconId),
      ]);
      pushToast({
        tone: "ok",
        title: `Completed & Locked Paper Reconciliation (${accountCode})`,
        detail: `Balanced to ${formatMoney(report.ending_balance)} as of ${statementDate}.`,
      });
      return;
    }

    setCompleting(true);
    try {
      const reconId = `PAPER-${accountCode}-${statementDate.replace(/-/g, "")}`;
      await bomcadApi.completePaperReconcile(activeTenant, {
        company: companyCode,
        reconciliation_id: reconId,
        account_code: accountCode,
        statement_date: statementDate,
        ending_balance: hasEndingBalance ? endingBalNum.toFixed(2) : report.ending_balance,
        ...(openingBalance.trim() !== ""
          ? { opening_balance: parseDecimal(openingBalance).toFixed(2) }
          : {}),
        cleared_entry_ids: report.cleared_entry_ids,
      });
      await Promise.all([
        queryClient.invalidateQueries({ queryKey: ["paper-reconcile-status", activeTenant] }),
        queryClient.invalidateQueries({ queryKey: ["paper-reconcile-history", activeTenant] }),
        queryClient.invalidateQueries({ queryKey: ["books-reconcile-status", activeTenant] }),
        queryClient.invalidateQueries({ queryKey: ["finance-journal", activeTenant] }),
      ]);
      pushToast({
        tone: "ok",
        title: `Reconciliation Locked — ${accountCode} (${statementDate})`,
        detail: `Cleared balance matches your paper statement (${formatMoney(report.ending_balance)}, $0.00 difference).`,
      });
    } catch (err) {
      reportApiError("Complete paper statement reconciliation", err);
    } finally {
      setCompleting(false);
    }
  };

  const handleDownloadPdf = async (override?: {
    statement_date?: string;
    statement_ending_balance?: string;
    reconciliation_id?: string;
  }) => {
    const targetDate = override?.statement_date ?? statementDate;
    const targetEnding =
      override?.statement_ending_balance !== undefined
        ? override.statement_ending_balance
        : hasEndingBalance
          ? endingBalNum.toFixed(2)
          : undefined;
    const targetReconId = override?.reconciliation_id ?? report?.reconciliation_id;

    if (!isLiveServerConnected) {
      pushToast({
        tone: "info",
        title: `Reconciliation PDF prepared for ${accountCode} (${targetDate})`,
        detail: "Sign in to a live workspace to download the signed reconciliation PDF.",
      });
      return;
    }

    setDownloadingPdf(true);
    try {
      const res = await bomcadApi.downloadBankReconciliationPdf(activeTenant, {
        company: companyCode,
        account_code: accountCode,
        statement_date: targetDate,
        ...(targetEnding !== undefined ? { statement_ending_balance: targetEnding } : {}),
        ...(targetReconId ? { reconciliation_id: targetReconId } : {}),
      });
      triggerBlobDownload(
        res.blob,
        res.filename || `bank-reconciliation-${accountCode}-${targetDate}.pdf`,
      );
      pushToast({
        tone: "ok",
        title: `Downloaded Reconciliation PDF (${accountCode} · ${targetDate})`,
      });
    } catch (err) {
      reportApiError("Download bank reconciliation PDF", err);
    } finally {
      setDownloadingPdf(false);
    }
  };

  const handleReopenHistory = async (item: PaperReconcileHistoryItem) => {
    if (!isLiveServerConnected) {
      setPreviewCompleted(false);
      setPreviewHistory((prev) =>
        prev.map((h) =>
          h.reconciliation_id === item.reconciliation_id
            ? { ...h, status: "reopened", reopened_at: new Date().toISOString() }
            : h,
        ),
      );
      pushToast({
        tone: "info",
        title: `Reopened reconciliation ${item.reconciliation_id}`,
      });
      return;
    }

    setReopeningId(item.reconciliation_id);
    try {
      await bomcadApi.reopenPaperReconcile(
        activeTenant,
        item.reconciliation_id,
        "Reopened from Paper Statement Reconcile to adjust cleared items",
        companyCode,
      );
      await Promise.all([
        queryClient.invalidateQueries({ queryKey: ["paper-reconcile-status", activeTenant] }),
        queryClient.invalidateQueries({ queryKey: ["paper-reconcile-history", activeTenant] }),
        queryClient.invalidateQueries({ queryKey: ["books-reconcile-status", activeTenant] }),
      ]);
      pushToast({
        tone: "info",
        title: `Reopened ${item.reconciliation_id}`,
        detail: "You can now adjust cleared items and re-lock when difference returns to $0.00.",
      });
    } catch (err) {
      reportApiError(`Reopen reconciliation ${item.reconciliation_id}`, err);
    } finally {
      setReopeningId(null);
    }
  };

  const diffNum = report ? parseDecimal(report.difference) : 0;
  const hasServerProvidedEnding =
    report != null && Math.abs(parseDecimal(report.ending_balance)) >= 0.005;
  const showPendingEndingPrompt =
    !hasEndingBalance && !report?.is_completed && !hasServerProvidedEnding;
  const isBalanced =
    report && !showPendingEndingPrompt
      ? report.is_balanced || Math.abs(diffNum) < 0.005
      : false;
  const canComplete = Boolean(report && !report.is_completed && isBalanced);
  const entries = report?.all_entries ?? [];
  const clearedCount = entries.filter((e) => e.cleared).length;

  return (
    <div
      style={{ display: "flex", flexDirection: "column", gap: 10 }}
      data-testid="paper-reconcile-panel"
    >
      {/* Unified Reconcile Statement Bar, Summary Strip & Check-Off Register */}
      <div className="card">
        <div
          style={{
            display: "flex",
            alignItems: "flex-end",
            justifyContent: "space-between",
            flexWrap: "wrap",
            gap: 10,
            padding: "8px 12px",
            borderBottom: "1px solid var(--line-subtle)",
          }}
        >
          <div style={{ display: "flex", alignItems: "flex-end", gap: 10, flexWrap: "wrap" }}>
            <div style={{ display: "flex", flexDirection: "column", gap: 2 }}>
              <label
                htmlFor="paper-recon-date"
                style={{ fontSize: 11, fontWeight: 500, color: "var(--ink-muted)" }}
              >
                Statement date
              </label>
              <input
                id="paper-recon-date"
                type="date"
                className="input mono"
                style={{ width: 132, height: 28, padding: "2px 6px", fontSize: 12 }}
                value={statementDate}
                onChange={(e) => setStatementDate(e.target.value)}
                data-testid="paper-recon-date-input"
              />
            </div>
            <div style={{ display: "flex", flexDirection: "column", gap: 2 }}>
              <label
                htmlFor="paper-recon-ending"
                style={{ fontSize: 11, fontWeight: 500, color: "var(--ink-muted)" }}
              >
                Ending balance ($)
              </label>
              <input
                id="paper-recon-ending"
                className="input mono num"
                style={{ width: 114, height: 28, padding: "2px 8px", fontSize: 12 }}
                placeholder="0.00"
                value={endingBalance}
                onChange={(e) => setEndingBalance(e.target.value)}
                data-testid="paper-recon-ending-input"
              />
            </div>
            <div style={{ display: "flex", flexDirection: "column", gap: 2 }}>
              <label
                htmlFor="paper-recon-opening"
                style={{ fontSize: 11, fontWeight: 500, color: "var(--ink-muted)" }}
              >
                Opening override
              </label>
              <input
                id="paper-recon-opening"
                className="input mono num"
                style={{ width: 114, height: 28, padding: "2px 8px", fontSize: 12 }}
                placeholder={report?.opening_cleared_balance ?? "Auto"}
                value={openingBalance}
                onChange={(e) => setOpeningBalance(e.target.value)}
              />
            </div>
          </div>

          <div style={{ display: "flex", gap: 6, alignItems: "center", flexWrap: "wrap" }}>
            <button
              type="button"
              className="btn"
              style={{ height: 28, minHeight: 28, padding: "0 10px", fontSize: 12 }}
              disabled={downloadingPdf || !accountCode}
              onClick={() => void handleDownloadPdf()}
              data-testid="paper-reconcile-pdf-btn"
              title={`Print or download reconciliation PDF for ${accountCode} ${accountName}`}
            >
              <Printer size={12} />
              <span>{downloadingPdf ? "Generating…" : "Reconciliation PDF"}</span>
            </button>
            {report?.is_completed ? (
              <span className="badge badge-green">
                <Lock size={11} style={{ marginRight: 4 }} />
                Locked ({report.reconciliation_id || statementDate})
              </span>
            ) : (
              <button
                type="button"
                className="btn btn-primary"
                style={{ height: 28, minHeight: 28, padding: "0 10px", fontSize: 12 }}
                disabled={!canMutateRecon || !canComplete || completing}
                title={
                  !canMutateRecon
                    ? "Insufficient permissions to lock reconciliation"
                    : showPendingEndingPrompt
                      ? "Enter the ending balance from your statement first"
                      : !isBalanced
                        ? "Check off cleared items until difference reaches $0.00"
                        : undefined
                }
                onClick={() => void handleComplete()}
                data-testid="paper-reconcile-complete-btn"
              >
                <Lock size={12} />
                <span>{completing ? "Locking…" : "Complete & Lock"}</span>
              </button>
            )}
          </div>
        </div>

        {liveAuthenticated && statusQuery.error && (
          <div
            className="banner banner-error"
            style={{
              justifyContent: "space-between",
              alignItems: "center",
              margin: "8px 12px 0",
            }}
          >
            <div style={{ display: "flex", alignItems: "center", gap: 8 }}>
              <AlertTriangle size={15} style={{ color: "var(--status-red)" }} />
              <span>
                Unable to load reconciliation status — {formatApiError(statusQuery.error).message}
              </span>
            </div>
            <button type="button" className="btn" onClick={() => void statusQuery.refetch()}>
              <RefreshCw size={12} />
              <span>Retry</span>
            </button>
          </div>
        )}

        {/* Compact Horizontal Tie-Out Summary Strip */}
        {report && (
          <div
            style={{
              display: "grid",
              gridTemplateColumns: "repeat(4, minmax(0, 1fr))",
              background: "var(--bg-subtle)",
              borderBottom: "1px solid var(--line-default)",
            }}
          >
            <div style={{ padding: "6px 12px", borderRight: "1px solid var(--line-subtle)" }}>
              <div style={{ fontSize: 11, color: "var(--ink-muted)", whiteSpace: "nowrap" }}>
                Statement ending
              </div>
              <div style={{ display: "flex", alignItems: "baseline", gap: 6, flexWrap: "wrap" }}>
                <span
                  className="money"
                  style={{
                    fontSize: 14,
                    fontWeight: 600,
                    color: showPendingEndingPrompt ? "var(--ink-muted)" : undefined,
                  }}
                >
                  {showPendingEndingPrompt ? "—" : formatMoney(report.ending_balance)}
                </span>
                <span style={{ fontSize: 11, color: "var(--ink-muted)" }}>
                  Open {formatMoney(report.opening_cleared_balance)}
                </span>
              </div>
            </div>
            <div style={{ padding: "6px 12px", borderRight: "1px solid var(--line-subtle)" }}>
              <div style={{ fontSize: 11, color: "var(--ink-muted)", whiteSpace: "nowrap" }}>
                Cleared balance
              </div>
              <div style={{ display: "flex", alignItems: "baseline", gap: 6, flexWrap: "wrap" }}>
                <span className="money" style={{ fontSize: 14, fontWeight: 600 }}>
                  {formatMoney(report.cleared_balance)}
                </span>
                <span style={{ fontSize: 11, color: "var(--ink-muted)" }}>
                  {clearedCount}/{entries.length} checked
                </span>
              </div>
            </div>
            <div style={{ padding: "6px 12px", borderRight: "1px solid var(--line-subtle)" }}>
              <div
                style={{ fontSize: 11, color: "var(--ink-muted)", whiteSpace: "nowrap" }}
                title={`GL balance for ${accountCode} ${accountName} through ${statementDate}`}
              >
                Books balance (as of {statementDate})
              </div>
              <div style={{ display: "flex", alignItems: "baseline", gap: 6, flexWrap: "wrap" }}>
                <span className="money" style={{ fontSize: 14, fontWeight: 600 }}>
                  {formatMoney(report.books_balance)}
                </span>
                <span style={{ fontSize: 11, color: "var(--ink-muted)" }}>
                  {report.uncleared_entries.length} uncleared
                </span>
              </div>
            </div>
            <div style={{ padding: "6px 12px" }} data-testid="paper-recon-difference-card">
              <div style={{ fontSize: 11, color: "var(--ink-muted)", whiteSpace: "nowrap" }}>
                Difference
              </div>
              <div style={{ display: "flex", alignItems: "baseline", gap: 6, flexWrap: "wrap" }}>
                <span
                  className={
                    showPendingEndingPrompt
                      ? "money"
                      : `money ${isBalanced ? "money-pos" : "money-neg"}`
                  }
                  style={{
                    fontSize: 14,
                    fontWeight: 600,
                    color: showPendingEndingPrompt ? "var(--ink-muted)" : undefined,
                  }}
                  data-testid="paper-recon-difference"
                >
                  {showPendingEndingPrompt ? "—" : formatMoney(report.difference)}
                </span>
                <span
                  style={{
                    fontSize: 11,
                    color: showPendingEndingPrompt
                      ? "var(--ink-muted)"
                      : isBalanced
                        ? "var(--status-green)"
                        : "var(--ink-muted)",
                    fontWeight: isBalanced && !showPendingEndingPrompt ? 600 : 400,
                  }}
                >
                  {showPendingEndingPrompt
                    ? "Enter ending balance"
                    : isBalanced
                      ? "Balanced"
                      : "Target $0.00"}
                </span>
              </div>
            </div>
          </div>
        )}

        <div className="table-wrap">
          <table className="data-table" style={{ tableLayout: "fixed", width: "100%", fontSize: "12px" }}>
            <thead>
              <tr>
                <th style={{ width: 42, padding: "5px 6px" }}>Clr</th>
                <th style={{ width: 96, padding: "5px 6px" }}>Date</th>
                <th style={{ width: 108, padding: "5px 6px" }}>Ref / Check #</th>
                <th style={{ padding: "5px 6px" }}>Payee / Description</th>
                <th className="align-right" style={{ width: 102, padding: "5px 6px" }}>
                  {isLiability ? "Charge (+)" : "Payment (-)"}
                </th>
                <th className="align-right" style={{ width: 102, padding: "5px 6px" }}>
                  {isLiability ? "Payment (-)" : "Deposit (+)"}
                </th>
              </tr>
            </thead>
            <tbody>
              {liveAuthenticated && statusQuery.isLoading && entries.length === 0 ? (
                <tr>
                  <td colSpan={6} style={{ textAlign: "center", color: "var(--text-muted)", padding: 20 }}>
                    Loading transactions for {accountCode}…
                  </td>
                </tr>
              ) : entries.length === 0 ? (
                <tr>
                  <td colSpan={6} style={{ textAlign: "center", color: "var(--text-muted)", padding: 20 }}>
                    No entries on or before {statementDate} for account {accountCode}.
                  </td>
                </tr>
              ) : (
                entries.map((rawEntry) => {
                  const entry = rawEntry as PaperReconcileEntryWithHuman;
                  const amt = parseDecimal(entry.amount);
                  const busy = togglingId === entry.journal_entry_id;
                  const humanDesc =
                    entry.display_description?.trim() || entry.description || "Register Entry";
                  const explicitPayee =
                    typeof entry.payee_name === "string" ? entry.payee_name.trim() : "";
                  const primaryText = explicitPayee || humanDesc;
                  const subtitleText = explicitPayee
                    ? stripRedundantReconcilePayee(humanDesc, explicitPayee) || undefined
                    : undefined;
                  const rawRefText = entry.reference || entry.journal_entry_id;
                  const displayRef = formatReconcileRef(entry.reference, entry.journal_entry_id);
                  return (
                    <tr
                      key={entry.journal_entry_id}
                      style={{
                        minHeight: 30,
                        cursor: report?.is_completed ? "default" : "pointer",
                        background: entry.cleared ? "var(--accent-subtle)" : undefined,
                      }}
                      onClick={() => {
                        if (canMutateRecon && !busy && !report?.is_completed) void handleToggle(entry);
                      }}
                    >
                      <td style={{ padding: "4px 6px" }} onClick={(e) => e.stopPropagation()}>
                        <input
                          type="checkbox"
                          checked={entry.cleared}
                          disabled={!canMutateRecon || busy || Boolean(report?.is_completed)}
                          aria-label={`Mark ${displayRef} cleared`}
                          data-testid={`paper-recon-toggle-${entry.journal_entry_id}`}
                          onChange={() => void handleToggle(entry)}
                        />
                      </td>
                      <td className="mono date-cell" style={{ padding: "4px 6px" }}>
                        {entry.date}
                      </td>
                      <td
                        className="mono"
                        style={{
                          padding: "4px 6px",
                          overflow: "hidden",
                          textOverflow: "ellipsis",
                          whiteSpace: "nowrap",
                          color: displayRef === "—" ? "var(--ink-faint)" : undefined,
                        }}
                        title={rawRefText}
                      >
                        {displayRef}
                      </td>
                      <td
                        style={{
                          padding: "4px 6px",
                          minWidth: 0,
                        }}
                        title={subtitleText ? `${primaryText} — ${subtitleText}` : primaryText}
                      >
                        <div style={{ minWidth: 0, display: "flex", flexDirection: "column", gap: 1 }}>
                          <span
                            style={{
                              display: "block",
                              fontWeight: explicitPayee || entry.cleared ? 600 : 450,
                              overflow: "hidden",
                              textOverflow: "ellipsis",
                              whiteSpace: "nowrap",
                            }}
                          >
                            {primaryText}
                          </span>
                          {subtitleText && (
                            <span
                              style={{
                                display: "block",
                                fontSize: "11px",
                                color: "var(--ink-muted)",
                                fontWeight: 400,
                                overflow: "hidden",
                                textOverflow: "ellipsis",
                                whiteSpace: "nowrap",
                              }}
                            >
                              {subtitleText}
                            </span>
                          )}
                        </div>
                      </td>
                      <td className="align-right money money-neg" style={{ padding: "4px 6px" }}>
                        {isLiability
                          ? amt > 0
                            ? formatMoney(amt)
                            : "—"
                          : amt < 0
                            ? formatMoney(Math.abs(amt))
                            : "—"}
                      </td>
                      <td className="align-right money money-pos" style={{ padding: "4px 6px" }}>
                        {isLiability
                          ? amt < 0
                            ? formatMoney(Math.abs(amt))
                            : "—"
                          : amt > 0
                            ? formatMoney(amt)
                            : "—"}
                      </td>
                    </tr>
                  );
                })
              )}
            </tbody>
          </table>
        </div>
      </div>

      {/* Reconciliation History (Completed & Reopened) */}
      <div className="card" data-testid="paper-reconcile-history-card">
        <div className="card-header">
          <h2 className="card-title">
            <History size={14} />
            <span>Reconciliation History — {accountCode}</span>
          </h2>
          <span className="badge badge-neutral mono">
            {historyItems.length} {historyItems.length === 1 ? "statement" : "statements"}
          </span>
        </div>
        <div className="table-wrap">
          <table className="data-table" style={{ tableLayout: "fixed", width: "100%", fontSize: "12px" }}>
            <thead>
              <tr>
                <th style={{ width: 96, padding: "6px 6px" }}>Stmt Date</th>
                <th style={{ padding: "6px 6px" }}>Reconciliation</th>
                <th className="align-right" style={{ width: 98, padding: "6px 6px" }}>Ending Bal</th>
                <th className="align-right" style={{ width: 72, padding: "6px 6px" }}>Cleared</th>
                <th style={{ width: 96, padding: "6px 6px" }}>Status</th>
                <th className="align-right" style={{ width: 142, padding: "6px 6px" }}>Action</th>
              </tr>
            </thead>
            <tbody>
              {historyItems.length === 0 ? (
                <tr>
                  <td colSpan={6} style={{ textAlign: "center", color: "var(--text-muted)", padding: 16 }}>
                    No locked statements yet for {accountCode}. Lock a balanced statement above to build audit history.
                  </td>
                </tr>
              ) : (
                historyItems.map((item) => {
                  const isCompleted = item.status === "completed";
                  const busy = reopeningId === item.reconciliation_id;
                  return (
                    <tr key={item.reconciliation_id} data-testid={`paper-recon-history-${item.reconciliation_id}`}>
                      <td className="mono date-cell" style={{ padding: "6px 6px" }}>
                        {item.statement_date}
                      </td>
                      <td
                        className="mono"
                        style={{
                          padding: "6px 6px",
                          overflow: "hidden",
                          textOverflow: "ellipsis",
                          whiteSpace: "nowrap",
                        }}
                        title={item.reconciliation_id}
                      >
                        {item.reconciliation_id}
                      </td>
                      <td className="align-right money" style={{ padding: "6px 6px" }}>
                        {formatMoney(item.ending_balance)}
                      </td>
                      <td className="align-right mono" style={{ padding: "6px 6px" }}>
                        {item.cleared_count}
                      </td>
                      <td style={{ padding: "6px 6px" }}>
                        <span className={`badge ${isCompleted ? "badge-green" : "badge-amber"}`}>
                          {isCompleted ? "Completed" : "Reopened"}
                        </span>
                      </td>
                      <td className="align-right" style={{ padding: "6px 6px" }}>
                        <RowActionMenu
                          primary={{
                            label: "PDF",
                            disabled: downloadingPdf,
                            title: "Download Reconciliation PDF",
                            onClick: () =>
                              void handleDownloadPdf({
                                statement_date: item.statement_date,
                                statement_ending_balance: item.ending_balance,
                                reconciliation_id: item.reconciliation_id,
                              }),
                          }}
                          secondary={
                            isCompleted
                              ? {
                                  label: busy ? "…" : "Reopen",
                                  disabled: busy || !canMutateRecon,
                                  title: canMutateRecon
                                    ? "Reopen reconciliation to adjust cleared items"
                                    : "Insufficient permissions to reopen reconciliation",
                                  testId: `paper-recon-reopen-${item.reconciliation_id}`,
                                  onClick: () => void handleReopenHistory(item),
                                }
                              : undefined
                          }
                        />
                      </td>
                    </tr>
                  );
                })
              )}
            </tbody>
          </table>
        </div>
      </div>
    </div>
  );
}
