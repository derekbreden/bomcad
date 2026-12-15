import { useEffect, useRef, useState } from "react";
import { useQuery } from "@tanstack/react-query";
import {
  AlertTriangle,
  ArrowDownLeft,
  ArrowUpRight,
  BookOpen,
  FileUp,
  ListTree,
  LogIn,
  Printer,
  Receipt,
  RefreshCw,
  WifiOff,
} from "lucide-react";
import { bomcadApi, formatApiError } from "../../api/client";
import { useQueryErrorToast } from "../../api/useQueryErrorToast";
import { OpenEscalationsChip } from "../../components/OpenEscalationsChip";
import { DEMO_ACCOUNT_LINES, DEMO_BILLS, DEMO_INVOICES } from "../../data/demoWorkspace";
import {
  formatMoney,
  normalizeZero,
  parseDecimal,
  todayIsoDate,
  triggerBlobDownload,
} from "../../lib/format";
import { consumeNavHint, emitNavHints, useNavHintListener } from "../../lib/navHints";
import { getProfileConfig } from "../../lib/profiles";
import { useAppState, useCapabilities } from "../../state/AppStateContext";
import { CompanyTaxInfoModal, OpeningBalancesModal } from "./components/CompanyTaxInfoModal";
import { QuickBooksImportModal } from "./components/QuickBooksImportModal";

interface BooksOverviewViewProps {
  offlineQueuedCount: number;
}

