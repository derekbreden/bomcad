import { useState } from "react";
import { useQuery } from "@tanstack/react-query";
import { Lock, Unlock } from "lucide-react";
import { bomcadApi, formatApiError } from "../../../api/client";
import { DrawerModal } from "../../../components/DrawerModal";
import { countOf, formatMoney, formatShortDate, todayIsoDate } from "../../../lib/format";
import { useAppState, useCapabilities } from "../../../state/AppStateContext";
import { LoadErrorBanner } from "./LoadErrorBanner";
import { statementAmount } from "./statementAmount";

interface Reconciliation {
  statement_opening: string;
  statement_closing: string;
  books_balance: string;
  cleared_balance: string;
  reconciliation_difference: string;
  unmatched_statement_lines: unknown[];
  outstanding_book_items: unknown[];
  modified_cleared_warnings: string[];
  is_reconciled: boolean;
  status: string;
  closed_reconciliation_id?: string;
}

interface FeedReconciliationProps {
  accountCode: string;
  accountName: string;
  showSummary: boolean;
  open: boolean;
  setOpen: (open: boolean) => void;
  refresh: () => Promise<void>;
}

export function FeedReconciliation({
  accountCode, accountName, showSummary, open, setOpen, refresh,
}: FeedReconciliationProps) {
  const { activeTenant, pushToast } = useAppState();
  const { can_post_journal: canReconcile } = useCapabilities();
  const [date, setDate] = useState(todayIsoDate);
  const [draft, setDraft] = useState<{ opening: string; ending: string } | null>(null);
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState("");
  const opening = draft && statementAmount(draft.opening);
  const ending = draft && statementAmount(draft.ending);
  const balances = opening && ending ? { statement_opening: opening, statement_closing: ending } : null;
  const valid = !!date && (!draft || !!balances);
  const statement = { account_code: accountCode, cutoff_date: date, ...balances };
  const query = useQuery({
    queryKey: ["books-reconcile-status", activeTenant, accountCode, date, balances],
    queryFn: () => bomcadApi.booksOp<Reconciliation>(activeTenant, "books.reconcile.status", statement),
    enabled: (showSummary || open) && valid,
    retry: false,
  });

  const report = valid && !query.error && query.data?.status ? query.data : null;
  const recorded = report && report.status !== "missing_statement" ? report : null;
  const lockedId = report?.closed_reconciliation_id;
  const ready = recorded?.is_reconciled === true;
  const unmatched = report?.unmatched_statement_lines?.length ?? 0;
  const warnings = report?.modified_cleared_warnings ?? [];
  const values = draft ?? {
    opening: recorded?.statement_opening ?? "",
    ending: recorded?.statement_closing ?? "",
  };
  const label = !date ? "Choose a statement date"
    : draft && !balances ? "Check the statement balances"
    : query.isFetching ? "Checking statement…"
    : !recorded ? "Enter statement balances"
    : warnings.length ? "Review statement changes"
    : unmatched ? `${countOf(unmatched, "transaction")} to match`
    : !ready ? "Review the difference"
    : lockedId ? "Reconciled" : "Ready to finish";
  const dateLabel = formatShortDate(date, true);
  const loadError = valid && query.error && (
    <LoadErrorBanner what="the statement" error={query.error} onRetry={() => void query.refetch()} />
  );

  const save = async () => {
    if (!canReconcile || !recorded || (!lockedId && !ready) || saving || query.isFetching) return;
    setSaving(true);
    setError("");
    try {
      if (lockedId && recorded.status === "paper_reconciled_locked") {
        await bomcadApi.reopenPaperReconcile(activeTenant, lockedId, "Adjust cleared entries or balances");
      } else if (lockedId) {
        await bomcadApi.booksOp(activeTenant, "books.reconcile.reopen", {
          reconciliation_id: lockedId,
          reason: "Adjust statement matches or balances",
        });
      } else {
        await bomcadApi.booksOp(activeTenant, "books.reconcile.complete", {
          utc_offset_minutes: -new Date().getTimezoneOffset(),
          ...statement,
          reconciliation_id: `RECON-${accountCode}-${date.replaceAll("-", "")}`,
          statement_opening: recorded.statement_opening,
          statement_closing: recorded.statement_closing,
        });
      }
      setDraft(null);
      await refresh();
      pushToast({
        tone: lockedId ? "info" : "ok",
        title: `${lockedId ? "Reopened" : "Reconciled"} ${accountName} through ${dateLabel}`,
        detail: `Ending balance ${formatMoney(recorded.statement_closing)}`,
      });
      setOpen(false);
    } catch (err) {
      setError(formatApiError(err).message);
      void query.refetch();
    } finally {
      setSaving(false);
    }
  };

  function close() {
    if (saving) return;
    setOpen(false);
    setError("");
  }

  return (
    <>
      {showSummary && !open && (loadError || (
        <div className="banner" data-testid="banking-reconcile-summary-bar"
          style={{ alignItems: "center", flexWrap: "wrap", gap: 12 }}>
          <div style={{ flex: "1 1 160px" }}>
            <strong>{label}</strong>
            {date && <div className="cell-muted">Through {dateLabel}</div>}
          </div>
          {recorded && (
            <div>
              <div className="cell-muted">Difference</div>
              <strong className="money">{formatMoney(recorded.reconciliation_difference)}</strong>
            </div>
          )}
          <button type="button" className="btn" onClick={() => setOpen(true)}>
            {lockedId ? "View or reopen" : ready ? "Finish reconciling" : "Review statement"}
          </button>
        </div>
      ))}
      <DrawerModal open={open} onClose={close} title={`Reconcile ${accountName}`}
        testId="banking-reconcile-drawer" width="sm"
        footer={
          <>
            <button type="button" className="btn" onClick={close} disabled={saving}>Close</button>
            {canReconcile && (
              <button type="button" className={lockedId ? "btn" : "btn btn-primary"}
                disabled={saving || query.isFetching || !recorded || (!ready && !lockedId)}
                onClick={() => void save()}
                data-testid="confirm-lock-reconciliation-btn">
                {lockedId ? <Unlock size={13} /> : <Lock size={13} />}
                {lockedId ? saving ? "Reopening…" : "Reopen statement"
                  : saving ? "Finishing…" : "Finish reconciling"}
              </button>
            )}
          </>
        }
      >
        <div style={{ display: "grid", gap: 14 }}>
          <div className="field">
            <label htmlFor="recon-cutoff">Statement date</label>
            <input id="recon-cutoff" type="date" className="input" value={date} disabled={saving}
              onChange={(e) => { setDate(e.target.value); setDraft(null); setError(""); }} />
          </div>
          <div className="form-grid">
            {(["opening", "ending"] as const).map((key) => {
              const invalid = !!values[key].trim() && !statementAmount(values[key]);
              return (
                <div className="field" key={key}>
                  <label htmlFor={`recon-${key}`}>{key === "opening" ? "Starting" : "Ending"} balance</label>
                  <input id={`recon-${key}`} className="input num" inputMode="decimal"
                    value={values[key]} disabled={saving || !!lockedId || !date || query.isLoading && !draft}
                    aria-invalid={invalid}
                    onChange={(e) => { setDraft({ ...values, [key]: e.target.value }); setError(""); }} />
                  {invalid && <span role="alert">Enter an amount in dollars and cents.</span>}
                </div>
              );
            })}
          </div>
          {draft && !saving && (
            <button type="button" className="btn btn-ghost" style={{ justifySelf: "start" }}
              onClick={() => { setDraft(null); setError(""); }}>Discard balance edits</button>
          )}
          {loadError || (
            <div aria-live="polite">
              <strong>{label}</strong>
              {recorded && (
                <dl style={{ display: "grid", gridTemplateColumns: "1fr auto", gap: 10, alignItems: "baseline" }}>
                  <dt className="cell-muted">Cleared balance</dt>
                  <dd className="money" style={{ margin: 0, textAlign: "right" }}>{formatMoney(recorded.cleared_balance)}</dd>
                  <dt className="cell-muted">Difference</dt>
                  <dd className="money" style={{ margin: 0, textAlign: "right" }}>{formatMoney(recorded.reconciliation_difference)}</dd>
                  <dt className="cell-muted">In the books</dt>
                  <dd className="money" style={{ margin: 0, textAlign: "right" }}>{formatMoney(recorded.books_balance)}</dd>
                  <dt className="cell-muted">Outstanding items</dt>
                  <dd className="num" style={{ margin: 0, textAlign: "right" }}>{recorded.outstanding_book_items?.length}</dd>
                </dl>
              )}
              {warnings.map((warning, i) => <p key={i}>{warning}</p>)}
              {recorded && !ready && !unmatched && !warnings.length && (
                <p>Check the statement balances and outstanding entries in the register.</p>
              )}
            </div>
          )}
          {error && <div role="alert" className="banner banner-error">{error}</div>}
        </div>
      </DrawerModal>
    </>
  );
}
