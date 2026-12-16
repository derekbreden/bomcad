import { Fragment } from "react";
import { formatMoney, normalizeZero } from "../../lib/format";

export interface StatementLine {
  code: string;
  name: string;
  amount: number;
}

type Inspect = (line: StatementLine, group: string) => void;

export function ProfitLossRows({ lines, group, inspect }: {
  lines: StatementLine[];
  group: string;
  inspect: Inspect;
}) {
  return lines.map(line => (
    <tr key={line.code} onClick={() => inspect(line, group)}>
      <td className="mono">{line.code}</td>
      <td><button type="button" className="account-trace">{line.name}</button></td>
      <td className="align-right money">{formatMoney(line.amount)}</td>
    </tr>
  ));
}

export interface BalanceSheetModel {
  currentAssets: StatementLine[];
  fixedAssets: StatementLine[];
  totalAssets: number;
  currentLiabilities: StatementLine[];
  longTermLiabilities: StatementLine[];
  totalLiabilities: number;
  otherEquityAccounts: StatementLine[];
  retainedEarningsAccounts: StatementLine[];
  currentPeriodNetIncome: number;
  totalEquity: number;
}

const sections = {
  "Current Asset": "Current Assets",
  "Fixed Asset": "Fixed Assets",
  "Current Liability": "Current Liabilities",
  "Long-Term Liability": "Long-Term Liabilities",
  Equity: "Equity",
  Total: "Total",
};

type Group = keyof typeof sections;
type BalanceRow = StatementLine & { group: Group; section: string; kind?: "subtotal" | "grand" | "income" | "retained" };

export function balanceSheetRows(sheet: BalanceSheetModel): BalanceRow[] {
  const accounts = (group: Group, lines: StatementLine[]) =>
    lines.map(line => ({ ...line, group, section: sections[group] }));
  const total = (name: string, amount: number, kind: "subtotal" | "grand"): BalanceRow =>
    ({ code: "", group: "Total", section: "Total", name, amount, kind });
  return [
    ...accounts("Current Asset", sheet.currentAssets),
    ...accounts("Fixed Asset", sheet.fixedAssets),
    total("Total Assets", sheet.totalAssets, "grand"),
    ...accounts("Current Liability", sheet.currentLiabilities),
    ...accounts("Long-Term Liability", sheet.longTermLiabilities),
    total("Total Liabilities", sheet.totalLiabilities, "subtotal"),
    ...accounts("Equity", sheet.otherEquityAccounts),
    ...accounts("Equity", sheet.retainedEarningsAccounts).map(row => ({ ...row, kind: "retained" as const })),
    { code: "NET", group: "Equity", section: "Equity", name: "Current Period Net Income", amount: sheet.currentPeriodNetIncome, kind: "income" },
    total("Total Equity", sheet.totalEquity, "subtotal"),
    total("Total Liabilities & Equity", sheet.totalLiabilities + sheet.totalEquity, "grand"),
  ];
}

export function BalanceSheetRows({ rows, inspect }: {
  rows: BalanceRow[];
  inspect: Inspect;
}) {
  return rows.map((row, index) => {
    const { code, name, amount, group, kind } = row;
    const isTotal = group === "Total";
    const tone = isTotal ? "" : normalizeZero(amount) < 0 ? "money-neg" : kind === "income" ? "money-pos" : "";
    return (
      <Fragment key={isTotal ? name : code}>
        {!isTotal && rows[index - 1]?.group !== group && (
          <tr className="stmt-section-row"><td colSpan={3}>{row.section}</td></tr>
        )}
        <tr
          className={isTotal ? `stmt-${kind}-row` : undefined}
          data-testid={group === "Current Liability" ? `bs-current-liab-${code}`
            : group === "Long-Term Liability" ? `bs-long-term-liab-${code}` : undefined}
          onClick={isTotal ? undefined : () => inspect(row, group)}
        >
          <td className="mono">{code}</td>
          <td>{isTotal ? name : <button type="button" className="account-trace">{name}</button>}</td>
          <td
            className={`align-right money ${tone}`}
            data-testid={kind === "income" ? "bs-current-period-net-income"
              : kind === "retained" && rows[index - 1]?.kind !== "retained" ? "bs-retained-earnings" : undefined}
          >{formatMoney(amount)}</td>
        </tr>
      </Fragment>
    );
  });
}

export interface CashFlowModel {
  netIncome: number;
  operatingAdjustments: number;
  operatingCashFlow: number;
  investingCashFlow: number;
  financingCashFlow: number;
  beginningBankCash: number;
  netChangeInCash: number;
  endingBankCash: number;
  glTotalBankCash: number;
  bankBalances: StatementLine[];
  reconcilesToGl: boolean;
}

interface CashFlowRow {
  label: string;
  amount: number;
  kind?: "subtotal" | "change" | "bank" | "ending";
}

export function cashFlowRows(cf: CashFlowModel, from: string, to: string): CashFlowRow[] {
  return [
    { label: "Net Income", amount: cf.netIncome },
    { label: "Operating Working-Capital & Non-Cash Adjustments", amount: cf.operatingAdjustments },
    { label: "Net Cash Provided by Operating Activities", amount: cf.operatingCashFlow, kind: "subtotal" },
    { label: "Investing Activities (Equipment & Fixed Assets)", amount: cf.investingCashFlow },
    { label: "Financing Activities (Loans, LOC & Owner Draws)", amount: cf.financingCashFlow },
    { label: `Net Change in Cash (${from} to ${to})`, amount: cf.netChangeInCash, kind: "change" },
    { label: "Beginning Bank Cash", amount: cf.beginningBankCash },
    ...cf.bankBalances.map(({ code, name, amount }) => ({ label: `${name} (${code})`, amount, kind: "bank" as const })),
    { label: "Ending Bank Cash", amount: cf.endingBankCash, kind: "ending" },
  ];
}

export function CashFlowRows({ rows }: { rows: CashFlowRow[] }) {
  return rows.map(({ label, amount, kind }) => (
    <tr key={label}
      className={kind === "ending" ? "stmt-grand-row" : kind === "subtotal" || kind === "change" ? "stmt-subtotal-row" : undefined}
      data-testid={kind === "ending" ? "cash-flow-ending-cash" : undefined}
    >
      <td style={kind === "bank" ? { paddingLeft: 24 } : undefined}>{label}</td>
      <td className={`align-right money ${amount < 0 ? "money-neg" : kind === "change" ? "money-pos" : ""}`}>
        {formatMoney(amount)}
      </td>
    </tr>
  ));
}
