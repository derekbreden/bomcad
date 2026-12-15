import { useEffect, useMemo, useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import {
  Lock,
  Printer,
} from "lucide-react";
import { bomcadApi } from "../../../api/client";
import { RowActionMenu } from "../../../components/RowActionMenu";
import {
  countOf,
  formatMoney,
  formatShortDate,
  parseDecimal,
  todayIsoDate,
  triggerBlobDownload,
} from "../../../lib/format";
import { useAppState, useCapabilities } from "../../../state/AppStateContext";
import type {
  PaperReconcileEntryDto,
  PaperReconcileHistoryItem,
  PaperReconcileStatusReport,
} from "../../../types/domain";
import { formatCheckbookRef } from "./booksExportUtils";
import { PREVIEW_CHECKBOOK_ENTRIES } from "./CheckbookActionModals";
import { resolveRegisterPayeeAndMemo } from "./checkbookRecords";
import { LoadErrorBanner } from "./LoadErrorBanner";

type PaperReconcileEntryWithHuman = PaperReconcileEntryDto & {
  display_description?: string | null;
  payee_name?: string | null;
};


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
        title: `Reconciled through ${formatShortDate(statementDate, true)}`,
        detail: `Ending balance ${formatMoney(report.ending_balance)}`,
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
      pushToast({ tone: "info", title: "Not saved", detail: "Bomcad isn't connected to your company." });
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
      pushToast({ tone: "ok", title: `Downloaded the reconciliation through ${formatShortDate(targetDate, true)}` });
    } catch (err) {
      reportApiError("Download the reconciliation", err);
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
                Ending balance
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
                Starting balance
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
              <span>{downloadingPdf ? "Preparing…" : "Print"}</span>
            </button>
            {report?.is_completed ? (
              <span className="status-signal ok">
                <span className="dot" />
                <span>Reconciled through {formatShortDate(statementDate, true)}</span>
              </span>
            ) : (
              <button
                type="button"
                className="btn btn-primary"
                style={{ height: 28, minHeight: 28, padding: "0 10px", fontSize: 12 }}
                disabled={!canMutateRecon || !canComplete || completing}
                title={
                  !canMutateRecon
                    ? "Your role can't finish a reconciliation"
                    : showPendingEndingPrompt
                      ? "Enter the ending balance from your statement first"
                      : !isBalanced
                        ? "Check off cleared items until the difference is $0.00"
                        : undefined
                }
                onClick={() => void handleComplete()}
                data-testid="paper-reconcile-complete-btn"
              >
                <Lock size={12} />
                <span>{completing ? "Finishing…" : "Finish reconciling"}</span>
              </button>
            )}
          </div>
        </div>

        {liveAuthenticated && statusQuery.error && (
          <div className="card-body">
            <LoadErrorBanner
              what="the reconciliation"
              error={statusQuery.error}
              onRetry={() => void statusQuery.refetch()}
            />
          </div>
        )}

        {report && (
          <div className="books-recon-strip">
            <div className="books-recon-figure is-key">
              <div className="books-recon-label">Statement ending balance</div>
              <div className={`books-recon-value money${showPendingEndingPrompt ? " cell-muted" : ""}`}>
                {showPendingEndingPrompt ? "Not entered" : formatMoney(report.ending_balance)}
              </div>
              <div className="books-recon-note">Started at {formatMoney(report.opening_cleared_balance)}</div>
            </div>
            <div className="books-recon-figure">
              <div className="books-recon-label">Cleared</div>
              <div className="books-recon-value money">{formatMoney(report.cleared_balance)}</div>
              <div className="books-recon-note">
                {clearedCount} of {entries.length} checked off
              </div>
            </div>
            <div className="books-recon-figure">
              <div className="books-recon-label">In the books on {formatShortDate(statementDate, true)}</div>
              <div className="books-recon-value money">{formatMoney(report.books_balance)}</div>
              <div className="books-recon-note">{countOf(report.uncleared_entries.length, "item")} not cleared</div>
            </div>
            <div className="books-recon-figure is-key" data-testid="paper-recon-difference-card">
              <div className="books-recon-label">Difference</div>
              <div
                className={`books-recon-value money${showPendingEndingPrompt ? " cell-muted" : isBalanced ? " money-pos" : " money-neg"}`}
                data-testid="paper-recon-difference"
              >
                {showPendingEndingPrompt ? "—" : formatMoney(report.difference)}
              </div>
              <div className="books-recon-note">
                {showPendingEndingPrompt
                  ? "Enter the statement's ending balance"
                  : isBalanced
                    ? "Ready to finish"
                    : "Check off items until this is $0.00"}
              </div>
            </div>
          </div>
        )}

        <div className="table-wrap">
          <table className="data-table stack-on-phone">
            <thead>
              <tr>
                <th aria-label="Cleared" />
                <th>Date</th>
                <th>Ref</th>
                <th>Payee</th>
                <th className="align-right">{isLiability ? "Charge" : "Payment"}</th>
                <th className="align-right">{isLiability ? "Payment" : "Deposit"}</th>
              </tr>
            </thead>
            <tbody>
              {liveAuthenticated && statusQuery.isLoading && entries.length === 0 ? (
                <tr>
                  <td colSpan={6} style={{ textAlign: "center", color: "var(--text-muted)", padding: 20 }}>
                    Loading…
                  </td>
                </tr>
              ) : entries.length === 0 ? (
                <tr>
                  <td colSpan={6} style={{ textAlign: "center", color: "var(--text-muted)", padding: 20 }}>
                    Nothing posted to {accountName || "this account"} by {formatShortDate(statementDate, true)}.
                  </td>
                </tr>
              ) : (
                entries.map((rawEntry) => {
                  const entry = rawEntry as PaperReconcileEntryWithHuman;
                  const amt = parseDecimal(entry.amount);
                  const busy = togglingId === entry.journal_entry_id;
                  const { payee, memo } = resolveRegisterPayeeAndMemo(
                    {
                      id: entry.journal_entry_id,
                      date: entry.date,
                      reference: entry.reference,
                      description: entry.description,
                      display_description: entry.display_description,
                      payee_name: entry.payee_name,
                      is_reversed: false,
                      total_debit: "0",
                      total_credit: "0",
                      lines: [],
                    },
                    [],
                  );
                  const ref = formatCheckbookRef(entry.reference);
                  const outflow = isLiability ? amt > 0 : amt < 0;
                  return (
                    <tr
                      key={entry.journal_entry_id}
                      className={entry.cleared ? "books-recon-cleared" : undefined}
                      style={{ cursor: report?.is_completed ? "default" : "pointer" }}
                      onClick={() => {
                        if (canMutateRecon && !busy && !report?.is_completed) void handleToggle(entry);
                      }}
                    >
                      <td className="inline-on-phone" onClick={(e) => e.stopPropagation()}>
                        <input
                          type="checkbox"
                          checked={entry.cleared}
                          disabled={!canMutateRecon || busy || Boolean(report?.is_completed)}
                          aria-label={`Mark ${payee} cleared`}
                          data-testid={`paper-recon-toggle-${entry.journal_entry_id}`}
                          onChange={() => void handleToggle(entry)}
                        />
                      </td>
                      <td className="num date-cell inline-on-phone">{formatShortDate(entry.date)}</td>
                      <td className="num nowrap hide-on-phone">{ref === "—" ? "" : ref}</td>
                      <td className="lead-on-phone">
                        <div className="cell-focal">{payee}</div>
                        {memo && <div className="cell-muted">{memo}</div>}
                      </td>
                      <td className="align-right money" data-label={outflow ? (isLiability ? "Charge" : "Payment") : undefined}>
                        {outflow ? formatMoney(Math.abs(amt)) : ""}
                      </td>
                      <td
                        className="align-right money money-pos"
                        data-label={!outflow ? (isLiability ? "Payment" : "Deposit") : undefined}
                      >
                        {!outflow ? formatMoney(Math.abs(amt)) : ""}
                      </td>
                    </tr>
                  );
                })
              )}
            </tbody>
          </table>
        </div>
      </div>

      <div className="card" data-testid="paper-reconcile-history-card">
        <div className="card-header">
          <h2 className="card-title">Past reconciliations</h2>
        </div>
        {historyItems.length === 0 ? (
          <div className="card-body cell-muted">No statements reconciled yet.</div>
        ) : (
        <div className="table-wrap">
          <table className="data-table">
            <thead>
              <tr>
                <th>Statement</th>
                <th>Reconciled by</th>
                <th className="align-right">Ending balance</th>
                <th className="align-right">Items cleared</th>
                <th>Status</th>
                <th className="align-right" aria-label="Actions" />
              </tr>
            </thead>
            <tbody>
              {historyItems.map((item) => {
                  const isCompleted = item.status === "completed";
                  const busy = reopeningId === item.reconciliation_id;
                  return (
                    <tr key={item.reconciliation_id} data-testid={`paper-recon-history-${item.reconciliation_id}`}>
                      <td className="num date-cell">{formatShortDate(item.statement_date, true)}</td>
                      <td>
                        <div>{item.completed_by || "—"}</div>
                        <div style={{ fontSize: "var(--text-xs)", color: "var(--text-muted)" }}>
                          {item.status === "reopened" && item.reopened_at
                            ? `Reopened ${formatShortDate(item.reopened_at, true)}${item.reopen_reason ? ` · ${item.reopen_reason}` : ""}`
                            : item.completed_at
                              ? formatShortDate(item.completed_at, true)
                              : null}
                        </div>
                      </td>
                      <td className="align-right money">
                        {formatMoney(item.ending_balance)}
                      </td>
                      <td className="align-right mono">
                        {item.cleared_count}
                      </td>
                      <td>
                        <span className={`status-signal ${isCompleted ? "ok" : "warn"}`}>
                          <span className="dot" />
                          <span>{isCompleted ? "Reconciled" : "Reopened"}</span>
                        </span>
                      </td>
                      <td className="align-right">
                        <RowActionMenu
                          primary={{
                            label: "PDF",
                            disabled: downloadingPdf,
                            title: "Download the reconciliation",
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
                })}
            </tbody>
          </table>
        </div>
        )}
      </div>
    </div>
  );
}
