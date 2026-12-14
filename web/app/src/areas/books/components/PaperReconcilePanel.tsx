import { useMemo, useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { AlertTriangle, CheckCircle2, ClipboardCheck, Lock, RefreshCw } from "lucide-react";
import { bomcadApi, formatApiError } from "../../../api/client";
import { formatMoney, parseDecimal, todayIsoDate } from "../../../lib/format";
import { useAppState } from "../../../state/AppStateContext";
import type { PaperReconcileEntryDto, PaperReconcileStatusReport } from "../../../types/domain";
import { PREVIEW_CHECKBOOK_ENTRIES } from "./CheckbookActionModals";

export interface PaperReconcilePanelProps {
  accountCode: string;
  accountName: string;
}

export function PaperReconcilePanel({ accountCode, accountName }: PaperReconcilePanelProps) {
  const { activeTenant, activeTenantObj, isLiveServerConnected, liveAuthenticated, pushToast, reportApiError } =
    useAppState();
  const queryClient = useQueryClient();
  const companyCode = activeTenantObj?.companies?.[0];

  const [statementDate, setStatementDate] = useState(todayIsoDate);
  const [endingBalance, setEndingBalance] = useState(() =>
    isLiveServerConnected ? "0.00" : "148250.00",
  );
  const [openingBalance, setOpeningBalance] = useState("");
  const [togglingId, setTogglingId] = useState<string | null>(null);
  const [completing, setCompleting] = useState(false);

  // Offline preview state
  const [previewClearedIds, setPreviewClearedIds] = useState<string[]>(() =>
    (PREVIEW_CHECKBOOK_ENTRIES["1100"] ?? []).map((e) => e.id),
  );
  const [previewCompleted, setPreviewCompleted] = useState(false);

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
      setPreviewCompleted(true);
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
            {report?.is_completed ? (
              <span className="badge badge-green">
                <Lock size={11} style={{ marginRight: 4 }} />
                Locked ({report.reconciliation_id || statementDate})
              </span>
            ) : (
              <button
                type="button"
                className="btn btn-primary"
                disabled={!report || !isBalanced || completing}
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
            Reconcile straight from your mailed or printed bank statement — no CSV or OFX download
            needed. Enter the Ending Date and Ending Balance from page 1 of your statement, then
            check off each cleared check or deposit until the difference reaches <strong>$0.00</strong>.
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
          <table className="data-table">
            <thead>
              <tr>
                <th style={{ width: 64 }}>Cleared</th>
                <th style={{ width: 108, whiteSpace: "nowrap" }}>Date</th>
                <th style={{ width: 130 }}>Ref / Check #</th>
                <th>Payee / Description</th>
                <th className="align-right" style={{ width: 120 }}>Payment (-)</th>
                <th className="align-right" style={{ width: 120 }}>Deposit (+)</th>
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
                entries.map((entry) => {
                  const amt = parseDecimal(entry.amount);
                  const busy = togglingId === entry.journal_entry_id;
                  return (
                    <tr
                      key={entry.journal_entry_id}
                      style={{
                        cursor: report?.is_completed ? "default" : "pointer",
                        background: entry.cleared ? "var(--accent-subtle)" : undefined,
                      }}
                      onClick={() => {
                        if (!busy && !report?.is_completed) void handleToggle(entry);
                      }}
                    >
                      <td onClick={(e) => e.stopPropagation()}>
                        <input
                          type="checkbox"
                          checked={entry.cleared}
                          disabled={busy || Boolean(report?.is_completed)}
                          aria-label={`Mark ${entry.reference || entry.journal_entry_id} cleared`}
                          data-testid={`paper-recon-toggle-${entry.journal_entry_id}`}
                          onChange={() => void handleToggle(entry)}
                        />
                      </td>
                      <td className="mono" style={{ whiteSpace: "nowrap" }}>
                        {entry.date}
                      </td>
                      <td className="mono">{entry.reference || entry.journal_entry_id}</td>
                      <td style={{ fontWeight: entry.cleared ? 600 : 450 }}>
                        {entry.description || "Register Entry"}
                      </td>
                      <td className="align-right money money-neg">
                        {amt < 0 ? formatMoney(Math.abs(amt)) : "—"}
                      </td>
                      <td className="align-right money money-pos">
                        {amt > 0 ? formatMoney(amt) : "—"}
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
