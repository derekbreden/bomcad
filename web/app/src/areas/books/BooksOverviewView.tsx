import { useEffect, useRef, useState } from "react";
import { useQuery } from "@tanstack/react-query";
import { CheckCircle2, ChevronDown, FileUp, Landmark, LogIn, Printer } from "lucide-react";
import { bomcadApi } from "../../api/client";
import { useQueryErrorToast } from "../../api/useQueryErrorToast";
import { OpenEscalationsChip } from "../../components/OpenEscalationsChip";
import {
  DEMO_ACCOUNT_LINES,
  DEMO_BANK_LINES,
  DEMO_BILLS,
  DEMO_INVOICES,
} from "../../data/demoWorkspace";
import {
  countOf,
  formatMoney,
  formatShortDate,
  formatSignedMoney,
  normalizeZero,
  parseDecimal,
  todayIsoDate,
} from "../../lib/format";
import { consumeNavHint, emitNavHints, useNavHintListener } from "../../lib/navHints";
import { getProfileConfig } from "../../lib/profiles";
import { useAppState, useCapabilities } from "../../state/AppStateContext";
import type { DestinationId, JournalEntryView } from "../../types/domain";
import { PREVIEW_CHECKBOOK_ENTRIES } from "./components/CheckbookActionModals";
import { extractCheckRows, resolveRegisterPayeeAndMemo } from "./components/checkbookRecords";
import { CompanyTaxInfoModal, OpeningBalancesModal } from "./components/CompanyTaxInfoModal";
import { LoadErrorBanner } from "./components/LoadErrorBanner";
import { QuickBooksImportModal, importSourcesLabel } from "./components/QuickBooksImportModal";

const CHECKING = "1100";
const RECENT_LINES = 6;
const DUE_SOON_DAYS = 7;
/** Checking waits to be reconciled once its last reconciled statement is older than this. */
const RECONCILE_AFTER_DAYS = 45;

interface RecentLine {
  id: string;
  date: string;
  payee: string;
  memo?: string;
  amount: number;
}

interface OpenBill {
  vendor: string;
  due: string;
  open: number;
}

interface AttentionRow {
  id: string;
  tone: "err" | "warn" | "neutral";
  label: string;
  title: string;
  detail: string;
  action?: { label: string; open: () => void };
}

const TONE_ORDER: Record<AttentionRow["tone"], number> = { err: 0, warn: 1, neutral: 2 };

function asRecord(raw: unknown): Record<string, unknown> {
  return raw && typeof raw === "object" && !Array.isArray(raw) ? (raw as Record<string, unknown>) : {};
}

function asList(raw: unknown, key: string): Array<Record<string, unknown>> {
  if (Array.isArray(raw)) return raw as Array<Record<string, unknown>>;
  const inner = asRecord(raw)[key];
  return Array.isArray(inner) ? (inner as Array<Record<string, unknown>>) : [];
}

function daysFrom(fromIso: string, toIso: string): number {
  const from = Date.parse(`${fromIso.slice(0, 10)}T00:00:00Z`);
  const to = Date.parse(`${toIso.slice(0, 10)}T00:00:00Z`);
  return Number.isFinite(from) && Number.isFinite(to) ? Math.round((to - from) / 86_400_000) : 0;
}

function demoBalance(code: string): number {
  return parseDecimal(DEMO_ACCOUNT_LINES.find((a) => a.code === code)?.accrual ?? "0");
}

function toRecentLines(entries: JournalEntryView[], checkPayees: Map<string, string>): RecentLine[] {
  return entries.slice(0, RECENT_LINES).map((entry) => {
    const offsetLines = entry.lines.filter((l) => l.account !== CHECKING);
    const { payee, memo } = resolveRegisterPayeeAndMemo(entry, offsetLines, checkPayees.get(entry.id));
    return {
      id: entry.id,
      date: entry.date,
      payee,
      memo,
      amount: parseDecimal(entry.account_delta ?? "0"),
    };
  });
}

/** A balance as a person reads it: a true minus sign, no plus. */
function formatBalance(value: number): string {
  return normalizeZero(value) < 0 ? `−${formatMoney(Math.abs(value))}` : formatMoney(value);
}

