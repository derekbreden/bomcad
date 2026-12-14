import { useMemo, useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import {
  AlertTriangle,
  CheckCircle2,
  ClipboardCheck,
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
  const [endingBalance, setEndingBalance] = useState(() =>
    isLiveServerConnected ? "0.00" : "148250.00",
  );
  const [openingBalance, setOpeningBalance] = useState("");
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

  const endingBalNum = parseDecimal(endingBalance);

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
    if (!report || !report.is_balanced || report.is_completed) return;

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
        ending_balance: endingBalNum.toFixed(2),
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
      override?.statement_ending_balance ??
      (report?.ending_balance ?? endingBalNum.toFixed(2));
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
        statement_ending_balance: targetEnding,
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
  const isBalanced = report ? report.is_balanced || Math.abs(diffNum) < 0.005 : false;
  const entries = report?.all_entries ?? [];
  const clearedCount = entries.filter((e) => e.cleared).length;

  return (
    <div
      style={{ display: "flex", flexDirection: "column", gap: "var(--gap-md)" }}
      data-testid="paper-reconcile-panel"
    >
      {/* Statement Header Input Card */}
      <div className="card">
        <div className="card-header" style={{ flexWrap: "wrap", gap: 8 }}>
          <h2 className="card-title">
            <ClipboardCheck size={14} />
            <span>
              Paper Statement Reconcile — {accountCode} {accountName}
            </span>
          </h2>
          <div style={{ display: "flex", gap: 8, alignItems: "center", flexWrap: "wrap" }}>
            <button
              type="button"
              className="btn"
              disabled={downloadingPdf || !accountCode}
              onClick={() => void handleDownloadPdf()}
              data-testid="paper-reconcile-pdf-btn"
            >
              <Printer size={13} />
              <span>{downloadingPdf ? "Generating PDF…" : "Print / Download Reconciliation PDF"}</span>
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
                disabled={!canMutateRecon || !report || !isBalanced || completing}
                title={!canMutateRecon ? "Insufficient permissions to lock reconciliation" : undefined}
                onClick={() => void handleComplete()}
                data-testid="paper-reconcile-complete-btn"
              >
                <Lock size={13} />
                <span>{completing ? "Locking…" : "Complete & Lock ($0.00 Diff)"}</span>
              </button>
            )}
          </div>
        </div>

        <div className="card-body" style={{ display: "flex", flexDirection: "column", gap: 12 }}>
          <p style={{ margin: 0, fontSize: "var(--text-sm)", color: "var(--text-secondary)" }}>
            Reconcile straight from your mailed or printed statement — no CSV or OFX download
            needed. Enter the Ending Date and Ending Balance from page 1 of your statement, then
            check off each cleared {isLiability ? "charge or payment" : "check or deposit"} until the difference reaches <strong>$0.00</strong>.
          </p>
          <div className="form-grid">
            <div className="field">
              <label htmlFor="paper-recon-date">Statement Ending Date</label>
              <input
                id="paper-recon-date"
                type="date"
                className="input mono"
                value={statementDate}
                onChange={(e) => setStatementDate(e.target.value)}
                data-testid="paper-recon-date-input"
              />
            </div>
            <div className="field">
              <label htmlFor="paper-recon-ending">Statement Ending Balance ($)</label>
              <input
                id="paper-recon-ending"
                className="input mono num"
                placeholder="0.00"
                value={endingBalance}
                onChange={(e) => setEndingBalance(e.target.value)}
                data-testid="paper-recon-ending-input"
              />
            </div>
            <div className="field">
              <label htmlFor="paper-recon-opening">Opening Balance Override (Optional)</label>
              <input
                id="paper-recon-opening"
                className="input mono num"
                placeholder={report?.opening_cleared_balance ?? "Auto from prior close"}
                value={openingBalance}
                onChange={(e) => setOpeningBalance(e.target.value)}
              />
            </div>
          </div>

          {liveAuthenticated && statusQuery.error && (
            <div className="banner banner-error" style={{ justifyContent: "space-between", alignItems: "center" }}>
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
        </div>
      </div>

      {/* Live Tie-Out KPI Strip */}
      {report && (
        <div className="kpi-grid">
          <div className="kpi-card">
            <span className="kpi-label">Statement Ending Balance</span>
            <span className="kpi-value money">{formatMoney(report.ending_balance)}</span>
            <span className="kpi-sub">Opening {formatMoney(report.opening_cleared_balance)}</span>
          </div>
          <div className="kpi-card">
            <span className="kpi-label">Cleared Balance</span>
            <span className="kpi-value money">{formatMoney(report.cleared_balance)}</span>
            <span className="kpi-sub">
              {clearedCount} of {entries.length} checked off
            </span>
          </div>
          <div className="kpi-card">
            <span className="kpi-label">Books Register Balance</span>
            <span className="kpi-value money">{formatMoney(report.books_balance)}</span>
            <span className="kpi-sub">
              {report.uncleared_entries.length} uncleared / outstanding
            </span>
          </div>
          <div className="kpi-card" data-testid="paper-recon-difference-card">
            <span className="kpi-label">Difference</span>
            <span
              className={`kpi-value money ${isBalanced ? "money-pos" : "money-neg"}`}
              data-testid="paper-recon-difference"
            >
              {formatMoney(report.difference)}
            </span>
            <span className="kpi-sub">
              {isBalanced ? (
                <span style={{ color: "var(--status-green)", fontWeight: 600 }}>
                  Balanced — ready to lock
                </span>
              ) : (
                "Check off cleared items to reach $0.00"
              )}
            </span>
          </div>
        </div>
      )}

      {/* Check-Off Register Table */}
      <div className="card">
        <div className="card-header">
          <h2 className="card-title">
            <CheckCircle2 size={14} />
            <span>Check Off Cleared Transactions Through {statementDate}</span>
          </h2>
          <span className={`badge ${isBalanced ? "badge-green" : "badge-amber"} mono`}>
            {clearedCount}/{entries.length} cleared · Diff {formatMoney(report?.difference ?? "0.00")}
          </span>
        </div>
        <div className="table-wrap">
          <table className="data-table" style={{ tableLayout: "fixed", width: "100%", fontSize: "12px" }}>
            <thead>
              <tr>
                <th style={{ width: 58, padding: "6px 6px" }}>Clr</th>
                <th style={{ width: 96, padding: "6px 6px" }}>Date</th>
                <th style={{ width: 108, padding: "6px 6px" }}>Ref / Check #</th>
                <th style={{ padding: "6px 6px" }}>Payee / Description</th>
                <th className="align-right" style={{ width: 98, padding: "6px 6px" }}>
                  {isLiability ? "Charge (+)" : "Payment (-)"}
                </th>
                <th className="align-right" style={{ width: 98, padding: "6px 6px" }}>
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
                  const refText = entry.reference || entry.journal_entry_id;
                  return (
                    <tr
                      key={entry.journal_entry_id}
                      style={{
                        cursor: report?.is_completed ? "default" : "pointer",
                        background: entry.cleared ? "var(--accent-subtle)" : undefined,
                      }}
                      onClick={() => {
                        if (canMutateRecon && !busy && !report?.is_completed) void handleToggle(entry);
                      }}
                    >
                      <td style={{ padding: "6px 6px" }} onClick={(e) => e.stopPropagation()}>
                        <input
                          type="checkbox"
                          checked={entry.cleared}
                          disabled={!canMutateRecon || busy || Boolean(report?.is_completed)}
                          aria-label={`Mark ${refText} cleared`}
                          data-testid={`paper-recon-toggle-${entry.journal_entry_id}`}
                          onChange={() => void handleToggle(entry)}
                        />
                      </td>
                      <td className="mono date-cell" style={{ padding: "6px 6px" }}>
                        {entry.date}
                      </td>
                      <td
                        className="mono"
                        style={{
                          padding: "6px 6px",
                          overflow: "hidden",
                          textOverflow: "ellipsis",
                          whiteSpace: "nowrap",
                        }}
                        title={refText}
                      >
                        {refText}
                      </td>
                      <td
                        style={{
                          padding: "6px 6px",
                          fontWeight: entry.cleared ? 600 : 450,
                          overflow: "hidden",
                          textOverflow: "ellipsis",
                          whiteSpace: "nowrap",
                        }}
                        title={humanDesc}
                      >
                        {humanDesc}
                      </td>
                      <td className="align-right money money-neg" style={{ padding: "6px 6px" }}>
                        {isLiability
                          ? amt > 0
                            ? formatMoney(amt)
                            : "—"
                          : amt < 0
                            ? formatMoney(Math.abs(amt))
                            : "—"}
                      </td>
                      <td className="align-right money money-pos" style={{ padding: "6px 6px" }}>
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
