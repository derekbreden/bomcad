import { useQuery } from "@tanstack/react-query";
import { ArrowDownLeft, ArrowUpRight, FileBarChart2, Landmark, Scale, WifiOff } from "lucide-react";
import { bomcadApi } from "../../api/client";
import { DEMO_ACCOUNT_LINES, DEMO_BILLS, DEMO_INVOICES } from "../../data/demoWorkspace";
import { formatMoney, parseDecimal, todayIsoDate, yearStartIsoDate } from "../../lib/format";
import { useAppState } from "../../state/AppStateContext";

interface BooksOverviewViewProps {
  offlineQueuedCount: number;
}

export function BooksOverviewView({ offlineQueuedCount }: BooksOverviewViewProps) {
  const { navigate, inspect, activeTenant, isLiveServerConnected } = useAppState();

  const overviewQuery = useQuery({
    queryKey: ["overview", activeTenant, "books"],
    queryFn: () => bomcadApi.getOverview(activeTenant, { area: "books" }),
    enabled: isLiveServerConnected,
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
    enabled: isLiveServerConnected,
    retry: false,
  });

  const liveStatements = statementsQuery.data;
  const liveOverview = overviewQuery.data;

  const liveBs = (liveStatements?.balance_sheet ?? {}) as Record<string, unknown>;
  const liveIs = (liveStatements?.income_statement ?? {}) as Record<string, unknown>;
  const liveAssets = (liveBs.assets ?? {}) as Record<string, string>;
  const liveLiab = (liveBs.liabilities ?? {}) as Record<string, string>;

  const demoChecking = parseDecimal(DEMO_ACCOUNT_LINES.find((a) => a.code === "1100")?.accrual ?? "0");
  const demoReserve = parseDecimal(DEMO_ACCOUNT_LINES.find((a) => a.code === "1110")?.accrual ?? "0");
  const demoUndeposited = parseDecimal(DEMO_ACCOUNT_LINES.find((a) => a.code === "1120")?.accrual ?? "0");
  const demoAr = parseDecimal(DEMO_ACCOUNT_LINES.find((a) => a.code === "1200")?.accrual ?? "0");
  const demoAp = parseDecimal(DEMO_ACCOUNT_LINES.find((a) => a.code === "2000")?.accrual ?? "0");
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

  const checking = isLiveServerConnected
    ? parseDecimal(
        (liveOverview?.checking_cash ??
          liveStatements?.checking_balance ??
          liveAssets["1100"] ??
          "0") as string,
      )
    : demoChecking;
  const reserve = isLiveServerConnected ? parseDecimal(liveAssets["1110"] ?? "0") : demoReserve;
  const undeposited = isLiveServerConnected ? parseDecimal(liveAssets["1120"] ?? "0") : demoUndeposited;
  const ar = isLiveServerConnected
    ? parseDecimal((liveOverview?.accounts_receivable ?? liveAssets["1200"] ?? "0") as string)
    : demoAr;
  const ap = isLiveServerConnected
    ? parseDecimal((liveOverview?.accounts_payable ?? liveLiab["2000"] ?? "0") as string)
    : demoAp;
  const cc = isLiveServerConnected
    ? parseDecimal(
        (liveOverview?.credit_card_balance ??
          liveStatements?.card_balance ??
          liveLiab["2050"] ??
          "0") as string,
      )
    : demoCc;
  const rev = isLiveServerConnected ? parseDecimal((liveIs.total_revenue ?? "0") as string) : demoRev;
  const opex = isLiveServerConnected ? parseDecimal((liveIs.total_opex ?? "0") as string) : demoOpex;
  const netIncome = isLiveServerConnected
    ? parseDecimal((liveOverview?.net_income ?? liveIs.net_income ?? "0") as string)
    : demoRev - demoCogs - demoOpex;
  const openInvoices = isLiveServerConnected
    ? Number(liveOverview?.open_invoices ?? 0)
    : DEMO_INVOICES.filter((i) => i.status !== "Paid").length;
  const openBills = isLiveServerConnected
    ? Number(liveOverview?.open_bills ?? 0)
    : DEMO_BILLS.filter((b) => b.status === "Open").length;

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
          <button type="button" className="btn" onClick={() => navigate("books.money-in")}>
            <ArrowDownLeft size={13} />
            <span>Friday Batch Billing</span>
          </button>
          <button type="button" className="btn btn-primary" onClick={() => navigate("books.reports")}>
            <FileBarChart2 size={13} />
            <span>Open P&L & Balance Sheet</span>
          </button>
        </div>
      </div>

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
          <span className="kpi-label">AP (2000) + Card (2050)</span>
          <span className="kpi-value">{formatMoney(ap + cc)}</span>
          <span className="kpi-sub">{openBills} open bills · CC {formatMoney(cc)}</span>
        </div>
        <div className="kpi-card" onClick={() => navigate("books.reports")}>
          <span className="kpi-label">YTD Net Income (Accrual)</span>
          <span className={`kpi-value ${netIncome >= 0 ? "money-pos" : "money-neg"}`}>
            {formatMoney(netIncome)}
          </span>
          <span className="kpi-sub">Rev {formatMoney(rev)} · OpEx {formatMoney(opex)}</span>
        </div>
      </div>

      {offlineQueuedCount > 0 && (
        <div className="banner banner-warn">
          <WifiOff size={16} style={{ color: "var(--status-orange)", flexShrink: 0 }} />
          <div>
            <strong>{offlineQueuedCount} offline field visit(s) queued in IndexedDB</strong> — will sync automatically to{" "}
            <span className="mono">books.service.visits.record</span> when back online.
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
              Recurring Friday routes ready for 1-click batch billing + offline field crew visit capture.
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
              Undeposited Funds (1120) deposit batching ({formatMoney(undeposited)}) and bank/card feed matching.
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