export function BooksOverviewView({ offlineQueuedCount }: { offlineQueuedCount: number }) {
  const {
    navigate,
    activeTenant,
    activeTenantObj,
    activeTenantProfile,
    isLiveServerConnected,
    liveAuthenticated,
    authUser,
    setAuthModalOpen,
  } = useAppState();
  const caps = useCapabilities();
  const canEditBooks = caps.can_post_journal || caps.can_manage_finance_master;
  const booksDefaults = getProfileConfig(activeTenantProfile).books;
  const isFarm = booksDefaults.scheduleF;
  const importLabel = `Import ${importSourcesLabel(booksDefaults.importSources)}`;
  const today = todayIsoDate();
  const year = today.slice(0, 4);
  const company = activeTenantObj?.companies?.[0];

  const [importOpen, setImportOpen] = useState(false);
  const [taxInfoOpen, setTaxInfoOpen] = useState(false);
  const [openingBalancesOpen, setOpeningBalancesOpen] = useState(false);
  const [setupMenuOpen, setSetupMenuOpen] = useState(false);
  const setupMenuRef = useRef<HTMLDivElement | null>(null);

  useEffect(() => {
    if (!setupMenuOpen) return;
    const onPointerDown = (ev: MouseEvent) => {
      if (setupMenuRef.current && !setupMenuRef.current.contains(ev.target as Node)) {
        setSetupMenuOpen(false);
      }
    };
    const onKeyDown = (ev: KeyboardEvent) => {
      if (ev.key === "Escape") setSetupMenuOpen(false);
    };
    document.addEventListener("mousedown", onPointerDown);
    document.addEventListener("keydown", onKeyDown);
    return () => {
      document.removeEventListener("mousedown", onPointerDown);
      document.removeEventListener("keydown", onKeyDown);
    };
  }, [setupMenuOpen]);

  useNavHintListener(() => {
    if (consumeNavHint("bomcad.books.openQuickBooksImport") === "1") {
      setImportOpen(true);
    }
  });

  const overviewParams = { area: "books", as_of: today };
  const overviewQuery = useQuery({
    queryKey: ["overview", activeTenant, "books", today],
    queryFn: () => bomcadApi.getOverview(activeTenant, overviewParams),
    enabled: liveAuthenticated,
    retry: false,
  });
  const liveOverview = overviewQuery.data;
  const liveBooks = asRecord(liveOverview?.books);
  const basis: "cash" | "accrual" =
    liveBooks.accounting_basis === "accrual" || liveBooks.accounting_basis === "cash"
      ? liveBooks.accounting_basis
      : booksDefaults.basis;

  const statementsQuery = useQuery({
    queryKey: ["books-overview-statements", activeTenant, basis, today],
    queryFn: () => bomcadApi.getStatements(activeTenant, { basis, from: `${year}-01-01`, to: today }),
    enabled: liveAuthenticated,
    retry: false,
  });
  const recentQuery = useQuery({
    queryKey: ["finance-journal", activeTenant, CHECKING, "recent"],
    queryFn: () =>
      bomcadApi.getFinanceJournal(activeTenant, {
        account: CHECKING,
        include_reversed: false,
        order: "desc",
        limit: RECENT_LINES,
      }),
    enabled: liveAuthenticated,
    retry: false,
  });
  const checksQuery = useQuery({
    queryKey: ["books-checks", activeTenant],
    queryFn: () => bomcadApi.booksOp<unknown>(activeTenant, "books.checks.list", {}),
    enabled: liveAuthenticated,
    retry: false,
  });
  const billsQuery = useQuery({
    queryKey: ["books-bills", activeTenant],
    queryFn: () => bomcadApi.booksOp<unknown>(activeTenant, "books.bills.list", { as_of: today }),
    enabled: liveAuthenticated,
    retry: false,
  });
  const bankLinesQuery = useQuery({
    queryKey: ["books-statements", activeTenant, CHECKING],
    queryFn: () =>
      bomcadApi.booksOp<unknown>(activeTenant, "books.statements.list", { account_code: CHECKING }),
    enabled: liveAuthenticated,
    retry: false,
  });
  const receiptsQuery = useQuery({
    queryKey: ["books-receipts", activeTenant],
    queryFn: () => bomcadApi.booksOp<unknown>(activeTenant, "books.receipts.list", {}),
    enabled: liveAuthenticated,
    retry: false,
  });
  const reconHistoryQuery = useQuery({
    queryKey: ["paper-reconcile-history", activeTenant, CHECKING],
    queryFn: () => bomcadApi.getPaperReconcileHistory(activeTenant, CHECKING, company),
    enabled: liveAuthenticated,
    retry: false,
  });

  useQueryErrorToast("the books overview", overviewQuery.error, liveAuthenticated);
  useQueryErrorToast("the financial statements", statementsQuery.error, liveAuthenticated);
  useQueryErrorToast("recent checkbook activity", recentQuery.error, liveAuthenticated);

  const live = isLiveServerConnected;
  const liveIncome = asRecord(asRecord(statementsQuery.data).income_statement);
  const liveAssets = asRecord(asRecord(asRecord(statementsQuery.data).balance_sheet).assets);

  const checking = live
    ? parseDecimal((liveBooks.checking_balance ?? liveBooks.cash_balance ?? liveAssets[CHECKING] ?? "0") as string)
    : demoBalance(CHECKING);
  const undeposited = live ? parseDecimal((liveAssets["1120"] ?? "0") as string) : demoBalance("1120");
  const income = live
    ? parseDecimal((liveIncome.total_revenue ?? "0") as string)
    : DEMO_ACCOUNT_LINES.filter((a) => a.section === "revenue").reduce(
        (sum, a) => sum + parseDecimal(basis === "cash" ? a.cash : a.accrual),
        0,
      );
  const netIncome = live
    ? parseDecimal((liveIncome.net_income ?? liveBooks.ytd_net_income ?? "0") as string)
    : income -
      DEMO_ACCOUNT_LINES.filter((a) => a.section === "cogs" || a.section === "opex").reduce(
        (sum, a) => sum + parseDecimal(basis === "cash" ? a.cash : a.accrual),
        0,
      );
  const expenses = income - netIncome;

  const receivable = live
    ? parseDecimal((liveBooks.ar_open_total ?? liveBooks.ar_balance ?? "0") as string)
    : DEMO_INVOICES.filter((i) => i.status === "Open" || i.status === "Overdue").reduce(
        (sum, i) => sum + parseDecimal(i.balanceDue),
        0,
      );
  const receivableOverdue = live
    ? parseDecimal((liveBooks.ar_overdue_total ?? "0") as string)
    : DEMO_INVOICES.filter((i) => i.status === "Overdue").reduce((sum, i) => sum + parseDecimal(i.balanceDue), 0);
  const openInvoices = live
    ? Number(liveBooks.ar_open_invoice_count ?? liveBooks.open_invoices_count ?? 0)
    : DEMO_INVOICES.filter((i) => i.status === "Open" || i.status === "Overdue").length;

  const openBills: OpenBill[] = live
    ? asList(billsQuery.data, "bills")
        .filter((b) => parseDecimal((b.open_amount ?? "0") as string) > 0)
        .map((b) => ({
          vendor: String(b.vendor_name ?? b.vendor_id ?? ""),
          due: String(b.due_date ?? ""),
          open: parseDecimal((b.open_amount ?? "0") as string),
        }))
    : DEMO_BILLS.filter((b) => b.status !== "Paid").map((b) => ({
        vendor: b.vendor,
        due: b.dueDate,
        open: parseDecimal(b.amount),
      }));
  const payable = live
    ? parseDecimal((liveBooks.ap_open_total ?? liveBooks.ap_balance ?? "0") as string)
    : openBills.reduce((sum, b) => sum + b.open, 0);
  const pastDueBills = openBills.filter((b) => b.due && b.due < today);
  const nextBill = openBills
    .filter((b) => b.due && b.due >= today)
    .sort((a, b) => a.due.localeCompare(b.due))[0];

  const bankLinesToMatch = live
    ? asList(bankLinesQuery.data, "lines").filter(
        (l) => !l.removed && String(l.status ?? "unmatched").toLowerCase().includes("unmatch"),
      )
    : DEMO_BANK_LINES.filter((l) => l.account === CHECKING && l.status === "Unmatched");
  const receiptsToReview = live
    ? asList(receiptsQuery.data, "receipts").filter((r) => String(r.status ?? "") !== "approved")
    : [];

  const lastReconciled = (Array.isArray(reconHistoryQuery.data) ? reconHistoryQuery.data : [])
    .filter((r) => String(r.status ?? "").toLowerCase() === "completed")
    .map((r) => r.statement_date)
    .sort()
    .pop();

  const checkPayees = new Map<string, string>();
  for (const check of extractCheckRows(checksQuery.data)) {
    if (check.journal_entry_id && check.payee_name.trim()) {
      checkPayees.set(check.journal_entry_id, check.payee_name.trim());
    }
  }
  const liveEntries = recentQuery.data?.entries;
  const recentEntries = live
    ? Array.isArray(liveEntries)
      ? liveEntries
      : []
    : (PREVIEW_CHECKBOOK_ENTRIES[CHECKING] ?? []);
  const recent = toRecentLines(recentEntries, checkPayees);
  const checkingName =
    recentEntries.flatMap((e) => e.lines).find((l) => l.account === CHECKING)?.account_name?.trim() ||
    "Checking";

  const loadError = liveAuthenticated ? (overviewQuery.error ?? statementsQuery.error) : null;
  const loading =
    liveAuthenticated &&
    !loadError &&
    ((overviewQuery.isLoading && !liveOverview) || (statementsQuery.isLoading && !statementsQuery.data));
  const empty =
    liveAuthenticated &&
    !loadError &&
    !loading &&
    !recentQuery.isLoading &&
    recentEntries.length === 0 &&
    checking === 0 &&
    receivable === 0 &&
    payable === 0 &&
    income === 0 &&
    netIncome === 0;

  const open = (destination: DestinationId, hints?: Record<string, string>) => {
    if (hints) emitNavHints(hints);
    navigate(destination);
  };

  const attention: AttentionRow[] = [];
  if (openBills.length > 0) {
    const pastDue = pastDueBills.reduce((sum, b) => sum + b.open, 0);
    const dueSoon = nextBill !== undefined && daysFrom(today, nextBill.due) <= DUE_SOON_DAYS;
    attention.push({
      id: "bills",
      tone: pastDue > 0 ? "err" : dueSoon ? "warn" : "neutral",
      label: pastDue > 0 ? "Past due" : dueSoon ? "Due soon" : "To pay",
      title: `${countOf(openBills.length, "bill")} to pay`,
      detail:
        pastDue > 0
          ? `${formatMoney(payable)} · ${formatMoney(pastDue)} past due`
          : nextBill
            ? `${formatMoney(payable)} · next due ${formatShortDate(nextBill.due)}, ${nextBill.vendor}`
            : formatMoney(payable),
      action: { label: "Pay bills", open: () => open("books.money-out", { "bomcad.books.moneyOutTab": "bills" }) },
    });
  }
  if (bankLinesToMatch.length > 0) {
    attention.push({
      id: "bank-feed",
      tone: "neutral",
      label: "To match",
      title: `${countOf(bankLinesToMatch.length, "bank transaction")} to match`,
      detail: `From the ${checkingName} bank feed`,
      action: { label: "Match", open: () => open("books.banking", { "bomcad.books.bankingAction": "feed" }) },
    });
  }
  if (receiptsToReview.length > 0) {
    attention.push({
      id: "receipts",
      tone: "neutral",
      label: "To review",
      title: `${countOf(receiptsToReview.length, "receipt")} to review`,
      detail: "Uploaded and waiting for a category before they post",
      action: { label: "Review", open: () => open("books.money-out", { "bomcad.books.moneyOutTab": "bills" }) },
    });
  }
  if (openInvoices > 0) {
    attention.push({
      id: "invoices",
      tone: receivableOverdue > 0 ? "err" : "neutral",
      label: receivableOverdue > 0 ? "Past due" : "Unpaid",
      title: `${countOf(openInvoices, "invoice")} unpaid`,
      detail:
        receivableOverdue > 0
          ? `${formatMoney(receivable)} · ${formatMoney(receivableOverdue)} past due`
          : `${formatMoney(receivable)} from customers`,
      action: { label: "See invoices", open: () => open("books.money-in", { "bomcad.books.moneyInTab": "invoices" }) },
    });
  }
  if (normalizeZero(undeposited) > 0) {
    attention.push({
      id: "undeposited",
      tone: "neutral",
      label: "To deposit",
      title: `${formatMoney(undeposited)} not yet deposited`,
      detail: "Customer payments held in Undeposited Funds",
      action: { label: "Deposit", open: () => open("books.banking", { "bomcad.books.bankingAction": "deposit" }) },
    });
  }
  if (live && reconHistoryQuery.isSuccess && recentEntries.length > 0) {
    const stale = !lastReconciled || daysFrom(lastReconciled, today) > RECONCILE_AFTER_DAYS;
    if (stale) {
      attention.push({
        id: "reconcile",
        tone: "neutral",
        label: "To reconcile",
        title: `Reconcile ${checkingName}`,
        detail: lastReconciled
          ? `Last reconciled through ${formatShortDate(lastReconciled, true)}`
          : "Not reconciled to a bank statement yet",
        action: { label: "Reconcile", open: () => open("books.banking", { "bomcad.books.bankingAction": "reconcile" }) },
      });
    }
  }
  if (offlineQueuedCount > 0) {
    attention.push({
      id: "field-visits",
      tone: "warn",
      label: "Waiting",
      title: `${countOf(offlineQueuedCount, "field visit")} waiting to send`,
      detail: "Saved on this device; they send when it's back online",
    });
  }
  attention.sort((a, b) => TONE_ORDER[a.tone] - TONE_ORDER[b.tone]);

  return (
    <>
      <div className="page-header">
        <div className="page-header-left">
          <h1 className="page-title">Books overview</h1>
        </div>
        <div className="page-actions">
          <OpenEscalationsChip
            departments={["finance", "accounting", "billing", "books"]}
            defaultFilterDepartment="finance"
          />
          {canEditBooks && !empty && (
            <div className="topbar-menu-wrap" ref={setupMenuRef}>
              <button
                type="button"
                className="btn"
                aria-haspopup="menu"
                aria-expanded={setupMenuOpen}
                onClick={() => setSetupMenuOpen((v) => !v)}
                data-testid="books-overview-more-btn"
              >
                <span>Setup &amp; import</span>
                <ChevronDown size={13} aria-hidden="true" />
              </button>
              {setupMenuOpen && (
                <div className="topbar-menu-popover" role="menu" data-testid="books-overview-more-menu">
                  <button
                    type="button"
                    role="menuitem"
                    className="topbar-menu-item"
                    onClick={() => {
                      setSetupMenuOpen(false);
                      setTaxInfoOpen(true);
                    }}
                    data-testid="books-overview-tax-info-btn"
                  >
                    {isFarm ? "Farm tax info" : "Company tax info"}
                  </button>
                  <button
                    type="button"
                    role="menuitem"
                    className="topbar-menu-item"
                    onClick={() => {
                      setSetupMenuOpen(false);
                      setOpeningBalancesOpen(true);
                    }}
                    data-testid="books-overview-opening-bal-btn"
                  >
                    Opening balances
                  </button>
                  <button
                    type="button"
                    role="menuitem"
                    className="topbar-menu-item"
                    onClick={() => {
                      setSetupMenuOpen(false);
                      setImportOpen(true);
                    }}
                    data-testid="books-overview-qb-import-btn"
                  >
                    {importLabel}
                  </button>
                </div>
              )}
            </div>
          )}
        </div>
      </div>

      {isLiveServerConnected && !authUser && (
        <div className="banner banner-warn" data-testid="books-overview-auth-banner">
          <LogIn size={16} style={{ color: "var(--status-orange)", flexShrink: 0 }} />
          <div style={{ flex: 1 }}>Sign in to see your books.</div>
          <button type="button" className="btn btn-primary" onClick={() => setAuthModalOpen(true)}>
            Sign in
          </button>
        </div>
      )}

      {loadError && (
        <LoadErrorBanner
          what="the books overview"
          error={loadError}
          testId="books-overview-error"
          onRetry={() => {
            void overviewQuery.refetch();
            void statementsQuery.refetch();
          }}
        />
      )}

      {loading && <div className="cell-muted" data-testid="books-overview-loading">Loading your books…</div>}

      {empty ? (
        <section className="card" data-testid="books-overview-empty">
          <div className="card-header">
            <h2 className="card-title">Set up your books</h2>
          </div>
          <ol className="setup-steps">
            <li className="setup-step">
              <span className="setup-step-number num" aria-hidden="true">1</span>
              <div className="setup-step-text">
                <div className="setup-step-title">Enter opening balances or import prior books</div>
                <div className="setup-step-detail">
                  {isFarm
                    ? `Your farm chart of accounts is ready. Start with your bank, operating line and loan balances, or bring in prior books from ${importSourcesLabel(booksDefaults.importSources)}.`
                    : `Your chart of accounts is ready. Start with your bank, credit card and loan balances, or bring in prior books from ${importSourcesLabel(booksDefaults.importSources)}.`}
                </div>
              </div>
              {canEditBooks && (
                <div className="setup-step-actions">
                  <button
                    type="button"
                    className="btn btn-primary"
                    onClick={() => setOpeningBalancesOpen(true)}
                    data-testid="books-overview-opening-bal-btn"
                  >
                    Enter opening balances
                  </button>
                  <button
                    type="button"
                    className="btn"
                    onClick={() => setImportOpen(true)}
                    data-testid="books-overview-qb-import-btn"
                  >
                    {importLabel}
                  </button>
                </div>
              )}
            </li>
            <li className="setup-step">
              <span className="setup-step-number num" aria-hidden="true">2</span>
              <div className="setup-step-text">
                <div className="setup-step-title">{isFarm ? "Add farm tax details" : "Add company tax details"}</div>
                <div className="setup-step-detail">
                  {isFarm
                    ? "Your EIN, entity type, tax year and address, so Schedule F and 1099s are ready."
                    : "Your EIN, entity type, fiscal year and address, so tax reports and 1099s are ready."}
                </div>
              </div>
              {canEditBooks && (
                <div className="setup-step-actions">
                  <button
                    type="button"
                    className="btn"
                    onClick={() => setTaxInfoOpen(true)}
                    data-testid="books-overview-tax-info-btn"
                  >
                    Set up tax info
                  </button>
                </div>
              )}
            </li>
            <li className="setup-step">
              <span className="setup-step-number num" aria-hidden="true">3</span>
              <div className="setup-step-text">
                <div className="setup-step-title">Write your first check or deposit</div>
                <div className="setup-step-detail">
                  {isFarm
                    ? "Record farm checks, grain deposits and transfers in your checkbook register."
                    : "Record checks, deposits and transfers in your checkbook register."}
                </div>
              </div>
              <div className="setup-step-actions">
                <button
                  type="button"
                  className="btn"
                  onClick={() => navigate("books.banking")}
                  data-testid="books-empty-write-check-btn"
                >
                  Open checkbook
                </button>
              </div>
            </li>
          </ol>
        </section>
      ) : (
        !loading &&
        !loadError &&
        (!isLiveServerConnected || liveAuthenticated) && (
          <div className="books-home">
            <section className="card books-checking" data-testid="books-checking">
              <div className="books-balance">
                <div className="books-balance-account">{checkingName}</div>
                <div
                  className={`books-balance-amount${normalizeZero(checking) < 0 ? " money-neg" : ""}`}
                  data-testid="books-checking-balance"
                >
                  {formatBalance(checking)}
                </div>
                <div className="books-balance-when">
                  {(liveOverview?.as_of ?? today) === today
                    ? `Today, ${formatShortDate(today)}`
                    : formatShortDate(String(liveOverview?.as_of), true)}
                </div>
                {canEditBooks && (
                  <div className="books-balance-actions">
                    <button
                      type="button"
                      className="btn"
                      onClick={() => open("books.banking", { "bomcad.books.bankingAction": "write-check" })}
                      data-testid="books-overview-write-check-btn"
                    >
                      <Printer size={13} />
                      <span>Write check</span>
                    </button>
                    <button
                      type="button"
                      className="btn"
                      onClick={() => open("books.banking", { "bomcad.books.bankingAction": "deposit" })}
                      data-testid="books-overview-deposit-btn"
                    >
                      <Landmark size={13} />
                      <span>Deposit</span>
                    </button>
                    <button
                      type="button"
                      className="btn"
                      onClick={() => open("books.money-out", { "bomcad.books.moneyOutTab": "bills" })}
                      data-testid="books-overview-upload-receipt-btn"
                    >
                      <FileUp size={13} />
                      <span>Upload receipts</span>
                    </button>
                  </div>
                )}
              </div>
              <div className="books-recent-head">
                <h2 className="card-title">Recent activity</h2>
                <button type="button" className="btn-link" onClick={() => navigate("books.banking")}>
                  Open checkbook
                </button>
              </div>
              {recent.length === 0 ? (
                <div className="books-recent-empty cell-muted">
                  {recentQuery.isLoading ? "Loading…" : `No checks or deposits in ${checkingName} yet.`}
                </div>
              ) : (
                <ul className="books-recent" data-testid="books-recent-activity">
                  {recent.map((line) => (
                    <li key={line.id}>
                      <button type="button" className="books-recent-line" onClick={() => navigate("books.banking")}>
                        <span className="books-recent-date num">{formatShortDate(line.date)}</span>
                        <span className="books-recent-text">
                          <span className="books-recent-payee">{line.payee}</span>
                          {line.memo && <span className="books-recent-memo">{line.memo}</span>}
                        </span>
                        <span className={`books-recent-amount money${line.amount > 0 ? " money-pos" : ""}`}>
                          {formatSignedMoney(line.amount)}
                        </span>
                      </button>
                    </li>
                  ))}
                </ul>
              )}
            </section>

            <div className="books-home-side">
              <section className="card" data-testid="books-attention">
                <div className="card-header">
                  <h2 className="card-title">Needs attention</h2>
                </div>
                {attention.length === 0 ? (
                  <div className="card-body books-attention-clear">
                    <CheckCircle2 size={15} style={{ color: "var(--ok-dot)", flexShrink: 0 }} />
                    <span>Nothing needs attention.</span>
                  </div>
                ) : (
                  <ul className="attention-list">
                    {attention.map((row) => (
                      <li
                        key={row.id}
                        className="attention-item"
                        data-testid={`books-attention-${row.id}`}
                        onClick={row.action?.open}
                      >
                        <span className={`status-signal ${row.tone}`}>
                          <span className="dot" />
                          <span>{row.label}</span>
                        </span>
                        <div className="attention-text">
                          <div className="attention-title">{row.title}</div>
                          <div className="attention-detail">{row.detail}</div>
                        </div>
                        {row.action && (
                          <button
                            type="button"
                            className="btn"
                            onClick={(ev) => {
                              ev.stopPropagation();
                              row.action?.open();
                            }}
                          >
                            {row.action.label}
                          </button>
                        )}
                      </li>
                    ))}
                  </ul>
                )}
              </section>

              <section className="card" data-testid="books-year">
                <div className="card-header">
                  <h2 className="card-title">{year} so far</h2>
                  <span className="cell-muted">{basis === "cash" ? "Cash basis" : "Accrual basis"}</span>
                </div>
                <dl className="books-figures">
                  <div>
                    <dt>Income</dt>
                    <dd className="money">{formatMoney(income)}</dd>
                  </div>
                  <div>
                    <dt>Expenses</dt>
                    <dd className="money">{formatMoney(expenses)}</dd>
                  </div>
                  <div className="is-total">
                    <dt>Net income</dt>
                    <dd
                      className={`money${normalizeZero(netIncome) < 0 ? " money-neg" : ""}`}
                      data-testid="books-net-income"
                    >
                      {formatBalance(netIncome)}
                    </dd>
                  </div>
                </dl>
                <div className="books-year-link">
                  <button
                    type="button"
                    className="btn-link"
                    onClick={() =>
                      open("books.reports", { "bomcad.books.reportsTab": isFarm ? "schedule-f" : "pnl" })
                    }
                    data-testid="books-overview-reports-btn"
                  >
                    {isFarm ? "Schedule F" : "Profit and loss"}
                  </button>
                </div>
              </section>
            </div>
          </div>
        )
      )}

      <QuickBooksImportModal open={importOpen} onClose={() => setImportOpen(false)} />
      <CompanyTaxInfoModal open={taxInfoOpen} onClose={() => setTaxInfoOpen(false)} />
      <OpeningBalancesModal open={openingBalancesOpen} onClose={() => setOpeningBalancesOpen(false)} />
    </>
  );
}