export function BooksOverviewView({ offlineQueuedCount }: BooksOverviewViewProps) {
  const {
    navigate,
    inspect,
    activeTenant,
    tenants,
    isLiveServerConnected,
    liveAuthenticated,
    authUser,
    setAuthModalOpen,
    pushToast,
    reportApiError,
  } = useAppState();
  const caps = useCapabilities();
  const canEditBooks = caps.can_post_journal || caps.can_manage_finance_master;

  const [downloadingBackup, setDownloadingBackup] = useState(false);
  const [qbImportOpen, setQbImportOpen] = useState(false);
  const [taxInfoOpen, setTaxInfoOpen] = useState(false);
  const [openingBalOpen, setOpeningBalOpen] = useState(false);
  const [moreMenuOpen, setMoreMenuOpen] = useState(false);
  const moreMenuRef = useRef<HTMLDivElement | null>(null);

  useEffect(() => {
    if (!moreMenuOpen) return;
    const onPointerDown = (ev: MouseEvent) => {
      if (moreMenuRef.current && !moreMenuRef.current.contains(ev.target as Node)) {
        setMoreMenuOpen(false);
      }
    };
    const onKeyDown = (ev: KeyboardEvent) => {
      if (ev.key === "Escape") setMoreMenuOpen(false);
    };
    document.addEventListener("mousedown", onPointerDown);
    document.addEventListener("keydown", onKeyDown);
    return () => {
      document.removeEventListener("mousedown", onPointerDown);
      document.removeEventListener("keydown", onKeyDown);
    };
  }, [moreMenuOpen]);

  const activeTenantObj = tenants.find((t) => t.slug === activeTenant);
  const profileConfig = getProfileConfig(activeTenantObj?.business_profile, {
    isLive: isLiveServerConnected,
    hasHanaSandbox: Boolean(activeTenantObj?.has_hana_sandbox),
  });
  const isAgFarm = profileConfig.profile === "ag_farm";

  const [basis, setBasis] = useState<"cash" | "accrual">(() => (isAgFarm ? "cash" : "accrual"));

  useEffect(() => {
    setBasis(isAgFarm ? "cash" : "accrual");
  }, [activeTenant, isAgFarm]);

  useNavHintListener(() => {
    if (consumeNavHint("bomcad.books.openQuickBooksImport") === "1") {
      setQbImportOpen(true);
    }
  });

  const localToday = todayIsoDate();
  const overviewParams: { area: string; as_of: string } = {
    area: "books",
    as_of: localToday,
  };

  const overviewQuery = useQuery({
    queryKey: ["overview", activeTenant, "books", localToday],
    queryFn: () => bomcadApi.getOverview(activeTenant, overviewParams),
    enabled: liveAuthenticated,
    retry: false,
  });

  const statementsQuery = useQuery({
    queryKey: ["books-overview-statements", activeTenant, basis, localToday],
    queryFn: () =>
      bomcadApi.getStatements(activeTenant, {
        basis,
        from: `${localToday.slice(0, 4)}-01-01`,
        to: localToday,
      }),
    enabled: liveAuthenticated,
    retry: false,
  });

  const reconHistoryQuery = useQuery({
    queryKey: ["paper-reconcile-history", activeTenant, "1100"],
    queryFn: () =>
      bomcadApi.getPaperReconcileHistory(activeTenant, "1100", activeTenantObj?.companies?.[0]),
    enabled: liveAuthenticated,
    retry: false,
  });

  const latestCompletedRecon = (Array.isArray(reconHistoryQuery.data)
    ? reconHistoryQuery.data
    : []
  ).find((r) => String(r.status ?? "").toLowerCase() === "completed");

  useQueryErrorToast("Books overview query", overviewQuery.error, liveAuthenticated);
  useQueryErrorToast("Books statements query", statementsQuery.error, liveAuthenticated);

  const liveStatements = statementsQuery.data;
  const liveOverview = overviewQuery.data;
  const liveBooks = (liveOverview?.books ?? {}) as Record<string, unknown>;
  const liveProposals = (liveOverview?.proposals ?? {}) as Record<string, unknown>;
  const balanceAsOfDate =
    (typeof liveOverview?.as_of === "string" && liveOverview.as_of.trim()) || localToday;
  const statementYear = localToday.slice(0, 4);

  const liveBs = (liveStatements?.balance_sheet ?? {}) as Record<string, unknown>;
  const liveIs = (liveStatements?.income_statement ?? {}) as Record<string, unknown>;
  const liveAssets = (liveBs.assets ?? {}) as Record<string, string>;
  const liveLiab = (liveBs.liabilities ?? {}) as Record<string, string>;

  const demoChecking = parseDecimal(DEMO_ACCOUNT_LINES.find((a) => a.code === "1100")?.accrual ?? "0");
  const demoReserve = parseDecimal(DEMO_ACCOUNT_LINES.find((a) => a.code === "1110")?.accrual ?? "0");
  const demoUndeposited = parseDecimal(DEMO_ACCOUNT_LINES.find((a) => a.code === "1120")?.accrual ?? "0");
  const demoAr = parseDecimal(DEMO_ACCOUNT_LINES.find((a) => a.code === "1200")?.accrual ?? "0");
  const demoAp = parseDecimal(
    DEMO_ACCOUNT_LINES.find((a) => a.code === "2100")?.accrual ??
      DEMO_ACCOUNT_LINES.find((a) => a.code === "2000")?.accrual ??
      "0",
  );
  const demoCc = parseDecimal(DEMO_ACCOUNT_LINES.find((a) => a.code === "2050")?.accrual ?? "0");
  const demoRev = DEMO_ACCOUNT_LINES.filter((a) => a.section === "revenue").reduce(
    (s, a) => s + parseDecimal(basis === "cash" ? a.cash : a.accrual),
    0,
  );
  const demoCogs = DEMO_ACCOUNT_LINES.filter((a) => a.section === "cogs").reduce(
    (s, a) => s + parseDecimal(basis === "cash" ? a.cash : a.accrual),
    0,
  );
  const demoOpex = DEMO_ACCOUNT_LINES.filter((a) => a.section === "opex").reduce(
    (s, a) => s + parseDecimal(basis === "cash" ? a.cash : a.accrual),
    0,
  );

  // Read nested overview.books and overview.proposals fields first,
  // falling back to flat compatibility keys and live GL statements.
  const checking = isLiveServerConnected
    ? parseDecimal(
        (liveBooks.checking_balance ??
          liveBooks.cash_balance ??
          liveOverview?.checking_cash ??
          liveStatements?.checking_balance ??
          liveAssets["1100"] ??
          "0") as string | number,
      )
    : demoChecking;
  const reserve = isLiveServerConnected ? parseDecimal(liveAssets["1110"] ?? "0") : demoReserve;
  const undeposited = isLiveServerConnected ? parseDecimal(liveAssets["1120"] ?? "0") : demoUndeposited;
  const ar = isLiveServerConnected
    ? parseDecimal(
        (liveBooks.ar_open_total ??
          liveBooks.ar_balance ??
          liveOverview?.accounts_receivable ??
          liveAssets["1200"] ??
          "0") as string | number,
      )
    : demoAr;
  const ap = isLiveServerConnected
    ? parseDecimal(
        (liveBooks.ap_open_total ??
          liveBooks.ap_balance ??
          liveOverview?.accounts_payable ??
          liveLiab["2100"] ??
          liveLiab["2000"] ??
          "0") as string | number,
      )
    : demoAp;
  const cc = isLiveServerConnected
    ? parseDecimal(
        (liveBooks.credit_card_balance ??
          liveOverview?.credit_card_balance ??
          liveStatements?.card_balance ??
          liveLiab["2050"] ??
          "0") as string | number,
      )
    : demoCc;
  const rev = isLiveServerConnected
    ? parseDecimal((liveIs.total_revenue ?? "0") as string | number)
    : demoRev;
  const opex = isLiveServerConnected
    ? parseDecimal((liveIs.total_opex ?? "0") as string | number)
    : demoOpex;
  const netIncome = isLiveServerConnected
    ? parseDecimal(
        (liveIs.net_income ??
          liveBooks.ytd_net_income ??
          liveOverview?.net_income ??
          "0") as string | number,
      )
    : demoRev - demoCogs - demoOpex;
  const openInvoices = isLiveServerConnected
    ? Number(
        liveBooks.open_invoices_count ??
          liveBooks.ar_open_invoice_count ??
          (liveOverview as Record<string, unknown> | undefined)?.open_invoices_count ??
          liveOverview?.open_invoices ??
          0,
      )
    : DEMO_INVOICES.filter((i) => i.status !== "Paid").length;
  const openBills = isLiveServerConnected
    ? Number(
        liveBooks.open_bills_count ??
          liveBooks.ap_open_bill_count ??
          (liveOverview as Record<string, unknown> | undefined)?.open_bills_count ??
          liveOverview?.open_bills ??
          0,
      )
    : DEMO_BILLS.filter((b) => b.status === "Open").length;
  const pendingProposals = isLiveServerConnected
    ? Number(
        liveProposals.pending_count ??
          liveOverview?.pending_proposals ??
          liveOverview?.verified_proposals ??
          0,
      )
    : 0;

  const liveError = liveAuthenticated ? (overviewQuery.error ?? statementsQuery.error) : null;
  const liveLoading =
    liveAuthenticated &&
    !liveError &&
    ((overviewQuery.isLoading && !liveOverview) || (statementsQuery.isLoading && !liveStatements));
  const liveEmpty =
    liveAuthenticated &&
    !liveError &&
    !liveLoading &&
    checking === 0 &&
    reserve === 0 &&
    ar === 0 &&
    ap === 0 &&
    cc === 0 &&
    rev === 0 &&
    opex === 0 &&
    netIncome === 0 &&
    openInvoices === 0 &&
    openBills === 0;

  const secondaryActionLabel = isLiveServerConnected
    ? profileConfig.copy.booksOverviewActionLabel
    : "Friday batch billing";
  const secondaryActionRoute = isLiveServerConnected
    ? profileConfig.copy.booksOverviewActionRoute
    : "books.money-in";

  const handleDownloadBackup = async () => {
    if (!isLiveServerConnected) {
      pushToast({
        tone: "info",
        title: "Connect to your workspace to download a backup",
        detail: "Sign in to export a complete backup archive of your books.",
      });
      return;
    }
    setDownloadingBackup(true);
    try {
      const res = await bomcadApi.downloadTenantBackup(activeTenant);
      triggerBlobDownload(res.blob, res.filename);
      pushToast({
        tone: "ok",
        title: `Downloaded Backup (${res.filename})`,
        detail: "Complete workspace backup saved locally.",
      });
    } catch (err) {
      reportApiError("Download local backup", err);
    } finally {
      setDownloadingBackup(false);
    }
  };

  const openChartOfAccounts = () => {
    emitNavHints({ "bomcad.books.reportsTab": "chart-of-accounts" });
    navigate("books.reports");
  };

  const openReportsDefault = () => {
    if (isAgFarm) {
      emitNavHints({ "bomcad.books.reportsTab": "schedule-f" });
    }
    navigate("books.reports");
  };

  const openWriteCheck = () => {
    emitNavHints({ "bomcad.books.bankingAction": "write-check" });
    navigate("books.banking");
  };

  const openUploadReceipt = () => {
    emitNavHints({ "bomcad.books.moneyOutTab": "bills" });
    navigate("books.money-out");
  };

  const hasOverflowActions = canEditBooks || caps.can_download_backup;

  return (
    <>
      <div className="page-header">
        <div className="page-header-left">
          <h1 className="page-title">Books overview</h1>
        </div>
        <div className="page-actions" style={{ flexWrap: "wrap" }}>
          <OpenEscalationsChip
            departments={["finance", "accounting", "billing", "books"]}
            defaultFilterDepartment="finance"
          />
          <div className="segmented" role="group" aria-label="Accounting basis">
            <button
              type="button"
              className={basis === "cash" ? "active" : ""}
              onClick={() => setBasis("cash")}
              data-testid="books-overview-basis-cash"
            >
              Cash
            </button>
            <button
              type="button"
              className={basis === "accrual" ? "active" : ""}
              onClick={() => setBasis("accrual")}
              data-testid="books-overview-basis-accrual"
            >
              Accrual
            </button>
          </div>
          {!liveEmpty && (
            <>
              {canEditBooks && (
                <>
                  <button
                    type="button"
                    className="btn"
                    onClick={openWriteCheck}
                    data-testid="books-overview-write-check-btn"
                  >
                    <Printer size={13} />
                    <span>Write check</span>
                  </button>
                  <button
                    type="button"
                    className="btn"
                    onClick={openUploadReceipt}
                    data-testid="books-overview-upload-receipt-btn"
                  >
                    <FileUp size={13} />
                    <span>Upload shoebox receipt</span>
                  </button>
                </>
              )}
              <button
                type="button"
                className="btn btn-primary"
                onClick={openReportsDefault}
                data-testid="books-overview-reports-btn"
              >
                {isAgFarm ? "Schedule F & reports" : "Reports & P&L"}
              </button>
              {hasOverflowActions && (
                <div className="topbar-menu-wrap" ref={moreMenuRef}>
                  <button
                    type="button"
                    className="btn"
                    aria-haspopup="menu"
                    aria-expanded={moreMenuOpen}
                    title="Setup, import & backup"
                    onClick={() => setMoreMenuOpen((v) => !v)}
                    data-testid="books-overview-more-btn"
                  >
                    <span>{canEditBooks ? "Setup & import" : "Backup"}</span>
                    <span aria-hidden="true" style={{ fontSize: 10, lineHeight: 1 }}>
                      ▾
                    </span>
                  </button>
                  {moreMenuOpen && (
                    <div
                      className="topbar-menu-popover"
                      role="menu"
                      data-testid="books-overview-more-menu"
                    >
                      {canEditBooks && (
                        <>
                          <button
                            type="button"
                            role="menuitem"
                            className="topbar-menu-item"
                            onClick={() => {
                              setMoreMenuOpen(false);
                              setTaxInfoOpen(true);
                            }}
                            data-testid="books-overview-tax-info-btn"
                          >
                            <span>{isAgFarm ? "Farm tax info" : "Company tax info"}</span>
                          </button>
                          <button
                            type="button"
                            role="menuitem"
                            className="topbar-menu-item"
                            onClick={() => {
                              setMoreMenuOpen(false);
                              setOpeningBalOpen(true);
                            }}
                            data-testid="books-overview-opening-bal-btn"
                          >
                            <span>Opening balances</span>
                          </button>
                          <button
                            type="button"
                            role="menuitem"
                            className="topbar-menu-item"
                            onClick={() => {
                              setMoreMenuOpen(false);
                              setQbImportOpen(true);
                            }}
                            data-testid="books-overview-qb-import-btn"
                          >
                            <span>{isAgFarm ? "Import PcMars or QuickBooks" : "Import QuickBooks"}</span>
                          </button>
                        </>
                      )}
                      {canEditBooks && caps.can_download_backup && (
                        <div className="topbar-menu-divider" />
                      )}
                      {caps.can_download_backup && (
                        <button
                          type="button"
                          role="menuitem"
                          className="topbar-menu-item"
                          disabled={downloadingBackup}
                          onClick={() => {
                            setMoreMenuOpen(false);
                            void handleDownloadBackup();
                          }}
                          data-testid="books-overview-backup-btn"
                        >
                          <span>{downloadingBackup ? "Saving backup…" : "Back up"}</span>
                        </button>
                      )}
                    </div>
                  )}
                </div>
              )}
            </>
          )}
        </div>
      </div>

      {isLiveServerConnected && !authUser && (
        <div
          className="banner banner-warn"
          data-testid="books-overview-auth-banner"
          style={{ justifyContent: "space-between", alignItems: "center" }}
        >
          <div style={{ display: "flex", alignItems: "center", gap: 10 }}>
            <LogIn size={16} style={{ color: "var(--status-orange)", flexShrink: 0 }} />
            <div>
              <strong>Sign in to view your books</strong> — connect your session to load balances for{" "}
              <span className="mono">{activeTenant}</span>.
            </div>
          </div>
          <button type="button" className="btn btn-primary" onClick={() => setAuthModalOpen(true)}>
            Sign In
          </button>
        </div>
      )}

      {liveError && (
        <div
          className="banner banner-error"
          data-testid="books-overview-error"
          style={{ justifyContent: "space-between", alignItems: "center" }}
        >
          <div style={{ display: "flex", alignItems: "center", gap: 10 }}>
            <AlertTriangle size={16} style={{ color: "var(--status-red)", flexShrink: 0 }} />
            <div>
              <strong>Unable to load financial overview</strong> — {formatApiError(liveError).message}
            </div>
          </div>
          <button
            type="button"
            className="btn"
            onClick={() => {
              void overviewQuery.refetch();
              void statementsQuery.refetch();
            }}
          >
            <RefreshCw size={13} />
            <span>Retry</span>
          </button>
        </div>
      )}

      {liveLoading && (
        <div className="banner banner-info" data-testid="books-overview-loading">
          Loading financial overview…
        </div>
      )}

      {liveEmpty ? (
        <>
          <div className="card" data-testid="books-overview-empty">
            <div className="card-header">
              <div style={{ display: "flex", alignItems: "center", gap: 10 }}>
                <svg
                  width="18"
                  height="18"
                  viewBox="0 0 20 20"
                  aria-hidden="true"
                  style={{ flexShrink: 0 }}
                >
                  <circle
                    cx="10"
                    cy="10"
                    r="8"
                    fill="none"
                    stroke="var(--line-control)"
                    strokeWidth="2"
                    strokeDasharray="3 3"
                  />
                </svg>
                <h2 className="card-title">Setup guide</h2>
              </div>
              <span style={{ fontSize: 12, color: "var(--ink-muted)" }}>
                {isAgFarm
                  ? "Your farm accounts are ready · 3 steps to get started"
                  : "Your chart of accounts is ready · 3 steps to get started"}
              </span>
            </div>

            <div style={{ display: "flex", flexDirection: "column" }}>
              {/* Step 1: Opening balances or import (single primary CTA on Step 1) */}
              <div
                style={{
                  display: "flex",
                  alignItems: "center",
                  justifyContent: "space-between",
                  gap: 16,
                  padding: "14px var(--card-pad)",
                  borderBottom: "1px solid var(--line-subtle)",
                  flexWrap: "wrap",
                }}
              >
                <div style={{ display: "flex", alignItems: "flex-start", gap: 12, minWidth: 0, flex: 1 }}>
                  <span
                    className="num"
                    style={{
                      width: 22,
                      height: 22,
                      borderRadius: "50%",
                      background: "var(--accent-tint)",
                      border: "1px solid var(--accent-border)",
                      color: "var(--accent-ink)",
                      fontSize: 11.5,
                      fontWeight: 600,
                      display: "grid",
                      placeItems: "center",
                      flexShrink: 0,
                      marginTop: 1,
                    }}
                  >
                    1
                  </span>
                  <div style={{ minWidth: 0 }}>
                    <div style={{ fontWeight: 560, color: "var(--ink-primary)" }}>
                      Enter opening balances or import prior books
                    </div>
                    <div style={{ fontSize: 12.5, color: "var(--ink-muted)", marginTop: 2 }}>
                      {isAgFarm
                        ? "Start with your bank, operating line, and loan balances, or bring in prior books from PcMars or QuickBooks."
                        : "Start with your bank, credit card, and loan balances, or bring in prior books from QuickBooks."}
                    </div>
                  </div>
                </div>
                {canEditBooks && (
                  <div style={{ display: "flex", alignItems: "center", gap: 8, flexWrap: "wrap" }}>
                    <button
                      type="button"
                      className="btn btn-primary"
                      onClick={() => setOpeningBalOpen(true)}
                      data-testid="books-overview-opening-bal-btn"
                    >
                      Enter opening balances
                    </button>
                    <button
                      type="button"
                      className="btn"
                      onClick={() => setQbImportOpen(true)}
                      data-testid="books-overview-qb-import-btn"
                    >
                      {isAgFarm ? "Import PcMars or QuickBooks" : "Import from QuickBooks"}
                    </button>
                  </div>
                )}
              </div>

              {/* Step 2: Tax details */}
              <div
                style={{
                  display: "flex",
                  alignItems: "center",
                  justifyContent: "space-between",
                  gap: 16,
                  padding: "14px var(--card-pad)",
                  borderBottom: "1px solid var(--line-subtle)",
                  flexWrap: "wrap",
                }}
              >
                <div style={{ display: "flex", alignItems: "flex-start", gap: 12, minWidth: 0, flex: 1 }}>
                  <span
                    className="num"
                    style={{
                      width: 22,
                      height: 22,
                      borderRadius: "50%",
                      border: "1px solid var(--line-control)",
                      color: "var(--ink-secondary)",
                      fontSize: 11.5,
                      fontWeight: 600,
                      display: "grid",
                      placeItems: "center",
                      flexShrink: 0,
                      marginTop: 1,
                    }}
                  >
                    2
                  </span>
                  <div style={{ minWidth: 0 }}>
                    <div style={{ fontWeight: 560, color: "var(--ink-primary)" }}>
                      {isAgFarm ? "Add farm tax details" : "Add company tax details"}
                    </div>
                    <div style={{ fontSize: 12.5, color: "var(--ink-muted)", marginTop: 2 }}>
                      {isAgFarm
                        ? "Add your EIN, entity type, tax year, and address so Schedule F and 1099s are ready."
                        : "Add your EIN, entity type, fiscal year, and address so tax reports and 1099s are ready."}
                    </div>
                  </div>
                </div>
                {canEditBooks && (
                  <button
                    type="button"
                    className="btn"
                    onClick={() => setTaxInfoOpen(true)}
                    data-testid="books-overview-tax-info-btn"
                  >
                    Set up tax info
                  </button>
                )}
              </div>

              {/* Step 3: First check or deposit */}
              <div
                style={{
                  display: "flex",
                  alignItems: "center",
                  justifyContent: "space-between",
                  gap: 16,
                  padding: "14px var(--card-pad)",
                  flexWrap: "wrap",
                }}
              >
                <div style={{ display: "flex", alignItems: "flex-start", gap: 12, minWidth: 0, flex: 1 }}>
                  <span
                    className="num"
                    style={{
                      width: 22,
                      height: 22,
                      borderRadius: "50%",
                      border: "1px solid var(--line-control)",
                      color: "var(--ink-secondary)",
                      fontSize: 11.5,
                      fontWeight: 600,
                      display: "grid",
                      placeItems: "center",
                      flexShrink: 0,
                      marginTop: 1,
                    }}
                  >
                    3
                  </span>
                  <div style={{ minWidth: 0 }}>
                    <div style={{ fontWeight: 560, color: "var(--ink-primary)" }}>
                      Write your first check or deposit
                    </div>
                    <div style={{ fontSize: 12.5, color: "var(--ink-muted)", marginTop: 2 }}>
                      {isAgFarm
                        ? "Record farm checks, grain deposits, and transfers in your checkbook register."
                        : "Record checks, deposits, and transfers in your checkbook register."}
                    </div>
                  </div>
                </div>
                <button
                  type="button"
                  className="btn"
                  onClick={() => navigate("books.banking")}
                  data-testid="books-empty-write-check-btn"
                >
                  Open checkbook
                </button>
              </div>
            </div>
          </div>

          <div className="kpi-grid" data-testid="books-overview-zero-kpis">
            <div className="kpi-card" onClick={() => navigate("books.banking")}>
              <span className="kpi-label">Checking</span>
              <span className="kpi-value money">{formatMoney(0)}</span>
              <span className="kpi-sub">Not yet reconciled</span>
            </div>
            <div className="kpi-card" onClick={() => navigate("books.money-in")}>
              <span className="kpi-label">Receivables</span>
              <span className="kpi-value money">{formatMoney(0)}</span>
              <span className="kpi-sub">0 open invoices</span>
            </div>
            <div className="kpi-card" onClick={() => navigate("books.money-out")}>
              <span className="kpi-label">Payables</span>
              <span className="kpi-value money">{formatMoney(0)}</span>
              <span className="kpi-sub">0 open bills</span>
            </div>
            <div className="kpi-card" onClick={() => navigate("books.reports")}>
              <span className="kpi-label">Net income</span>
              <span className="kpi-value money">{formatMoney(0)}</span>
              <span className="kpi-sub">{basis === "cash" ? "Cash basis" : "Accrual basis"}</span>
            </div>
          </div>
        </>
      ) : (
        <>
          {(!isLiveServerConnected || (liveAuthenticated && !liveError && !liveLoading)) && (
            <div className="kpi-grid">
              <div
                className="kpi-card"
                data-testid="books-kpi-checking"
                onClick={() =>
                  inspect({
                    id: "GL-1100",
                    kind: "Bank Asset Account",
                    area: "books",
                    title: "Operating Checking",
                    status: latestCompletedRecon
                      ? {
                          label: `Reconciled ${latestCompletedRecon.statement_date}`,
                          tone: "green",
                        }
                      : {
                          label: "Not reconciled",
                          tone: "neutral",
                        },
                    deepLink: `bomcad://${activeTenant}/books/accounts/1100`,
                    sections: [
                      {
                        title: "Ledger Balance",
                        items: [
                          { label: "GL Code", value: "1100", mono: true },
                          { label: `Balance as of ${balanceAsOfDate}`, value: formatMoney(checking), mono: true },
                          { label: "Reserve (1110)", value: formatMoney(reserve), mono: true },
                          { label: "Undeposited (1120)", value: formatMoney(undeposited), mono: true },
                          {
                            label: "Last Statement Reconciliation",
                            value: latestCompletedRecon
                              ? `${latestCompletedRecon.statement_date} (${formatMoney(latestCompletedRecon.ending_balance)})`
                              : "Not yet reconciled",
                          },
                        ],
                      },
                    ],
                  })
                }
              >
                <span className="kpi-label">Checking (as of {balanceAsOfDate})</span>
                <span className={`kpi-value money ${normalizeZero(checking) < 0 ? "money-neg" : ""}`}>
                  {formatMoney(checking)}
                </span>
                <span className="kpi-sub">
                  {latestCompletedRecon
                    ? `Reconciled ${latestCompletedRecon.statement_date}`
                    : `+ ${formatMoney(reserve)} reserve`}
                </span>
              </div>
              <div className="kpi-card" onClick={() => navigate("books.money-in")}>
                <span className="kpi-label">Receivables</span>
                <span className="kpi-value money">{formatMoney(ar)}</span>
                <span className="kpi-sub">{openInvoices} open invoices</span>
              </div>
              <div className="kpi-card" onClick={() => navigate("books.money-out")}>
                <span className="kpi-label">Payables &amp; card</span>
                <span className="kpi-value money">{formatMoney(ap + cc)}</span>
                <span className="kpi-sub">
                  {openBills} open bills · card {formatMoney(cc)}
                </span>
              </div>
              <div className="kpi-card" onClick={() => navigate("books.reports")}>
                <span className="kpi-label">
                  Net income ({basis === "cash" ? "cash" : "accrual"} · YTD {statementYear})
                </span>
                <span
                  className={`kpi-value money ${normalizeZero(netIncome) < 0 ? "money-neg" : "money-pos"}`}
                >
                  {formatMoney(netIncome)}
                </span>
                <span className="kpi-sub">
                  Income {formatMoney(rev)} · expenses {formatMoney(opex)}
                  {pendingProposals > 0 ? ` · ${pendingProposals} pending` : ""}
                </span>
              </div>
            </div>
          )}

          {/* Everyday shortcuts */}
          <div className="card" data-testid="books-quick-actions">
            <div className="card-header">
              <h2 className="card-title">Everyday shortcuts</h2>
              <button
                type="button"
                className="btn btn-ghost"
                onClick={() => navigate(secondaryActionRoute)}
              >
                <span>{secondaryActionLabel}</span>
                <ArrowUpRight size={12} />
              </button>
            </div>
            <div className="card-body books-shortcuts-grid">
              <button
                type="button"
                className="btn"
                style={{
                  height: "auto",
                  padding: "10px 12px",
                  justifyContent: "flex-start",
                  alignItems: "flex-start",
                  textAlign: "left",
                  whiteSpace: "normal",
                  gap: 10,
                }}
                onClick={() => navigate("books.banking")}
                data-testid="books-quick-checkbook"
              >
                <BookOpen size={16} style={{ color: "var(--accent)", flexShrink: 0, marginTop: 2 }} />
                <div style={{ minWidth: 0, whiteSpace: "normal" }}>
                  <div style={{ fontWeight: 600 }}>Checkbook register</div>
                  <div
                    style={{
                      fontSize: "var(--text-xs)",
                      color: "var(--ink-muted)",
                      fontWeight: 400,
                      lineHeight: 1.35,
                      marginTop: 2,
                    }}
                  >
                    Running balance, checks, deposits &amp; reconciliation
                  </div>
                </div>
              </button>
              <button
                type="button"
                className="btn"
                style={{
                  height: "auto",
                  padding: "10px 12px",
                  justifyContent: "flex-start",
                  alignItems: "flex-start",
                  textAlign: "left",
                  whiteSpace: "normal",
                  gap: 10,
                }}
                onClick={openChartOfAccounts}
                data-testid="books-quick-coa"
              >
                <ListTree size={16} style={{ color: "var(--accent)", flexShrink: 0, marginTop: 2 }} />
                <div style={{ minWidth: 0, whiteSpace: "normal" }}>
                  <div style={{ fontWeight: 600 }}>Chart of accounts</div>
                  <div
                    style={{
                      fontSize: "var(--text-xs)",
                      color: "var(--ink-muted)",
                      fontWeight: 400,
                      lineHeight: 1.35,
                      marginTop: 2,
                    }}
                  >
                    Categories, balances &amp; account registers
                  </div>
                </div>
              </button>
              <button
                type="button"
                className="btn"
                style={{
                  height: "auto",
                  padding: "10px 12px",
                  justifyContent: "flex-start",
                  alignItems: "flex-start",
                  textAlign: "left",
                  whiteSpace: "normal",
                  gap: 10,
                }}
                onClick={() => navigate("books.money-in")}
                data-testid="books-quick-invoice"
              >
                <ArrowDownLeft size={16} style={{ color: "var(--accent)", flexShrink: 0, marginTop: 2 }} />
                <div style={{ minWidth: 0, whiteSpace: "normal" }}>
                  <div style={{ fontWeight: 600 }}>
                    {isAgFarm ? "Grain sales & money in" : "Invoices & money in"}
                  </div>
                  <div
                    style={{
                      fontSize: "var(--text-xs)",
                      color: "var(--ink-muted)",
                      fontWeight: 400,
                      lineHeight: 1.35,
                      marginTop: 2,
                    }}
                  >
                    {isAgFarm
                      ? "Scale tickets, grain sales & customer receipts"
                      : "Invoices, estimates, batch billing & receipts"}
                  </div>
                </div>
              </button>
              <button
                type="button"
                className="btn"
                style={{
                  height: "auto",
                  padding: "10px 12px",
                  justifyContent: "flex-start",
                  alignItems: "flex-start",
                  textAlign: "left",
                  whiteSpace: "normal",
                  gap: 10,
                }}
                onClick={() => navigate("books.money-out")}
                data-testid="books-quick-bill-check"
              >
                <Receipt size={16} style={{ color: "var(--accent)", flexShrink: 0, marginTop: 2 }} />
                <div style={{ minWidth: 0, whiteSpace: "normal" }}>
                  <div style={{ fontWeight: 600 }}>Bills, receipts &amp; 1099s</div>
                  <div
                    style={{
                      fontSize: "var(--text-xs)",
                      color: "var(--ink-muted)",
                      fontWeight: 400,
                      lineHeight: 1.35,
                      marginTop: 2,
                    }}
                  >
                    Supplier bills, receipt scanning, checks &amp; 1099-NEC / 1099-MISC
                  </div>
                </div>
              </button>
            </div>
          </div>
        </>
      )}

      {offlineQueuedCount > 0 && (
        <div className="banner banner-warn">
          <WifiOff size={16} style={{ color: "var(--status-orange)", flexShrink: 0 }} />
          <div>
            <strong>{offlineQueuedCount} offline field visit(s) saved locally</strong> — will sync automatically when you&apos;re back online.
          </div>
        </div>
      )}

      <QuickBooksImportModal
        open={qbImportOpen}
        onClose={() => setQbImportOpen(false)}
      />

      <CompanyTaxInfoModal
        open={taxInfoOpen}
        onClose={() => setTaxInfoOpen(false)}
        isFarm={isAgFarm}
      />

      <OpeningBalancesModal
        open={openingBalOpen}
        onClose={() => setOpeningBalOpen(false)}
      />
    </>
  );
}
