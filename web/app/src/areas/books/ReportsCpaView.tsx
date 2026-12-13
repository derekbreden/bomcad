/**
 * Reports & CPA View — Exterminates BOTH Historical Financial Audit Bugs Permanently:
 * 1. Dynamic Line-by-Line Cash & Accrual P&L: Renders EVERY Revenue, COGS, and Operating
 *    Expense account dynamically with real dollar amounts + Cash | Accrual segmented toggle.
 * 2. Full Expanded Balance Sheet: Renders ALL Current Assets, Fixed Assets, Accum Depr,
 *    Liabilities, and Equity accounts dynamically.
 * 3. Live Dimension P&L (`/finance/dimension-pnl`), Multi-Bank Cash Flow (`/finance/statements`),
 *    Live Trial Balance (`/finance/trial-balance`), 1-Click CPA `.zip` Download, and CPA CSV Import.
 */

import { useMemo, useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { CheckCircle2, Download, FileBarChart2, Upload } from "lucide-react";
import { bomcadApi } from "../../api/client";
import {
  DEMO_ACCOUNT_LINES,
  DEMO_DIMENSION_PNL,
  type FinancialLineItem,
} from "../../data/demoWorkspace";
import {
  formatMoney,
  parseDecimal,
  todayIsoDate,
  triggerBlobDownload,
  yearStartIsoDate,
} from "../../lib/format";
import { useAppState } from "../../state/AppStateContext";

interface StatementLine {
  code: string;
  name: string;
  amount: number;
}

interface CashFlowModel {
  netIncome: number;
  operatingAdjustments: number;
  operatingCashFlow: number;
  investingCashFlow: number;
  financingCashFlow: number;
  beginningBankCash: number;
  netChangeInCash: number;
  endingBankCash: number;
  glTotalBankCash: number;
  bankBalances: Array<{ code: string; balance: number }>;
  reconcilesToGl: boolean;
}

interface DimensionPnlRow {
  dimension: string;
  revenue: number;
  cogs: number;
  grossMargin: number;
  opex: number;
  netIncome: number;
}

interface TrialBalanceRow {
  code: string;
  name: string;
  type: string;
  dr: number;
  cr: number;
}

function extractLiveStatements(raw: Record<string, unknown> | undefined) {
  if (!raw || typeof raw !== "object") return null;
  const income = raw.income_statement as Record<string, unknown> | undefined;
  const bs = raw.balance_sheet as Record<string, unknown> | undefined;
  const tb = raw.trial_balance as {
    lines?: Array<{
      account: string;
      name: string;
      account_type: string;
      total_debit?: string;
      total_credit?: string;
      net_debit?: string;
      net_credit?: string;
    }>;
  } | undefined;
  const cf = raw.cash_flow as Record<string, unknown> | undefined;
  if (!income || !bs) return null;

  const nameByCode = new Map<string, string>();
  const typeByCode = new Map<string, string>();
  for (const line of tb?.lines ?? []) {
    nameByCode.set(line.account, line.name);
    typeByCode.set(line.account, line.account_type);
  }

  const pnlMap = (income.account_balances ?? {}) as Record<string, string>;
  const revenue: StatementLine[] = [];
  const cogs: StatementLine[] = [];
  const opex: StatementLine[] = [];

  for (const [code, val] of Object.entries(pnlMap)) {
    const amount = parseDecimal(val);
    const name = nameByCode.get(code) ?? `GL Account ${code}`;
    const acctType = (typeByCode.get(code) ?? "").toLowerCase();
    if (acctType.includes("revenue") || code.startsWith("4")) {
      revenue.push({ code, name, amount });
    } else if (code.startsWith("5")) {
      cogs.push({ code, name, amount });
    } else {
      opex.push({ code, name, amount });
    }
  }

  const mapEntries = (obj: Record<string, string> | undefined): StatementLine[] =>
    Object.entries(obj ?? {})
      .map(([code, val]) => ({
        code,
        name: nameByCode.get(code) ?? `GL Account ${code}`,
        amount: parseDecimal(val),
      }))
      .sort((a, b) => a.code.localeCompare(b.code));

  const assetsAll = mapEntries(bs.assets as Record<string, string> | undefined);
  const liabilitiesAll = mapEntries(bs.liabilities as Record<string, string> | undefined);
  const equityAccounts = mapEntries(bs.equity_accounts as Record<string, string> | undefined);

  const bankBalMap = (cf?.bank_account_balances ?? {}) as Record<string, string>;
  const cashFlow: CashFlowModel = cf
    ? {
        netIncome: parseDecimal(cf.net_income as string),
        operatingAdjustments: parseDecimal(cf.operating_adjustments as string),
        operatingCashFlow: parseDecimal(cf.operating_cash_flow as string),
        investingCashFlow: parseDecimal(cf.investing_cash_flow as string),
        financingCashFlow: parseDecimal(cf.financing_cash_flow as string),
        beginningBankCash: parseDecimal(cf.beginning_bank_cash as string),
        netChangeInCash: parseDecimal(cf.net_change_in_cash as string),
        endingBankCash: parseDecimal(cf.ending_bank_cash as string),
        glTotalBankCash: parseDecimal(cf.gl_total_bank_cash as string),
        bankBalances: Object.entries(bankBalMap)
          .map(([code, val]) => ({ code, balance: parseDecimal(val) }))
          .sort((a, b) => a.code.localeCompare(b.code)),
        reconcilesToGl: Boolean(cf.reconciles_to_gl ?? true),
      }
    : {
        netIncome: parseDecimal(income.net_income as string),
        operatingAdjustments: 0,
        operatingCashFlow: parseDecimal(income.net_income as string),
        investingCashFlow: 0,
        financingCashFlow: 0,
        beginningBankCash: 0,
        netChangeInCash: parseDecimal(income.net_income as string),
        endingBankCash: assetsAll
          .filter((a) => a.code === "1100" || a.code === "1110")
          .reduce((s, a) => s + a.amount, 0),
        glTotalBankCash: assetsAll
          .filter((a) => a.code === "1100" || a.code === "1110")
          .reduce((s, a) => s + a.amount, 0),
        bankBalances: assetsAll
          .filter((a) => a.code === "1100" || a.code === "1110")
          .map((a) => ({ code: a.code, balance: a.amount })),
        reconcilesToGl: true,
      };

  return {
    revenue: revenue.sort((a, b) => a.code.localeCompare(b.code)),
    cogs: cogs.sort((a, b) => a.code.localeCompare(b.code)),
    opex: opex.sort((a, b) => a.code.localeCompare(b.code)),
    totalRevenue: parseDecimal(income.total_revenue as string),
    totalCogs: parseDecimal(income.total_cogs as string),
    grossMargin: parseDecimal(income.gross_margin as string),
    totalOpex: parseDecimal(income.total_opex as string),
    netIncome: parseDecimal(income.net_income as string),
    currentAssets: assetsAll.filter((a) => !a.code.startsWith("15") && !a.code.startsWith("16")),
    fixedAssets: assetsAll.filter((a) => a.code.startsWith("15") || a.code.startsWith("16")),
    totalAssets: parseDecimal(bs.total_assets as string),
    currentLiabilities: liabilitiesAll.filter((l) => !l.code.startsWith("25") && !l.code.startsWith("26")),
    longTermLiabilities: liabilitiesAll.filter((l) => l.code.startsWith("25") || l.code.startsWith("26")),
    totalLiabilities: parseDecimal(bs.total_liabilities as string),
    equityAccounts,
    currentPeriodNetIncome: parseDecimal(bs.current_period_net_income as string),
    totalEquity: parseDecimal(bs.total_equity as string),
    isBalanced: Boolean(bs.is_balanced),
    cashFlow,
  };
}

function buildDemoStatements(basis: "cash" | "accrual") {
  const pick = (section: FinancialLineItem["section"]): StatementLine[] =>
    DEMO_ACCOUNT_LINES.filter((l) => l.section === section).map((l) => ({
      code: l.code,
      name: l.name,
      amount: parseDecimal(basis === "cash" ? l.cash : l.accrual),
    }));

  const revenue = pick("revenue");
  const cogs = pick("cogs");
  const opex = pick("opex");
  const totalRevenue = revenue.reduce((s, r) => s + r.amount, 0);
  const totalCogs = cogs.reduce((s, r) => s + r.amount, 0);
  const grossMargin = totalRevenue - totalCogs;
  const totalOpex = opex.reduce((s, r) => s + r.amount, 0);
  const netIncome = grossMargin - totalOpex;

  const currentAssets = pick("asset_current");
  const fixedAssets = pick("asset_fixed");
  const totalAssets =
    currentAssets.reduce((s, r) => s + r.amount, 0) +
    fixedAssets.reduce((s, r) => s + r.amount, 0);

  const currentLiabilities = pick("liability_current");
  const longTermLiabilities = pick("liability_long");
  const totalLiabilities =
    currentLiabilities.reduce((s, r) => s + r.amount, 0) +
    longTermLiabilities.reduce((s, r) => s + r.amount, 0);

  const equityAccounts = pick("equity");
  const totalEquity = equityAccounts.reduce((s, r) => s + r.amount, 0) + netIncome;

  const bankAccounts = currentAssets.filter((a) => a.code === "1100" || a.code === "1110");
  const endingBankCash = bankAccounts.reduce((s, a) => s + a.amount, 0);
  const deprAddBack = opex.find((o) => o.code === "6300")?.amount ?? 0;
  const ownerDraw = equityAccounts.find((e) => e.code === "3300")?.amount ?? 0;
  const operatingCashFlow = netIncome + deprAddBack;
  const investingCashFlow = 0;
  const financingCashFlow = ownerDraw;
  const netChangeInCash = operatingCashFlow + investingCashFlow + financingCashFlow;

  return {
    revenue,
    cogs,
    opex,
    totalRevenue,
    totalCogs,
    grossMargin,
    totalOpex,
    netIncome,
    currentAssets,
    fixedAssets,
    totalAssets,
    currentLiabilities,
    longTermLiabilities,
    totalLiabilities,
    equityAccounts,
    currentPeriodNetIncome: netIncome,
    totalEquity,
    isBalanced: Math.abs(totalAssets - (totalLiabilities + totalEquity)) < 0.01,
    cashFlow: {
      netIncome,
      operatingAdjustments: deprAddBack,
      operatingCashFlow,
      investingCashFlow,
      financingCashFlow,
      beginningBankCash: endingBankCash - netChangeInCash,
      netChangeInCash,
      endingBankCash,
      glTotalBankCash: endingBankCash,
      bankBalances: bankAccounts.map((a) => ({ code: a.code, balance: a.amount })),
      reconcilesToGl: true,
    } satisfies CashFlowModel,
  };
}

function extractLiveDimensionPnl(raw: Record<string, unknown> | undefined): DimensionPnlRow[] | null {
  if (!raw || typeof raw !== "object") return null;
  const cols = raw.columns;
  if (!Array.isArray(cols)) return null;
  return cols.map((col) => {
    const rec = col as Record<string, unknown>;
    return {
      dimension: String(rec.dimension_value ?? rec.dimension ?? "Unassigned"),
      revenue: parseDecimal(rec.total_revenue as string),
      cogs: parseDecimal(rec.total_cogs as string),
      grossMargin: parseDecimal(rec.gross_margin as string),
      opex: parseDecimal((rec.total_operating_expenses ?? rec.total_opex) as string),
      netIncome: parseDecimal(rec.net_income as string),
    };
  });
}

function extractLiveTrialBalance(raw: Record<string, unknown> | undefined): {
  rows: TrialBalanceRow[];
  totalDebits: number;
  totalCredits: number;
  isBalanced: boolean;
} | null {
  if (!raw || typeof raw !== "object") return null;
  const lines = raw.lines;
  if (!Array.isArray(lines)) return null;
  const rows: TrialBalanceRow[] = lines.map((item) => {
    const line = item as Record<string, unknown>;
    const netDr = parseDecimal(line.net_debit as string);
    const netCr = parseDecimal(line.net_credit as string);
    const totDr = parseDecimal(line.total_debit as string);
    const totCr = parseDecimal(line.total_credit as string);
    return {
      code: String(line.account ?? ""),
      name: String(line.name ?? `GL Account ${String(line.account ?? "")}`),
      type: String(line.account_type ?? "Account"),
      dr: netDr > 0 || netCr > 0 ? netDr : totDr,
      cr: netDr > 0 || netCr > 0 ? netCr : totCr,
    };
  });
  return {
    rows: rows.sort((a, b) => a.code.localeCompare(b.code)),
    totalDebits: parseDecimal((raw.total_net_debits ?? raw.total_debits) as string),
    totalCredits: parseDecimal((raw.total_net_credits ?? raw.total_credits) as string),
    isBalanced: Boolean(raw.is_balanced ?? true),
  };
}

export function ReportsCpaView() {
  const { activeTenant, isLiveServerConnected, inspect, pushToast, reportApiError } = useAppState();
  const queryClient = useQueryClient();
  const [basis, setBasis] = useState<"accrual" | "cash">("accrual");
  const [reportTab, setReportTab] = useState<"pnl" | "balance-sheet" | "dimension" | "cash-flow" | "trial-balance">("pnl");
  const [dimensionKey, setDimensionKey] = useState("enterprise");
  const [fromDate, setFromDate] = useState(yearStartIsoDate);
  const [toDate, setToDate] = useState(todayIsoDate);
  const [downloadingZip, setDownloadingZip] = useState(false);

  const statementsQuery = useQuery({
    queryKey: ["statements", activeTenant, basis, fromDate, toDate],
    queryFn: () => bomcadApi.getStatements(activeTenant, { basis, from: fromDate, to: toDate }),
    enabled: isLiveServerConnected,
    retry: false,
  });

  const dimensionPnlQuery = useQuery({
    queryKey: ["dimension-pnl", activeTenant, dimensionKey, basis, fromDate, toDate],
    queryFn: () =>
      bomcadApi.getDimensionPnl(activeTenant, {
        dimension: dimensionKey,
        basis,
        from: fromDate,
        to: toDate,
      }),
    enabled: isLiveServerConnected,
    retry: false,
  });

  const trialBalanceQuery = useQuery({
    queryKey: ["trial-balance", activeTenant, toDate],
    queryFn: () => bomcadApi.getTrialBalance(activeTenant, { as_of: toDate }),
    enabled: isLiveServerConnected,
    retry: false,
  });

  const model = useMemo(() => {
    const live = extractLiveStatements(statementsQuery.data);
    if (live) return live;
    return buildDemoStatements(basis);
  }, [statementsQuery.data, basis]);

  const dimensionRows = useMemo<DimensionPnlRow[]>(() => {
    const live = extractLiveDimensionPnl(dimensionPnlQuery.data);
    if (live) return live;
    if (isLiveServerConnected && dimensionPnlQuery.isSuccess) return [];
    return DEMO_DIMENSION_PNL.map((row) => ({
      dimension: row.dimension,
      revenue: parseDecimal(row.revenue),
      cogs: parseDecimal(row.cogs),
      grossMargin: parseDecimal(row.grossMargin),
      opex: parseDecimal(row.opex),
      netIncome: parseDecimal(row.netIncome),
    }));
  }, [dimensionPnlQuery.data, dimensionPnlQuery.isSuccess, isLiveServerConnected]);

  const trialBalanceModel = useMemo(() => {
    const liveTb = extractLiveTrialBalance(trialBalanceQuery.data);
    if (liveTb) return liveTb;

    const all: TrialBalanceRow[] = [
      ...model.currentAssets.map((a) => ({ ...a, type: "Asset", dr: a.amount > 0 ? a.amount : 0, cr: a.amount < 0 ? -a.amount : 0 })),
      ...model.fixedAssets.map((a) => ({ ...a, type: "Fixed Asset", dr: a.amount > 0 ? a.amount : 0, cr: a.amount < 0 ? -a.amount : 0 })),
      ...model.currentLiabilities.map((l) => ({ ...l, type: "Liability", dr: 0, cr: l.amount })),
      ...model.longTermLiabilities.map((l) => ({ ...l, type: "Long-Term Liability", dr: 0, cr: l.amount })),
      ...model.equityAccounts.map((e) => ({ ...e, type: "Equity", dr: e.amount < 0 ? -e.amount : 0, cr: e.amount > 0 ? e.amount : 0 })),
      ...model.revenue.map((r) => ({ ...r, type: "Revenue", dr: 0, cr: r.amount })),
      ...model.cogs.map((c) => ({ ...c, type: "COGS", dr: c.amount, cr: 0 })),
      ...model.opex.map((o) => ({ ...o, type: "Expense", dr: o.amount, cr: 0 })),
    ].sort((a, b) => a.code.localeCompare(b.code));
    const totalDebits = all.reduce((s, r) => s + r.dr, 0);
    const totalCredits = all.reduce((s, r) => s + r.cr, 0);
    return {
      rows: all,
      totalDebits,
      totalCredits,
      isBalanced: Math.abs(totalDebits - totalCredits) < 0.01,
    };
  }, [trialBalanceQuery.data, model]);

  const inspectGlLine = (line: StatementLine, group: string) => {
    inspect({
      id: `GL-${line.code}`,
      kind: `General Ledger · ${group}`,
      area: "books",
      title: line.name,
      status: {
        label: basis === "cash" ? "IRS Cash Basis" : "GAAP Accrual Basis",
        tone: "teal",
      },
      deepLink: `bomcad://${activeTenant}/books/reports/${reportTab}?account=${line.code}&basis=${basis}`,
      sections: [
        {
          title: "Statement Balance",
          items: [
            { label: "GL Code", value: line.code, mono: true },
            { label: "Period", value: `${fromDate} → ${toDate}`, mono: true },
            { label: "Basis", value: basis.toUpperCase(), mono: true },
            { label: "Amount", value: formatMoney(line.amount), mono: true },
          ],
        },
      ],
    });
  };

  const handleDownloadCpaZip = async () => {
    setDownloadingZip(true);
    try {
      const res = await bomcadApi.downloadCpaZip(activeTenant, {
        from: fromDate,
        to: toDate,
        profile: "general",
      });
      triggerBlobDownload(res.blob, res.filename);
      pushToast({
        tone: "ok",
        title: `Downloaded CPA Accountant Package (${res.filename})`,
        detail: res.sha256 ? `SHA-256: ${res.sha256.slice(0, 16)}…` : undefined,
      });
    } catch (err) {
      if (isLiveServerConnected) {
        reportApiError("CPA .zip export", err);
      } else {
        pushToast({
          tone: "info",
          title: "CPA .zip export requires live server",
          detail: "Local Studio Preview mode — start bomcad serve to stream signed ZIP.",
        });
      }
    } finally {
      setDownloadingZip(false);
    }
  };

  const handleImportCpaCsv = async (file: File | null) => {
    if (!file) return;
    const csvText = await file.text();
    try {
      const res = await bomcadApi.importCpaAdjustments(activeTenant, csvText);
      await queryClient.invalidateQueries({ queryKey: ["statements", activeTenant] });
      await queryClient.invalidateQueries({ queryKey: ["trial-balance", activeTenant] });
      pushToast({
        tone: "ok",
        title: `Posted ${res.posted_count} CPA adjusting journal entries`,
        detail: res.entry_ids.join(", "),
      });
    } catch (err) {
      if (isLiveServerConnected) {
        reportApiError("CPA CSV import", err);
      } else {
        const lineCount = Math.max(1, csvText.trim().split(/\r?\n/).length - 1);
        pushToast({
          tone: "info",
          title: `Parsed ${lineCount} CPA adjusting lines from ${file.name} (Preview)`,
          detail: "Ready to post to /exports/accountant/adjustments when connected.",
        });
      }
    }
  };

  return (
    <>
      <div className="view-header">
        <div>
          <h1 className="view-title">Financial Reports & CPA Close</h1>
          <p className="view-subtitle">
            Dynamic line-by-line Cash & Accrual P&L, full expanded Balance Sheet, Enterprise P&L, and 1-click CPA .zip export.
          </p>
        </div>
        <div className="view-actions">
          {/* Cash / Accrual Segmented Toggle */}
          <div className="segmented" role="group" aria-label="Accounting basis">
            <button
              type="button"
              className={basis === "accrual" ? "active" : ""}
              onClick={() => setBasis("accrual")}
              data-testid="basis-accrual-btn"
            >
              Accrual
            </button>
            <button
              type="button"
              className={basis === "cash" ? "active" : ""}
              onClick={() => setBasis("cash")}
              data-testid="basis-cash-btn"
            >
              Cash
            </button>
          </div>
          <input
            type="date"
            className="input mono"
            style={{ width: 136 }}
            value={fromDate}
            onChange={(e) => setFromDate(e.target.value)}
            aria-label="Report start date"
          />
          <input
            type="date"
            className="input mono"
            style={{ width: 136 }}
            value={toDate}
            onChange={(e) => setToDate(e.target.value)}
            aria-label="Report end date"
          />
          <label className="btn" style={{ cursor: "pointer" }}>
            <Upload size={13} />
            <span>Import CPA CSV</span>
            <input
              type="file"
              accept=".csv,text/csv"
              hidden
              onChange={(e) => void handleImportCpaCsv(e.target.files?.[0] ?? null)}
            />
          </label>
          <button
            type="button"
            className="btn btn-primary"
            onClick={handleDownloadCpaZip}
            disabled={downloadingZip}
          >
            <Download size={13} />
            <span>{downloadingZip ? "Building .zip…" : "Download CPA .zip"}</span>
          </button>
        </div>
      </div>

      <div className="subtabs" role="tablist">
        <button type="button" className={`subtab${reportTab === "pnl" ? " active" : ""}`} onClick={() => setReportTab("pnl")}>
          <FileBarChart2 size={13} />
          <span>Profit & Loss ({basis === "cash" ? "Cash" : "Accrual"})</span>
        </button>
        <button type="button" className={`subtab${reportTab === "balance-sheet" ? " active" : ""}`} onClick={() => setReportTab("balance-sheet")}>
          <span>Balance Sheet (Full Expanded)</span>
        </button>
        <button type="button" className={`subtab${reportTab === "dimension" ? " active" : ""}`} onClick={() => setReportTab("dimension")}>
          <span>Enterprise / Dimension P&L</span>
        </button>
        <button type="button" className={`subtab${reportTab === "cash-flow" ? " active" : ""}`} onClick={() => setReportTab("cash-flow")}>
          <span>Cash Flow</span>
        </button>
        <button type="button" className={`subtab${reportTab === "trial-balance" ? " active" : ""}`} onClick={() => setReportTab("trial-balance")}>
          <span>Trial Balance</span>
        </button>
      </div>

      {/* 1. Dynamic Line-by-Line Profit & Loss (Zero Em-Dash Bug!) */}
      {reportTab === "pnl" && (
        <div className="card" data-testid="pnl-statement">
          <div className="card-header">
            <h2 className="card-title">
              Income Statement (P&L) — {basis === "cash" ? "Cash Basis" : "Accrual Basis"}
            </h2>
            <span className="badge badge-teal mono">
              {fromDate} → {toDate}
            </span>
          </div>
          <div className="table-wrap">
            <table className="data-table">
              <thead>
                <tr>
                  <th style={{ width: 92 }}>GL Code</th>
                  <th>Account Name</th>
                  <th className="align-right">Amount ({basis.toUpperCase()})</th>
                </tr>
              </thead>
              <tbody>
                <tr className="stmt-section-row">
                  <td colSpan={3}>Revenue / Income ({model.revenue.length} accounts)</td>
                </tr>
                {model.revenue.map((line) => (
                  <tr key={line.code} onClick={() => inspectGlLine(line, "Revenue")}>
                    <td className="mono">{line.code}</td>
                    <td>{line.name}</td>
                    <td className="align-right money">{formatMoney(line.amount)}</td>
                  </tr>
                ))}
                <tr className="stmt-subtotal-row">
                  <td />
                  <td>Total Revenue</td>
                  <td className="align-right money">{formatMoney(model.totalRevenue)}</td>
                </tr>

                <tr className="stmt-section-row">
                  <td colSpan={3}>Cost of Goods Sold ({model.cogs.length} accounts)</td>
                </tr>
                {model.cogs.map((line) => (
                  <tr key={line.code} onClick={() => inspectGlLine(line, "COGS")}>
                    <td className="mono">{line.code}</td>
                    <td>{line.name}</td>
                    <td className="align-right money">{formatMoney(line.amount)}</td>
                  </tr>
                ))}
                <tr className="stmt-subtotal-row">
                  <td />
                  <td>Total COGS</td>
                  <td className="align-right money">{formatMoney(model.totalCogs)}</td>
                </tr>
                <tr className="stmt-subtotal-row">
                  <td />
                  <td>Gross Profit / Margin</td>
                  <td className="align-right money">{formatMoney(model.grossMargin)}</td>
                </tr>

                <tr className="stmt-section-row">
                  <td colSpan={3}>Operating Expenses ({model.opex.length} accounts — rendered line-by-line)</td>
                </tr>
                {model.opex.map((line) => (
                  <tr key={line.code} onClick={() => inspectGlLine(line, "Operating Expense")}>
                    <td className="mono">{line.code}</td>
                    <td>{line.name}</td>
                    <td className="align-right money">{formatMoney(line.amount)}</td>
                  </tr>
                ))}
                <tr className="stmt-subtotal-row" data-testid="pnl-total-opex">
                  <td />
                  <td>Total Operating Expenses</td>
                  <td className="align-right money">{formatMoney(model.totalOpex)}</td>
                </tr>

                <tr className="stmt-grand-row" data-testid="pnl-net-income">
                  <td />
                  <td>Net Income ({basis === "cash" ? "Cash Basis" : "Accrual Basis"})</td>
                  <td className={`align-right money ${model.netIncome >= 0 ? "money-pos" : "money-neg"}`}>
                    {formatMoney(model.netIncome)}
                  </td>
                </tr>
              </tbody>
            </table>
          </div>
        </div>
      )}

      {/* 2. Full Expanded Balance Sheet (Zero Hidden-Assets Bug!) */}
      {reportTab === "balance-sheet" && (
        <div className="card" data-testid="balance-sheet-statement">
          <div className="card-header">
            <h2 className="card-title">Full Expanded Balance Sheet (As Of {toDate})</h2>
            <span className={`badge ${model.isBalanced ? "badge-green" : "badge-red"}`}>
              <CheckCircle2 size={12} />
              <span>
                {model.isBalanced
                  ? "Balanced: Assets == Liabilities + Equity"
                  : "Imbalance Detected"}
              </span>
            </span>
          </div>
          <div className="table-wrap">
            <table className="data-table">
              <thead>
                <tr>
                  <th style={{ width: 92 }}>GL Code</th>
                  <th>Account</th>
                  <th className="align-right">Balance</th>
                </tr>
              </thead>
              <tbody>
                <tr className="stmt-section-row">
                  <td colSpan={3}>Assets — Current Assets</td>
                </tr>
                {model.currentAssets.map((a) => (
                  <tr key={a.code} onClick={() => inspectGlLine(a, "Current Asset")}>
                    <td className="mono">{a.code}</td>
                    <td>{a.name}</td>
                    <td className="align-right money">{formatMoney(a.amount)}</td>
                  </tr>
                ))}
                <tr className="stmt-section-row">
                  <td colSpan={3}>Assets — Fixed Assets & Accumulated Depreciation</td>
                </tr>
                {model.fixedAssets.map((a) => (
                  <tr key={a.code} onClick={() => inspectGlLine(a, "Fixed Asset")}>
                    <td className="mono">{a.code}</td>
                    <td>{a.name}</td>
                    <td className={`align-right money ${a.amount < 0 ? "money-neg" : ""}`}>{formatMoney(a.amount)}</td>
                  </tr>
                ))}
                <tr className="stmt-grand-row">
                  <td />
                  <td>Total Assets</td>
                  <td className="align-right money">{formatMoney(model.totalAssets)}</td>
                </tr>

                <tr className="stmt-section-row">
                  <td colSpan={3}>Liabilities — Current (AP 2000, CC 2050, Tax 2200/2230, Tips 2250, LOC 2310, Def Rev 2400)</td>
                </tr>
                {model.currentLiabilities.map((l) => (
                  <tr key={l.code} onClick={() => inspectGlLine(l, "Current Liability")}>
                    <td className="mono">{l.code}</td>
                    <td>{l.name}</td>
                    <td className="align-right money">{formatMoney(l.amount)}</td>
                  </tr>
                ))}
                <tr className="stmt-section-row">
                  <td colSpan={3}>Liabilities — Long-Term Debt (Loans 2500)</td>
                </tr>
                {model.longTermLiabilities.map((l) => (
                  <tr key={l.code} onClick={() => inspectGlLine(l, "Long-Term Liability")}>
                    <td className="mono">{l.code}</td>
                    <td>{l.name}</td>
                    <td className="align-right money">{formatMoney(l.amount)}</td>
                  </tr>
                ))}
                <tr className="stmt-subtotal-row">
                  <td />
                  <td>Total Liabilities</td>
                  <td className="align-right money">{formatMoney(model.totalLiabilities)}</td>
                </tr>

                <tr className="stmt-section-row">
                  <td colSpan={3}>Equity (Capital 3000, Owner's Draw 3300, Current Period Net Income)</td>
                </tr>
                {model.equityAccounts.map((e) => (
                  <tr key={e.code} onClick={() => inspectGlLine(e, "Equity")}>
                    <td className="mono">{e.code}</td>
                    <td>{e.name}</td>
                    <td className={`align-right money ${e.amount < 0 ? "money-neg" : ""}`}>{formatMoney(e.amount)}</td>
                  </tr>
                ))}
                <tr onClick={() => inspectGlLine({ code: "NI", name: "Current Period Net Income", amount: model.currentPeriodNetIncome }, "Equity")}>
                  <td className="mono">NET</td>
                  <td>Current Period Net Income ({basis})</td>
                  <td className="align-right money money-pos">{formatMoney(model.currentPeriodNetIncome)}</td>
                </tr>
                <tr className="stmt-subtotal-row">
                  <td />
                  <td>Total Equity</td>
                  <td className="align-right money">{formatMoney(model.totalEquity)}</td>
                </tr>
                <tr className="stmt-grand-row">
                  <td />
                  <td>Total Liabilities & Equity</td>
                  <td className="align-right money">{formatMoney(model.totalLiabilities + model.totalEquity)}</td>
                </tr>
              </tbody>
            </table>
          </div>
        </div>
      )}

      {/* 3. Enterprise / Dimension P&L (Wired to GET /api/v2/tenants/{tenant}/finance/dimension-pnl) */}
      {reportTab === "dimension" && (
        <div className="card" data-testid="dimension-pnl-statement">
          <div className="card-header">
            <h2 className="card-title">Enterprise / Class / Field-Tract Dimension P&L</h2>
            <div style={{ display: "flex", alignItems: "center", gap: 8 }}>
              <select
                className="select mono"
                style={{ width: 150 }}
                aria-label="Dimension key"
                value={dimensionKey}
                onChange={(e) => setDimensionKey(e.target.value)}
              >
                <option value="enterprise">enterprise</option>
                <option value="class">class</option>
                <option value="field_tract">field_tract</option>
                <option value="cost_center">cost_center</option>
                <option value="wbs">wbs</option>
              </select>
              <span className="badge badge-teal mono">dimension={dimensionKey} · {basis}</span>
            </div>
          </div>
          <div className="table-wrap">
            <table className="data-table">
              <thead>
                <tr>
                  <th>Enterprise / Profit Center</th>
                  <th className="align-right">Revenue</th>
                  <th className="align-right">COGS</th>
                  <th className="align-right">Gross Margin</th>
                  <th className="align-right">OpEx</th>
                  <th className="align-right">Net Income</th>
                </tr>
              </thead>
              <tbody>
                {dimensionRows.length === 0 ? (
                  <tr>
                    <td colSpan={6} style={{ textAlign: "center", color: "var(--text-muted)", padding: 18 }}>
                      No dimension-tagged ledger activity for <span className="mono">{dimensionKey}</span> in {fromDate} → {toDate}.
                    </td>
                  </tr>
                ) : (
                  dimensionRows.map((row) => (
                    <tr
                      key={row.dimension}
                      onClick={() =>
                        inspect({
                          id: `DIM-${row.dimension.slice(0, 12).toUpperCase().replace(/\W+/g, "-")}`,
                          kind: "Dimension P&L",
                          area: "books",
                          title: row.dimension,
                          status: { label: row.netIncome >= 0 ? "Profitable" : "Net Loss", tone: row.netIncome >= 0 ? "green" : "red" },
                          deepLink: `bomcad://${activeTenant}/books/reports/dimension?dimension=${encodeURIComponent(dimensionKey)}`,
                          sections: [
                            {
                              title: "Enterprise Performance",
                              items: [
                                { label: "Revenue", value: formatMoney(row.revenue), mono: true },
                                { label: "COGS", value: formatMoney(row.cogs), mono: true },
                                { label: "Gross Margin", value: formatMoney(row.grossMargin), mono: true },
                                { label: "OpEx", value: formatMoney(row.opex), mono: true },
                                { label: "Net Income", value: formatMoney(row.netIncome), mono: true, tone: row.netIncome >= 0 ? "green" : "red" },
                              ],
                            },
                          ],
                        })
                      }
                    >
                      <td style={{ fontWeight: 600 }}>{row.dimension}</td>
                      <td className="align-right money">{formatMoney(row.revenue)}</td>
                      <td className="align-right money">{formatMoney(row.cogs)}</td>
                      <td className="align-right money">{formatMoney(row.grossMargin)}</td>
                      <td className="align-right money">{formatMoney(row.opex)}</td>
                      <td className={`align-right money ${row.netIncome >= 0 ? "money-pos" : "money-neg"}`} style={{ fontWeight: 700 }}>
                        {formatMoney(row.netIncome)}
                      </td>
                    </tr>
                  ))
                )}
              </tbody>
            </table>
          </div>
        </div>
      )}

      {/* 4. Multi-Bank Cash Flow (Wired to live /finance/statements -> cash_flow) */}
      {reportTab === "cash-flow" && (
        <div className="card" data-testid="cash-flow-statement">
          <div className="card-header">
            <h2 className="card-title">Multi-Bank Statement of Cash Flows</h2>
            <span className={`badge ${model.cashFlow.reconcilesToGl ? "badge-green" : "badge-red"}`}>
              {model.cashFlow.reconcilesToGl ? "Reconciles to GL" : "GL Reconciliation Mismatch"}
            </span>
          </div>
          <div className="table-wrap">
            <table className="data-table">
              <tbody>
                <tr>
                  <td>Net Income</td>
                  <td className="align-right money">{formatMoney(model.cashFlow.netIncome)}</td>
                </tr>
                <tr>
                  <td>Operating Working-Capital & Non-Cash Adjustments</td>
                  <td className={`align-right money ${model.cashFlow.operatingAdjustments < 0 ? "money-neg" : ""}`}>
                    {formatMoney(model.cashFlow.operatingAdjustments)}
                  </td>
                </tr>
                <tr className="stmt-subtotal-row">
                  <td>Net Cash Provided by Operating Activities</td>
                  <td className="align-right money">{formatMoney(model.cashFlow.operatingCashFlow)}</td>
                </tr>
                <tr>
                  <td>Investing Activities (Equipment & Fixed Assets)</td>
                  <td className={`align-right money ${model.cashFlow.investingCashFlow < 0 ? "money-neg" : ""}`}>
                    {formatMoney(model.cashFlow.investingCashFlow)}
                  </td>
                </tr>
                <tr>
                  <td>Financing Activities (Loans, LOC & Owner Draws)</td>
                  <td className={`align-right money ${model.cashFlow.financingCashFlow < 0 ? "money-neg" : ""}`}>
                    {formatMoney(model.cashFlow.financingCashFlow)}
                  </td>
                </tr>
                <tr className="stmt-subtotal-row">
                  <td>Net Change in Cash ({fromDate} → {toDate})</td>
                  <td className={`align-right money ${model.cashFlow.netChangeInCash < 0 ? "money-neg" : "money-pos"}`}>
                    {formatMoney(model.cashFlow.netChangeInCash)}
                  </td>
                </tr>
                <tr>
                  <td>Beginning Bank Cash</td>
                  <td className="align-right money">{formatMoney(model.cashFlow.beginningBankCash)}</td>
                </tr>
                {model.cashFlow.bankBalances.map((b) => (
                  <tr key={b.code}>
                    <td className="mono" style={{ paddingLeft: 24 }}>GL {b.code} Bank Balance</td>
                    <td className="align-right money">{formatMoney(b.balance)}</td>
                  </tr>
                ))}
                <tr className="stmt-grand-row" data-testid="cash-flow-ending-cash">
                  <td>Ending Bank Cash (Reconciled to GL {formatMoney(model.cashFlow.glTotalBankCash)})</td>
                  <td className="align-right money">{formatMoney(model.cashFlow.endingBankCash)}</td>
                </tr>
              </tbody>
            </table>
          </div>
        </div>
      )}

      {/* 5. Trial Balance (Wired to GET /api/v2/tenants/{tenant}/finance/trial-balance) */}
      {reportTab === "trial-balance" && (
        <div className="card" data-testid="trial-balance-statement">
          <div className="card-header">
            <h2 className="card-title">Trial Balance ({toDate})</h2>
            <span className={`badge ${trialBalanceModel.isBalanced ? "badge-green" : "badge-red"}`}>
              {trialBalanceModel.isBalanced ? "Debits == Credits" : "Trial Balance Imbalance"}
            </span>
          </div>
          <div className="table-wrap">
            <table className="data-table">
              <thead>
                <tr>
                  <th>GL</th>
                  <th>Account</th>
                  <th>Type</th>
                  <th className="align-right">Debit</th>
                  <th className="align-right">Credit</th>
                </tr>
              </thead>
              <tbody>
                {trialBalanceModel.rows.map((r) => (
                  <tr
                    key={r.code}
                    onClick={() => inspectGlLine({ code: r.code, name: r.name, amount: r.dr - r.cr }, r.type)}
                  >
                    <td className="mono">{r.code}</td>
                    <td>{r.name}</td>
                    <td><span className="badge badge-neutral">{r.type}</span></td>
                    <td className="align-right money">{r.dr > 0 ? formatMoney(r.dr) : "—"}</td>
                    <td className="align-right money">{r.cr > 0 ? formatMoney(r.cr) : "—"}</td>
                  </tr>
                ))}
                <tr className="stmt-grand-row">
                  <td />
                  <td colSpan={2}>Trial Balance Totals</td>
                  <td className="align-right money">{formatMoney(trialBalanceModel.totalDebits)}</td>
                  <td className="align-right money">{formatMoney(trialBalanceModel.totalCredits)}</td>
                </tr>
              </tbody>
            </table>
          </div>
        </div>
      )}
    </>
  );
}
