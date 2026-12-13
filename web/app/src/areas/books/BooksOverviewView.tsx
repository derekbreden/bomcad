import { ArrowDownLeft, ArrowUpRight, FileBarChart2, Landmark, Scale, WifiOff } from "lucide-react";
import { DEMO_ACCOUNT_LINES, DEMO_BILLS, DEMO_INVOICES } from "../../data/demoWorkspace";
import { formatMoney, parseDecimal } from "../../lib/format";
import { useAppState } from "../../state/AppStateContext";

interface BooksOverviewViewProps {
  offlineQueuedCount: number;
}

export function BooksOverviewView({ offlineQueuedCount }: BooksOverviewViewProps) {
  const { navigate, inspect, activeTenant } = useAppState();

  const checking = DEMO_ACCOUNT_LINES.find((a) => a.code === "1100")?.accrual ?? "0";
  const ar = DEMO_ACCOUNT_LINES.find((a) => a.code === "1200")?.accrual ?? "0";
  const ap = DEMO_ACCOUNT_LINES.find((a) => a.code === "2000")?.accrual ?? "0";
  const cc = DEMO_ACCOUNT_LINES.find((a) => a.code === "2050")?.accrual ?? "0";
  const rev = DEMO_ACCOUNT_LINES.filter((a) => a.section === "revenue").reduce(
    (s, a) => s + parseDecimal(a.accrual),
    0,
  );
  const cogs = DEMO_ACCOUNT_LINES.filter((a) => a.section === "cogs").reduce(
    (s, a) => s + parseDecimal(a.accrual),
    0,
  );
  const opex = DEMO_ACCOUNT_LINES.filter((a) => a.section === "opex").reduce(
    (s, a) => s + parseDecimal(a.accrual),
    0,
  );
  const netIncome = rev - cogs - opex;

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
            <span>Friday Batch Billing (42)</span>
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
              title: "Operating Checking — First National Bank",
              status: { label: "Reconciled", tone: "green" },
              deepLink: `bomcad://${activeTenant}/books/accounts/1100`,
              sections: [
                {
                  title: "Ledger Balance",
                  items: [
                    { label: "GL Code", value: "1100", mono: true },
                    { label: "Current Balance", value: formatMoney(checking), mono: true },
                    { label: "Undeposited (1120)", value: formatMoney("6420.00"), mono: true },
                  ],
                },
              ],
            })
          }
        >
          <span className="kpi-label">Checking Cash (1100)</span>
          <span className="kpi-value">{formatMoney(checking)}</span>
          <span className="kpi-sub">+ $38,500.00 reserve (1110)</span>
        </div>
        <div className="kpi-card" onClick={() => navigate("books.money-in")}>
          <span className="kpi-label">Accounts Receivable (1200)</span>
          <span className="kpi-value">{formatMoney(ar)}</span>
          <span className="kpi-sub">{DEMO_INVOICES.filter((i) => i.status !== "Paid").length} open invoices</span>
        </div>
        <div className="kpi-card" onClick={() => navigate("books.money-out")}>
          <span className="kpi-label">AP (2000) + Card (2050)</span>
          <span className="kpi-value">{formatMoney(parseDecimal(ap) + parseDecimal(cc))}</span>
          <span className="kpi-sub">{DEMO_BILLS.filter((b) => b.status === "Open").length} open bills · CC {formatMoney(cc)}</span>
        </div>
        <div className="kpi-card" onClick={() => navigate("books.reports")}>
          <span className="kpi-label">YTD Net Income (Accrual)</span>
          <span className="kpi-value money-pos">{formatMoney(netIncome)}</span>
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
              42 recurring Friday routes ready for 1-click batch billing + offline field crew visit capture.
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
              1 Undeposited Funds batch ($6,420.00) and 2 unmatched card lines ready to split or rule-match.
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
              MACRS fixed assets, Haas loan + LOC 2310, payroll tax liability 2230, and 50-state sales tax nexus.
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
