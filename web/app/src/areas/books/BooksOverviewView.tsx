import { useQuery } from "@tanstack/react-query";
import {
  AlertTriangle,
  ArrowDownLeft,
  ArrowUpRight,
  CheckCircle2,
  FileBarChart2,
  Landmark,
  LogIn,
  RefreshCw,
  Scale,
  WifiOff,
} from "lucide-react";
import { bomcadApi, formatApiError } from "../../api/client";
import { useQueryErrorToast } from "../../api/useQueryErrorToast";
import { DEMO_ACCOUNT_LINES, DEMO_BILLS, DEMO_INVOICES } from "../../data/demoWorkspace";
import { formatMoney, parseDecimal, todayIsoDate, yearStartIsoDate } from "../../lib/format";
import { getProfileConfig } from "../../lib/profiles";
import { useAppState } from "../../state/AppStateContext";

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
  } = useAppState();

  const activeTenantObj = tenants.find((t) => t.slug === activeTenant);
  const profileConfig = getProfileConfig(activeTenantObj?.business_profile, {
    isLive: isLiveServerConnected,
    hasHanaSandbox: Boolean(activeTenantObj?.has_hana_sandbox),
  });

  const overviewQuery = useQuery({
    queryKey: ["overview", activeTenant, "books"],
    queryFn: () => bomcadApi.getOverview(activeTenant, { area: "books" }),
    enabled: liveAuthenticated,
    retry: false,
  });

  const statementsQuery = useQuery({
    queryKey: ["books-overview-statements", activeTenant],
    queryFn: () =>
      bomcadApi.getStatements(activeTenant, {
        basis: "accrual",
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
    (s, a) => s + parseDecimal(a.accrual),
    0,
  );
  const demoCogs = DEMO_ACCOUNT_LINES.filter((a) => a.section === "cogs").reduce(
    (s, a) => s + parseDecimal(a.accrual),
    0,
  );
  const demoOpex = DEMO_ACCOUNT_LINES.filter((a) => a.section === "opex").reduce(
    (s, a) => s + parseDecimal(a.accrual),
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
        (liveBooks.ytd_net_income ??
          liveOverview?.net_income ??
          liveIs.net_income ??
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

  return (
    <>
      <div className="view-header">
        <div>
          <h1 className="view-title">Books Overview</h1>
          <p className="view-subtitle">
            Real-time double-entry ledger, cash position, receivables/payables, and CPA-ready financial statements.
          </p>
        </div>
        <div className="view-actions">
          <button type="button" className="btn" onClick={() => navigate(secondaryActionRoute)}>
            <ArrowDownLeft size={13} />
            <span>{secondaryActionLabel}</span>
          </button>
          <button type="button" className="btn btn-primary" onClick={() => navigate("books.reports")}>
            <FileBarChart2 size={13} />
            <span>Open P&L & Balance Sheet</span>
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
              <strong>Unable to load live Books overview ({formatApiError(liveError).title})</strong> —{" "}
              {formatApiError(liveError).message}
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
            <button type="button" className="btn" onClick={() => navigate("ops.integrations")}>
              <span>Import QuickBooks</span>
            </button>
            <button type="button" className="btn" onClick={() => navigate("books.banking")}>
              <Landmark size={13} />
              <span>Import Bank CSV</span>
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
            <span className="kpi-label">YTD Net Income (Accrual)</span>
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
            <h2 className="card-title"><Landmark size={14} /><span>Banking & Recon</span></h2>
          </div>
          <div className="card-body">
            <p style={{ margin: "0 0 10px", fontSize: "var(--text-sm)", color: "var(--text-secondary)" }}>
              Undeposited Funds (1120) deposit batching ({formatMoney(undeposited)}) and bank, card, and LOC feed matching.
            </p>
            <button type="button" className="btn" onClick={() => navigate("books.banking")}>Open Banking</button>
          </div>
        </div>
        <div className="card">
          <div className="card-header">
            <h2 className="card-title"><Scale size={14} /><span>Assets, Loans & Tax</span></h2>
          </div>
          <div className="card-body">
            <p style={{ margin: "0 0 10px", fontSize: "var(--text-sm)", color: "var(--text-secondary)" }}>
              MACRS fixed assets, term loans + LOC 2310, payroll tax liability 2230, and 50-state sales tax nexus.
            </p>
            <button type="button" className="btn" onClick={() => navigate("books.assets-tax")}>
              <ArrowUpRight size={13} />
              <span>Open Assets & Tax</span>
            </button>
          </div>
        </div>
      </div>
    </>
  );
}
