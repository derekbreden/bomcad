import { useEffect, useState } from "react";
import { useQuery } from "@tanstack/react-query";
import {
  AlertTriangle,
  ArrowDownLeft,
  ArrowUpRight,
  BookOpen,
  Building2,
  CheckCircle2,
  Download,
  FileBarChart2,
  FileSpreadsheet,
  Landmark,
  ListTree,
  LogIn,
  Receipt,
  RefreshCw,
  Scale,
  WifiOff,
} from "lucide-react";
import { bomcadApi, formatApiError } from "../../api/client";
import { useQueryErrorToast } from "../../api/useQueryErrorToast";
import { DEMO_ACCOUNT_LINES, DEMO_BILLS, DEMO_INVOICES } from "../../data/demoWorkspace";
import {
  formatMoney,
  parseDecimal,
  todayIsoDate,
  triggerBlobDownload,
  yearStartIsoDate,
} from "../../lib/format";
import { getProfileConfig } from "../../lib/profiles";
import { useAppState } from "../../state/AppStateContext";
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

  const [downloadingBackup, setDownloadingBackup] = useState(false);
  const [qbImportOpen, setQbImportOpen] = useState(false);
  const [taxInfoOpen, setTaxInfoOpen] = useState(false);
  const [openingBalOpen, setOpeningBalOpen] = useState(false);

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

  useEffect(() => {
    try {
      if (sessionStorage.getItem("bomcad.books.openQuickBooksImport") === "1") {
        sessionStorage.removeItem("bomcad.books.openQuickBooksImport");
        setQbImportOpen(true);
      }
    } catch {
      // Ignore storage restrictions
    }
  }, []);

  const overviewQuery = useQuery({
    queryKey: ["overview", activeTenant, "books"],
    queryFn: () => bomcadApi.getOverview(activeTenant, { area: "books" }),
    enabled: liveAuthenticated,
    retry: false,
  });

  const statementsQuery = useQuery({
    queryKey: ["books-overview-statements", activeTenant, basis],
    queryFn: () =>
      bomcadApi.getStatements(activeTenant, {
        basis,
        from: yearStartIsoDate(),
        to: todayIsoDate(),
      }),
    enabled: liveAuthenticated,
    retry: false,
  });

  useQueryErrorToast("Books overview query", overviewQuery.error, liveAuthenticated);
  useQueryErrorToast("Books statements query", statementsQuery.error, liveAuthenticated);

  const liveStatements = statementsQuery.data;
  const liveOverview = overviewQuery.data;
  const liveBooks = (liveOverview?.books ?? {}) as Record<string, unknown>;
  const liveProposals = (liveOverview?.proposals ?? {}) as Record<string, unknown>;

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

  // C11: Read canonical nested `overview.books.*` and `overview.proposals.*` FIRST,
  // with fallback to flat compat keys and live GL statements (NEVER demo numbers in live mode).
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

  const apAccountLabel =
    liveLiab["2100"] !== undefined || isLiveServerConnected
      ? "AP (2100) + Card (2050)"
      : "AP (2100 / 2000) + Card (2050)";

  const secondaryActionLabel = isLiveServerConnected
    ? profileConfig.copy.booksOverviewActionLabel
    : "Friday Batch Billing";
  const secondaryActionRoute = isLiveServerConnected
    ? profileConfig.copy.booksOverviewActionRoute
    : "books.money-in";

  const handleDownloadBackup = async () => {
    if (!isLiveServerConnected) {
      pushToast({
        tone: "info",
        title: "Local backup requires a live workspace",
        detail: "Sign in to your local Bomcad workspace to download a verified .tar.gz backup.",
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
        detail: res.sha256
          ? `SHA-256: ${res.sha256.slice(0, 16)}… · Full workspace archive saved locally.`
          : "Full workspace archive saved locally.",
      });
    } catch (err) {
      reportApiError("Download local backup", err);
    } finally {
      setDownloadingBackup(false);
    }
  };

  const openChartOfAccounts = () => {
    try {
      sessionStorage.setItem("bomcad.books.reportsTab", "chart-of-accounts");
    } catch {
      // Ignore storage restrictions
    }
    navigate("books.reports");
  };

  return (
    <>
      <div className="view-header">
        <div>
          <h1 className="view-title">Books Overview</h1>
          <p className="view-subtitle">
            Your everyday checkbook, open invoices and bills, financial reports, and local company backups.
          </p>
        </div>
        <div className="view-actions" style={{ flexWrap: "wrap" }}>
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
          <button
            type="button"
            className="btn"
            onClick={() => setTaxInfoOpen(true)}
            data-testid="books-overview-tax-info-btn"
          >
            <Building2 size={13} />
            <span>{isAgFarm ? "Farm Tax Info" : "Company Tax Info"}</span>
          </button>
          <button
            type="button"
            className="btn"
            onClick={() => setOpeningBalOpen(true)}
            data-testid="books-overview-opening-bal-btn"
          >
            <Scale size={13} />
            <span>Opening Balances</span>
          </button>
          <button
            type="button"
            className="btn"
            disabled={downloadingBackup}
            onClick={() => void handleDownloadBackup()}
            data-testid="books-overview-backup-btn"
          >
            <Download size={13} />
            <span>{downloadingBackup ? "Saving Backup…" : "Download Backup"}</span>
          </button>
          <button
            type="button"
            className="btn"
            onClick={() => setQbImportOpen(true)}
            data-testid="books-overview-qb-import-btn"
          >
            <FileSpreadsheet size={13} />
            <span>{isAgFarm ? "Import QuickBooks / PcMars" : "Import from QuickBooks"}</span>
          </button>
          <button type="button" className="btn btn-primary" onClick={() => navigate("books.reports")}>
            <FileBarChart2 size={13} />
            <span>Open P&amp;L &amp; Balance Sheet</span>
          </button>
        </div>
      </div>

      {isLiveServerConnected && !authUser && (
        <div className="banner banner-warn" data-testid="books-overview-auth-banner" style={{ justifyContent: "space-between", alignItems: "center" }}>
          <div style={{ display: "flex", alignItems: "center", gap: 10 }}>
            <LogIn size={16} style={{ color: "var(--status-orange)", flexShrink: 0 }} />
            <div>
              <strong>Sign in required for live ledger metrics</strong> — connect your session to load real balances for{" "}
              <span className="mono">{activeTenant}</span>.
            </div>
          </div>
          <button type="button" className="btn btn-primary" onClick={() => setAuthModalOpen(true)}>
            Sign In
          </button>
        </div>
      )}

      {liveError && (
        <div className="banner banner-error" data-testid="books-overview-error" style={{ justifyContent: "space-between", alignItems: "center" }}>
          <div style={{ display: "flex", alignItems: "center", gap: 10 }}>
            <AlertTriangle size={16} style={{ color: "var(--status-red)", flexShrink: 0 }} />
            <div>
              <strong>Unable to load live Books overview</strong> — {formatApiError(liveError).message}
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
          Loading live Books overview and ledger statements for <span className="mono">{activeTenant}</span>…
        </div>
      )}

      {liveEmpty && (
        <div
          className="banner banner-info"
          data-testid="books-overview-empty"
          style={{ justifyContent: "space-between", alignItems: "center", gap: 12, flexWrap: "wrap" }}
        >
          <div style={{ display: "flex", alignItems: "center", gap: 10 }}>
            <CheckCircle2 size={16} style={{ color: "var(--accent)", flexShrink: 0 }} />
            <div>
              <strong>Your books for {activeTenant} are ready ($0.00 balanced)</strong>
              <div style={{ fontSize: "var(--text-xs)", color: "var(--text-secondary)", marginTop: 2 }}>
                Import existing accounts from QuickBooks or a bank CSV, or issue your first invoice to start tracking live balances.
              </div>
            </div>
          </div>
          <div style={{ display: "flex", gap: 6, flexWrap: "wrap" }}>
            <button type="button" className="btn" onClick={() => setOpeningBalOpen(true)}>
              <Scale size={13} />
              <span>Enter Opening Balances</span>
            </button>
            <button type="button" className="btn" onClick={() => setQbImportOpen(true)}>
              <FileSpreadsheet size={13} />
              <span>Import from QuickBooks or PcMars</span>
            </button>
            <button type="button" className="btn" onClick={() => navigate("books.banking")}>
              <Landmark size={13} />
              <span>Open Checkbook &amp; Bank</span>
            </button>
            <button type="button" className="btn btn-primary" onClick={() => navigate("books.money-in")}>
              <ArrowDownLeft size={13} />
              <span>Create First Invoice</span>
            </button>
          </div>
        </div>
      )}

      {(!isLiveServerConnected || (liveAuthenticated && !liveError && !liveLoading)) && (
        <div className="kpi-grid">
          <div
            className="kpi-card"
            onClick={() =>
              inspect({
                id: "GL-1100",
                kind: "Bank Asset Account",
                area: "books",
                title: "Operating Checking",
                status: { label: "Reconciled", tone: "green" },
                deepLink: `bomcad://${activeTenant}/books/accounts/1100`,
                sections: [
                  {
                    title: "Ledger Balance",
                    items: [
                      { label: "GL Code", value: "1100", mono: true },
                      { label: "Current Balance", value: formatMoney(checking), mono: true },
                      { label: "Undeposited (1120)", value: formatMoney(undeposited), mono: true },
                    ],
                  },
                ],
              })
            }
          >
            <span className="kpi-label">Checking Cash (1100)</span>
            <span className="kpi-value">{formatMoney(checking)}</span>
            <span className="kpi-sub">+ {formatMoney(reserve)} reserve (1110)</span>
          </div>
          <div className="kpi-card" onClick={() => navigate("books.money-in")}>
            <span className="kpi-label">Accounts Receivable (1200)</span>
            <span className="kpi-value">{formatMoney(ar)}</span>
            <span className="kpi-sub">{openInvoices} open invoices</span>
          </div>
          <div className="kpi-card" onClick={() => navigate("books.money-out")}>
            <span className="kpi-label">{apAccountLabel}</span>
            <span className="kpi-value">{formatMoney(ap + cc)}</span>
            <span className="kpi-sub">{openBills} open bills · CC {formatMoney(cc)}</span>
          </div>
          <div className="kpi-card" onClick={() => navigate("books.reports")}>
            <span className="kpi-label">
              YTD Net Income ({basis === "cash" ? "Cash" : "Accrual"})
            </span>
            <span className={`kpi-value ${netIncome >= 0 ? "money-pos" : "money-neg"}`}>
              {formatMoney(netIncome)}
            </span>
            <span className="kpi-sub">
              Rev {formatMoney(rev)} · OpEx {formatMoney(opex)}
              {pendingProposals > 0 ? ` · ${pendingProposals} pending review` : ""}
            </span>
          </div>
        </div>
      )}

      {/* Calm Everyday Quick-Jump Actions */}
      <div className="card" data-testid="books-quick-actions">
        <div className="card-header">
          <h2 className="card-title">Everyday Shortcuts</h2>
          <button
            type="button"
            className="btn btn-ghost"
            onClick={() => navigate(secondaryActionRoute)}
          >
            <span>{secondaryActionLabel}</span>
            <ArrowUpRight size={12} />
          </button>
        </div>
        <div
          className="card-body"
          style={{
            display: "grid",
            gridTemplateColumns: "repeat(auto-fit, minmax(210px, 1fr))",
            gap: 10,
          }}
        >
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
              <div style={{ fontWeight: 600 }}>Checkbook Register</div>
              <div
                style={{
                  fontSize: "var(--text-xs)",
                  color: "var(--text-secondary)",
                  fontWeight: 400,
                  whiteSpace: "normal",
                  lineHeight: 1.35,
                  marginTop: 2,
                }}
              >
                Running balance, checks, deposits &amp; transfers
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
              <div style={{ fontWeight: 600 }}>Chart of Accounts</div>
              <div
                style={{
                  fontSize: "var(--text-xs)",
                  color: "var(--text-secondary)",
                  fontWeight: 400,
                  whiteSpace: "normal",
                  lineHeight: 1.35,
                  marginTop: 2,
                }}
              >
                Manage categories, balances &amp; account registers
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
                {isAgFarm ? "Grain Sales & Invoices" : "Send Invoice"}
              </div>
              <div
                style={{
                  fontSize: "var(--text-xs)",
                  color: "var(--text-secondary)",
                  fontWeight: 400,
                  whiteSpace: "normal",
                  lineHeight: 1.35,
                  marginTop: 2,
                }}
              >
                {isAgFarm
                  ? "Scale tickets, grain contracts, invoices & payments"
                  : "Bill customers, record payments & receipts"}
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
              <div style={{ fontWeight: 600 }}>Enter Bill / Write Check</div>
              <div
                style={{
                  fontSize: "var(--text-xs)",
                  color: "var(--text-secondary)",
                  fontWeight: 400,
                  whiteSpace: "normal",
                  lineHeight: 1.35,
                  marginTop: 2,
                }}
              >
                Record supplier bills, pay checks &amp; track 1099s
              </div>
            </div>
          </button>
        </div>
      </div>

      {offlineQueuedCount > 0 && (
        <div className="banner banner-warn">
          <WifiOff size={16} style={{ color: "var(--status-orange)", flexShrink: 0 }} />
          <div>
            <strong>{offlineQueuedCount} offline field visit(s) saved locally</strong> — will sync automatically when you&apos;re back online.
          </div>
        </div>
      )}

      <div className="grid-3">
        <div className="card">
          <div className="card-header">
            <h2 className="card-title"><ArrowDownLeft size={14} /><span>Money In</span></h2>
          </div>
          <div className="card-body">
            <p style={{ margin: "0 0 10px", fontSize: "var(--text-sm)", color: "var(--text-secondary)" }}>
              {isLiveServerConnected
                ? profileConfig.copy.moneyInSummarySubtitle
                : "Recurring Friday routes ready for 1-click batch billing + offline field crew visit capture."}
            </p>
            <button type="button" className="btn" onClick={() => navigate("books.money-in")}>Open Money In</button>
          </div>
        </div>
        <div className="card">
          <div className="card-header">
            <h2 className="card-title"><Landmark size={14} /><span>Checkbook &amp; Bank</span></h2>
          </div>
          <div className="card-body">
            <p style={{ margin: "0 0 10px", fontSize: "var(--text-sm)", color: "var(--text-secondary)" }}>
              Checkbook register, Undeposited Funds (1120) batching ({formatMoney(undeposited)}), and bank or card statement reconciliation.
            </p>
            <button type="button" className="btn" onClick={() => navigate("books.banking")}>Open Checkbook &amp; Bank</button>
          </div>
        </div>
        <div className="card">
          <div className="card-header">
            <h2 className="card-title"><Scale size={14} /><span>Assets, Loans &amp; Tax</span></h2>
          </div>
          <div className="card-body">
            <p style={{ margin: "0 0 10px", fontSize: "var(--text-sm)", color: "var(--text-secondary)" }}>
              {isAgFarm
                ? "Machinery & breeding livestock depreciation, farm loans & operating LOC, Form 4136 off-road fuel tax credit, and Form 943 ag payroll."
                : "Equipment depreciation, loans & lines of credit, payroll tax liabilities, and multi-state sales tax tracking."}
            </p>
            <button type="button" className="btn" onClick={() => navigate("books.assets-tax")}>
              <ArrowUpRight size={13} />
              <span>Open Assets &amp; Tax</span>
            </button>
          </div>
        </div>
      </div>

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
